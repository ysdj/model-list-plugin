use crate::{
    catalog::Model,
    host,
    provider::{pi_doc, pi_provider_id},
    store::{Locations, ManagedState, read_optional, remove_file, write_file, write_json},
};
use anyhow::{Context, Result};
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path, sync::LazyLock, time::Duration};

type Object = Map<String, Value>;
fn object(value: Option<&Value>, label: &str) -> Result<Object> {
    value.map_or_else(
        || Ok(Object::new()),
        |v| {
            v.as_object()
                .cloned()
                .with_context(|| format!("{label} must be an object"))
        },
    )
}
fn read_settings(path: &Path) -> Result<(Object, bool)> {
    let Some(bytes) = read_optional(path)? else {
        return Ok((Object::new(), false));
    };
    Ok((
        serde_json::from_slice(&bytes).context("Claude settings must be a JSON object")?,
        true,
    ))
}
fn ordered(models: &[Model]) -> Vec<&Model> {
    let mut rows: Vec<_> = models.iter().collect();
    rows.sort_by_cached_key(|m| (label(m).to_lowercase(), &m.id));
    rows
}
fn label(m: &Model) -> &str {
    if m.label.is_empty() { &m.id } else { &m.label }
}

static POINTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^\s*model_catalog_json\s*=\s*("(?:\\.|[^"\\])*"|'[^']*')"#).unwrap()
});
fn pointer(source: &str) -> Option<(usize, &str, String)> {
    source
        .split('\n')
        .enumerate()
        .take_while(|(_, l)| !l.trim_start().starts_with('['))
        .find_map(|(i, l)| {
            let captures = POINTER.captures(l)?;
            let value = captures.get(1)?.as_str();
            let value = if value.starts_with('\'') {
                value[1..value.len() - 1].into()
            } else {
                serde_json::from_str(value).ok()?
            };
            Some((i, l, value))
        })
}
fn set_pointer(source: &str, line: Option<&str>) -> String {
    let mut lines: Vec<_> = source.split('\n').collect();
    if let Some((i, _, _)) = pointer(source) {
        if let Some(line) = line {
            lines[i] = line;
        } else {
            lines.remove(i);
        }
    } else if let Some(line) = line {
        let i = lines
            .iter()
            .position(|l| l.trim_start().starts_with('['))
            .unwrap_or(lines.len());
        lines.insert(i, line);
    }
    lines.join("\n")
}
fn pointer_assignment(path: &str) -> String {
    format!("model_catalog_json = {}", toml::Value::String(path.into()))
}
fn codex_catalog(models: &[Model], native: &[Value]) -> Value {
    let fallback = json!({"base_instructions":"You are Codex, a coding agent.","shell_type":"shell_command","tool_mode":"direct","supported_reasoning_levels":[{"effort":"medium","description":"Balanced reasoning"}],"default_reasoning_level":"medium"});
    let base = native
        .iter()
        .find(|p| {
            (!p["base_instructions"].is_null() || !p["model_messages"].is_null())
                && p["visibility"].as_str().unwrap_or("list") == "list"
        })
        .or_else(|| native.first())
        .unwrap_or(&fallback);
    let entries: Vec<_> = models
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let exact = native.iter().find(|p| p["slug"] == m.id);
            let mut row = exact
                .unwrap_or(base)
                .as_object()
                .cloned()
                .unwrap_or_default();
            let detail = if m.description.is_empty() {
                row.get("description")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Model exposed by the configured endpoint.")
            } else {
                &m.description
            };
            row.insert("description".into(), json!(detail));
            row.extend([
                ("slug".into(), json!(m.id)),
                ("display_name".into(), json!(label(m))),
                ("priority".into(), json!(i + 1)),
                ("visibility".into(), json!("list")),
                ("supported_in_api".into(), json!(true)),
            ]);
            if exact.is_none() {
                row.insert("shell_type".into(), json!("shell_command"));
                row.insert("tool_mode".into(), json!("direct"));
                row.remove("multi_agent_reasoning_effort");
            }
            for (k, n) in [
                ("context_window", m.window),
                ("max_context_window", m.max_window),
                ("effective_context_window_percent", m.effective_percent),
            ] {
                if n > 0 {
                    row.insert(k.into(), json!(n));
                }
            }
            if let Some(inputs) = &m.inputs {
                row.insert("input_modalities".into(), json!(inputs));
            }
            if let Some(levels) = m.efforts.as_ref().filter(|l| !l.is_empty()) {
                let choices: Vec<_> = levels
                    .iter()
                    .map(|e| {
                        let description = match e.as_str() {
                            "none" => "No reasoning",
                            "minimal" => "Minimal reasoning",
                            "low" => "Lighter reasoning",
                            "medium" => "Balanced reasoning",
                            "high" => "Deeper reasoning",
                            "xhigh" => "Extra deep reasoning",
                            "max" => "Maximum reasoning",
                            "ultra" => "Maximum reasoning with delegation",
                            _ => "",
                        };
                        json!({"effort":e,"description":description})
                    })
                    .collect();
                row.insert("supported_reasoning_levels".into(), json!(choices));
                row.insert(
                    "default_reasoning_level".into(),
                    json!(if levels.contains(&m.default_effort) {
                        &m.default_effort
                    } else {
                        &levels[0]
                    }),
                );
            }
            row
        })
        .collect();
    json!({"models":entries})
}
pub fn apply_codex(models: &[Model], loc: &Locations, saved: &mut ManagedState) -> Result<()> {
    let prior = read_optional(&loc.codex_config)?;
    let source = std::str::from_utf8(prior.as_deref().unwrap_or_default())?;
    let path = loc
        .codex_catalog
        .to_str()
        .context("Codex catalog path is not UTF-8")?;
    if saved.codex.is_none() {
        let (_, line, original) = pointer(source).unwrap_or_default();
        saved.codex = Some(
            json!({"originalPointer":original,"originalLine":line,"hadConfig":prior.is_some(),"managedPath":path}),
        );
    }
    let native = host::output(
        "codex",
        &["debug", "models", "--bundled"],
        Duration::from_secs(3),
    )
    .ok()
    .filter(|o| o.status.success() && o.stdout.len() <= 16 << 20)
    .and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok())
    .and_then(|mut doc| doc["models"].take().as_array().cloned())
    .unwrap_or_default();
    write_json(&loc.codex_catalog, &codex_catalog(models, &native))?;
    write_file(
        &loc.codex_config,
        set_pointer(source, Some(&pointer_assignment(path))).as_bytes(),
    )
}
pub fn restore_codex(loc: &Locations, saved: &mut ManagedState) -> Result<()> {
    let Some(state) = &saved.codex else {
        return Ok(());
    };
    let path = state["managedPath"]
        .as_str()
        .context("missing managed Codex catalog path")?;
    let prior = read_optional(&loc.codex_config)?;
    let source = std::str::from_utf8(prior.as_deref().unwrap_or_default())?;
    if pointer(source).is_some_and(|(_, _, p)| Path::new(&p) == Path::new(path)) {
        let line = state["originalLine"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                state["originalPointer"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(pointer_assignment)
            });
        let next = set_pointer(source, line.as_deref());
        if state["hadConfig"] != true && next.trim().is_empty() {
            remove_file(&loc.codex_config)?;
        } else {
            write_file(&loc.codex_config, next.as_bytes())?;
        }
    }
    if Path::new(path) == loc.codex_catalog {
        remove_file(&loc.codex_catalog)?;
    }
    saved.codex = None;
    Ok(())
}

static CLAUDE_ALIAS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^claude-(mythos|fable)-[0-9a-f]{6}$").unwrap());
fn claude_builtin(id: &str) -> bool {
    let base = id.trim_end_matches("[1m]").to_lowercase();
    base.starts_with("claude-") && !CLAUDE_ALIAS.is_match(&base)
}
fn claude_projection(models: &[Model]) -> (Value, Object) {
    let mut windows = Object::new();
    let rows: Vec<_> = ordered(models)
        .into_iter()
        .map(|m| {
            let mut id = m.claude_alias.clone();
            if id.is_empty() {
                id = format!(
                    "claude-mythos-{}",
                    &format!("{:x}", Sha256::digest(m.id.as_bytes()))[..6]
                );
                if m.window >= 1_000_000 {
                    id.push_str("[1m]");
                }
            }
            let builtin = claude_builtin(&id);
            let mut row = json!({"model":id});
            if !builtin {
                if !m.label.is_empty() {
                    row["label"] = json!(m.label);
                }
                row["description"] = json!(if m.description.is_empty() {
                    "\u{200b}"
                } else {
                    &m.description
                });
            }
            let behavior = if !m.behaves_as.is_empty() {
                &m.behaves_as
            } else if builtin {
                ""
            } else if m.window >= 1_000_000 {
                "claude-opus-5-5"
            } else if m.window > 200_000 {
                "claude-opus-4-8"
            } else {
                "claude-sonnet-4-6"
            };
            if !behavior.is_empty() {
                row["behavesAs"] = json!(behavior);
            }
            let window = if m.window > 0 {
                json!({"autoCompactWindow":m.window.clamp(100_000,1_000_000)})
            } else {
                json!({})
            };
            if let Some(base) = id.strip_suffix("[1m]") {
                windows.insert(base.into(), window.clone());
            }
            windows.insert(id, window);
            row
        })
        .collect();
    (
        json!({"replaceBuiltInOptions":true,"options":rows}),
        windows,
    )
}
fn restore_window(
    current: &mut Object,
    original: &Object,
    last: Option<&Value>,
    id: &str,
) -> Result<()> {
    let key = "autoCompactWindow";
    let mut entry = object(current.get(id), "Claude modelSettings entry")?;
    let prior = object(original.get(id), "Claude modelSettings entry")?;
    if let Some(last) = last
        && entry.get(key) != object(Some(last), "Claude modelSettings entry")?.get(key)
    {
        return Ok(());
    }
    if let Some(window) = prior.get(key) {
        entry.insert(key.into(), window.clone());
    } else {
        entry.remove(key);
    }
    if entry.is_empty() && !original.contains_key(id) {
        current.remove(id);
    } else {
        current.insert(id.into(), Value::Object(entry));
    }
    Ok(())
}
pub fn apply_claude(models: &[Model], loc: &Locations, saved: &mut ManagedState) -> Result<()> {
    let (mut settings, exists) = read_settings(&loc.claude_settings)?;
    let mut current = object(settings.get("modelSettings"), "Claude modelSettings")?;
    let snapshot = saved.claude_snapshot.get_or_insert_with(|| {
        Value::Object(
            ["modelPicker", "modelSettings"]
                .iter()
                .filter_map(|&k| settings.get(k).cloned().map(|v| (k.to_owned(), v)))
                .collect(),
        )
    });
    saved.claude_had_settings.get_or_insert(exists);
    let original = object(snapshot.get("modelSettings"), "Claude modelSettings")?;
    let (picker, mut windows) = claude_projection(models);
    let last = saved.claude_last_settings.as_ref();
    for id in saved
        .claude_aliases
        .iter()
        .flatten()
        .filter(|id| !windows.contains_key(*id))
    {
        restore_window(&mut current, &original, last.and_then(|v| v.get(id)), id)?;
    }
    for (id, projected) in &mut windows {
        let mut entry = object(current.get(id), "Claude modelSettings entry")?;
        if let Some(window) = projected.get("autoCompactWindow") {
            entry.insert("autoCompactWindow".into(), window.clone());
        } else {
            entry.remove("autoCompactWindow");
        }
        *projected = Value::Object(entry);
        current.insert(id.clone(), projected.clone());
    }
    settings.insert("modelPicker".into(), picker.clone());
    if !current.is_empty() || settings.contains_key("modelSettings") {
        settings.insert("modelSettings".into(), Value::Object(current));
    }
    saved.claude_last_picker = Some(picker);
    saved.claude_aliases = Some(windows.keys().cloned().collect());
    saved.claude_last_settings = Some(Value::Object(windows));
    write_json(&loc.claude_settings, &settings)
}
pub fn restore_claude(loc: &Locations, saved: &mut ManagedState) -> Result<()> {
    let Some(snapshot) = &saved.claude_snapshot else {
        return Ok(());
    };
    let (mut settings, _) = read_settings(&loc.claude_settings)?;
    if saved.claude_last_picker.is_none()
        || settings.get("modelPicker") == saved.claude_last_picker.as_ref()
    {
        if let Some(prior) = snapshot.get("modelPicker") {
            settings.insert("modelPicker".into(), prior.clone());
        } else {
            settings.remove("modelPicker");
        }
    }
    let mut current = object(settings.get("modelSettings"), "Claude modelSettings")?;
    let original = object(snapshot.get("modelSettings"), "Claude modelSettings")?;
    for id in saved.claude_aliases.iter().flatten() {
        restore_window(
            &mut current,
            &original,
            saved.claude_last_settings.as_ref().and_then(|v| v.get(id)),
            id,
        )?;
    }
    if current.is_empty() && snapshot.get("modelSettings").is_none() {
        settings.remove("modelSettings");
    } else {
        settings.insert("modelSettings".into(), Value::Object(current));
    }
    if settings.is_empty() && saved.claude_had_settings == Some(false) {
        remove_file(&loc.claude_settings)?;
    } else {
        write_json(&loc.claude_settings, &settings)?;
    }
    saved.claude_snapshot = None;
    saved.claude_aliases = None;
    saved.claude_last_picker = None;
    saved.claude_last_settings = None;
    saved.claude_had_settings = None;
    Ok(())
}

fn pi_entries(models: &[Model], api: &str, prior: Option<&Value>) -> Vec<Value> {
    const LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
    let old: BTreeMap<_, _> = prior
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| Some((v.get("id")?.as_str()?, v.as_object()?)))
        .collect();
    ordered(models)
        .into_iter()
        .map(|m| {
            let mut row = old
                .get(m.id.as_str())
                .map(|row| (*row).clone())
                .unwrap_or_default();
            let api = row
                .get("api")
                .and_then(Value::as_str)
                .unwrap_or(api)
                .to_owned();
            row.insert("id".into(), json!(m.id));
            row.insert("name".into(), json!(label(m)));
            let effective = if (1..100).contains(&m.effective_percent) {
                m.window.saturating_mul(m.effective_percent) / 100
            } else {
                m.window
            };
            let window = if effective > 0 { effective } else { m.window };
            if window > 0 {
                row.insert("contextWindow".into(), json!(window));
            }
            let cap = if window > 0 { window } else { 128_000 };
            row.insert(
                "maxTokens".into(),
                json!(if m.max_output > 0 {
                    m.max_output.min(cap)
                } else {
                    cap
                }),
            );
            let supported = |level: &str| {
                level != "off"
                    && m.efforts
                        .as_ref()
                        .is_some_and(|e| e.iter().any(|x| x == level))
            };
            let reasoning = LEVELS.iter().any(|level| supported(level));
            row.insert("reasoning".into(), json!(reasoning));
            if reasoning {
                let thinking: Object = LEVELS
                    .into_iter()
                    .map(|l| {
                        (
                            l.into(),
                            if supported(l)
                                && (api != "anthropic-messages"
                                    || ["low", "medium", "high", "max"].contains(&l))
                            {
                                json!(l)
                            } else {
                                Value::Null
                            },
                        )
                    })
                    .collect();
                row.insert("thinkingLevelMap".into(), Value::Object(thinking));
            }
            if let Some(inputs) = &m.inputs {
                row.insert(
                    "input".into(),
                    if inputs.iter().any(|x| x == "image") {
                        json!(["text", "image"])
                    } else {
                        json!(["text"])
                    },
                );
            } else if row.get("input").is_none_or(Value::is_null) {
                row.insert("input".into(), json!(["text"]));
            }
            if let Some(limits) = &m.input_limits {
                row.insert("inputLimits".into(), limits.clone());
            }
            let mut cost = json!({"input":0,"output":0,"cacheRead":0,"cacheWrite":0})
                .as_object()
                .unwrap()
                .clone();
            if let Some(previous) = row.get("cost").and_then(Value::as_object) {
                cost.extend(previous.clone());
            }
            row.insert("cost".into(), Value::Object(cost));
            if api == "openai-completions" {
                let mut compat = row
                    .get("compat")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                compat.insert("supportsReasoningEffort".into(), json!(true));
                row.insert("compat".into(), Value::Object(compat));
            }
            if let Some(published) = m
                .pi_compat
                .as_ref()
                .and_then(|compat| compat.get(&api))
                .and_then(Value::as_object)
            {
                let mut compat = row
                    .get("compat")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                for (key, value) in published {
                    compat.entry(key.clone()).or_insert_with(|| value.clone());
                }
                row.insert("compat".into(), Value::Object(compat));
            }
            Value::Object(row)
        })
        .collect()
}
fn write_pi(path: &Path, mut root: Object, providers: Object) -> Result<()> {
    root.insert("providers".into(), Value::Object(providers));
    root.entry("$schema")
        .or_insert_with(|| json!("https://pi.dev/schemas/models.schema.json"));
    write_json(path, &root)
}
// Older releases stored one last list and a snapshot of all providers. Only
// the provider matching the recorded URL and list can be attributed to it.
fn migrate_pi(saved: &mut ManagedState, providers: &Object) {
    let Some(last) = saved.pi_last_models.take() else {
        return;
    };
    let old = saved.pi_snapshot.take();
    let mut candidates = providers.iter().filter(|(_, entry)| {
        entry.get("models") == Some(&last)
            && saved
                .pi_last_base_url
                .as_deref()
                .is_none_or(|url| entry["baseUrl"] == url)
    });
    if let Some((id, _)) = candidates.next()
        && candidates.next().is_none()
        && let Some(prior) = old.as_ref().and_then(|v| v.get(id))
    {
        let mut fields = Object::new();
        for key in ["api", "models"] {
            if let Some(value) = prior.get(key) {
                fields.insert(key.into(), value.clone());
            }
        }
        saved.pi_snapshot = Some(json!({(id):fields}));
        saved.pi_projections.insert(id.clone(), last);
    }
    saved.pi_last_base_url = None;
    saved.pi_last_api = None;
    saved.pi_last_model_ids = None;
}

pub fn apply_pi(models: &[Model], loc: &Locations, saved: &mut ManagedState) -> Result<()> {
    let doc = pi_doc(&loc.pi_models)?;
    let root = object(Some(&doc), "pi models.json")?;
    let mut providers = object(root.get("providers"), "pi models.json providers")?;
    migrate_pi(saved, &providers);
    let id = pi_provider_id(&doc);
    let mut entry = object(
        Some(providers.get(&id).context("pi provider is missing")?),
        "pi provider",
    )?;
    // Store only the fields this projection may replace. Provider credentials stay in pi.
    let snapshot = saved.pi_snapshot.get_or_insert_with(|| json!({}));
    snapshot
        .as_object_mut()
        .context("saved pi providers must be an object")?
        .entry(id.clone())
        .or_insert_with(|| {
            Value::Object(
                ["models", "api"]
                    .iter()
                    .filter_map(|&k| entry.get(k).cloned().map(|v| (k.to_owned(), v)))
                    .collect(),
            )
        });
    saved.pi_had_file.get_or_insert(loc.pi_models.try_exists()?);
    let api = entry
        .get("api")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("openai-completions")
        .to_owned();
    let models_json = json!(pi_entries(models, &api, entry.get("models")));
    entry.insert("api".into(), json!(api));
    entry.insert("models".into(), models_json.clone());
    saved.pi_projections.insert(id.clone(), models_json);
    providers.insert(id, Value::Object(entry));
    write_pi(&loc.pi_models, root, providers)
}
pub fn restore_pi(loc: &Locations, saved: &mut ManagedState) -> Result<()> {
    if saved.pi_snapshot.is_none() {
        return Ok(());
    }
    if loc.pi_models.try_exists()? {
        let doc = pi_doc(&loc.pi_models)?;
        let root = object(Some(&doc), "pi models.json")?;
        let mut providers = object(root.get("providers"), "pi models.json providers")?;
        migrate_pi(saved, &providers);
        let mut changed = false;
        for (id, last) in &saved.pi_projections {
            let Some(original) = saved.pi_snapshot.as_ref().and_then(|v| v.get(id)) else {
                continue;
            };
            let Some(current) = providers.get_mut(id).and_then(Value::as_object_mut) else {
                continue;
            };
            if current.get("models") != Some(last) {
                continue;
            }
            if let Some(models) = original.get("models") {
                current.insert("models".into(), models.clone());
            } else {
                current.remove("models");
            }
            if original.get("api").is_none()
                && current.get("api").and_then(Value::as_str) == Some("openai-completions")
            {
                current.remove("api");
            }
            changed = true;
        }
        if changed {
            write_pi(&loc.pi_models, root, providers)?;
        }
    }
    saved.pi_projections.clear();
    saved.pi_snapshot = None;
    saved.pi_last_models = None;
    saved.pi_last_model_ids = None;
    saved.pi_last_base_url = None;
    saved.pi_last_api = None;
    saved.pi_had_file = None;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::ManagedState;
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };
    fn fixture() -> Locations {
        let root = std::env::temp_dir().join(format!(
            "model-list-rust-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        Locations {
            data: root.join("data"),
            config: root.join("data/config.json"),
            state: root.join("data/state.json"),
            lock: root.join("data/lock"),
            codex_config: root.join("codex/config.toml"),
            codex_catalog: root.join("codex/catalog.json"),
            claude_settings: root.join("claude/settings.json"),
            pi_models: root.join("pi/models.json"),
            dsh_profile: "web".into(),
            dsh_manifest: root.join("dsh/package.json"),
            dsh_patch: root.join("dsh/cordis.patch.yml"),
            dsh_status: root.join("dsh/status.json"),
            dsh_control: root.join("dsh/control.json"),
        }
    }
    #[test]
    fn claude_projection_and_restore_preserve_unmanaged_settings() {
        let loc = fixture();
        write_json(&loc.claude_settings,&json!({"env":{"keep":"x"},"modelPicker":{"prior":true},"modelSettings":{"claude-mythos-abcdef":{"autoCompactWindow":150000,"custom":7},"user":{"custom":true}}})).unwrap();
        let m = Model {
            id: "remote".into(),
            label: "Remote".into(),
            claude_alias: "claude-mythos-abcdef".into(),
            window: 500000,
            ..Model::default()
        };
        let mut saved = ManagedState::default();
        apply_claude(&[m], &loc, &mut saved).unwrap();
        let current = crate::store::read_json(&loc.claude_settings).unwrap();
        assert_eq!(
            current["modelSettings"]["claude-mythos-abcdef"]["autoCompactWindow"],
            500000
        );
        assert_eq!(
            current["modelSettings"]["claude-mythos-abcdef"]["custom"],
            7
        );
        assert_eq!(current["modelSettings"]["user"]["custom"], true);
        restore_claude(&loc, &mut saved).unwrap();
        let restored = crate::store::read_json(&loc.claude_settings).unwrap();
        assert_eq!(restored["modelPicker"]["prior"], true);
        assert_eq!(
            restored["modelSettings"]["claude-mythos-abcdef"]["autoCompactWindow"],
            150000
        );
        assert_eq!(restored["env"]["keep"], "x");
    }

    #[test]
    fn pi_projection_reads_jsonc_and_keeps_other_provider_fields() {
        let loc = fixture();
        fs::create_dir_all(loc.pi_models.parent().unwrap()).unwrap();
        fs::write(&loc.pi_models,r#"{"providers":{"gateway":{"baseUrl":"http://127.0.0.1:8123/v1","api":"openai-completions","modelOverrides":{"x":{"contextWindow":99}},"models":[{"id":"m","name":"Local name","cost":{"input":2},},],},"other":{"baseUrl":"https://other","models":[{"id":"leave"}],},},}"#).unwrap();
        let model = Model {
            id: "m".into(),
            label: "Remote".into(),
            window: 200000,
            max_output: 10000,
            inputs: Some(vec!["text".into()]),
            ..Model::default()
        };
        let mut saved = ManagedState::default();
        apply_pi(&[model], &loc, &mut saved).unwrap();
        let data = crate::store::read_json(&loc.pi_models).unwrap();
        assert_eq!(data["providers"]["gateway"]["models"][0]["name"], "Remote");
        assert_eq!(
            data["providers"]["gateway"]["modelOverrides"]["x"]["contextWindow"],
            99
        );
        assert_eq!(
            data["providers"]["gateway"]["models"][0]["cost"]["input"],
            2
        );
        assert_eq!(data["providers"]["other"]["models"][0]["id"], "leave");
        restore_pi(&loc, &mut saved).unwrap();
        let data = crate::store::read_json(&loc.pi_models).unwrap();
        assert_eq!(
            data["providers"]["gateway"]["models"][0]["name"],
            "Local name"
        );
        assert_eq!(data["providers"]["other"]["models"][0]["id"], "leave");
        let _ = fs::remove_dir_all(loc.data.parent().unwrap());
    }
    #[test]
    fn pi_projection_applies_catalog_compat_only_for_the_selected_api() {
        let unpublished = [Model {
            id: "m".into(),
            ..Model::default()
        }];
        assert!(
            pi_entries(&unpublished, "openai-responses", None)[0]
                .get("compat")
                .is_none()
        );
        let models = crate::catalog::normalize(
            vec![crate::catalog::ModelRow {
                id: "m".into(),
                fields: json!({"pi_compat":{"openai-responses":{"supportsMidConvoSystemMessages":true}}}),
            }],
            vec![],
        );
        let rows = pi_entries(&models, "openai-responses", None);
        assert_eq!(rows[0]["compat"]["supportsMidConvoSystemMessages"], true);
        assert!(rows[0]["compat"].get("supportsReasoningEffort").is_none());
        let prior = json!([{"id":"m","compat":{
            "supportsMidConvoSystemMessages":false,"supportsStrictMode":true
        }}]);
        let rows = pi_entries(&models, "openai-responses", Some(&prior));
        assert_eq!(rows[0]["compat"], prior[0]["compat"]);
        for api in ["openai-completions", "anthropic-messages"] {
            let rows = pi_entries(&models, api, None);
            assert!(
                rows[0]["compat"]
                    .get("supportsMidConvoSystemMessages")
                    .is_none()
            );
        }
        let prior = json!([{"id":"m","api":"anthropic-messages"}]);
        let rows = pi_entries(&models, "openai-responses", Some(&prior));
        assert!(rows[0].get("compat").is_none());
        let prior = json!([{"id":"m","api":"openai-responses"}]);
        let rows = pi_entries(&models, "anthropic-messages", Some(&prior));
        assert_eq!(rows[0]["compat"]["supportsMidConvoSystemMessages"], true);
    }
    #[test]
    fn codex_pointer_restore_keeps_comments_and_other_lines() {
        let loc = fixture();
        fs::create_dir_all(loc.codex_config.parent().unwrap()).unwrap();
        fs::write(&loc.codex_config,"# user comment\nmodel_provider = 'custom'\n\n[model_providers.custom]\nbase_url = 'https://example.test'\n").unwrap();
        let mut saved = ManagedState::default();
        let m = Model {
            id: "remote".into(),
            label: "Remote".into(),
            window: 100000,
            ..Model::default()
        };
        apply_codex(&[m], &loc, &mut saved).unwrap();
        let updated = fs::read_to_string(&loc.codex_config).unwrap();
        assert!(updated.contains("# user comment"));
        assert!(updated.contains("[model_providers.custom]"));
        assert!(updated.contains("model_catalog_json"));
        restore_codex(&loc, &mut saved).unwrap();
        let restored = fs::read_to_string(&loc.codex_config).unwrap();
        assert!(restored.contains("model_provider = 'custom'"));
        assert!(!restored.contains("model_catalog_json"));
    }
}
