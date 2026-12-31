use crate::{
    catalog::{Credential, Provider},
    store::{Locations, read_json},
};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{collections::BTreeMap, env, fs, path::Path};

fn first<'a>(xs: impl IntoIterator<Item = &'a str>) -> String {
    xs.into_iter()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .to_owned()
}
fn add(out: &mut Vec<Credential>, value: impl Into<String>, mode: &str) {
    let value = value.into().trim().to_owned();
    if !value.is_empty() && !out.iter().any(|c| c.value == value && c.mode == mode) {
        out.push(Credential {
            value,
            mode: mode.to_owned(),
        })
    }
}
fn path_string(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").trim().to_owned()
}
fn trusts_inherited_credentials(base: &str, inherited: &str) -> bool {
    !base.is_empty()
        && (inherited.trim().is_empty() || endpoint_root(inherited) == endpoint_root(base))
}

#[derive(serde::Deserialize, Default, Clone)]
struct CodexDoc {
    model_provider: Option<String>,
    openai_base_url: Option<String>,
    #[serde(default)]
    model_providers: BTreeMap<String, CodexProvider>,
}
#[derive(serde::Deserialize, Default, Clone)]
struct CodexProvider {
    base_url: Option<String>,
    env_key: Option<String>,
    model_catalog_url: Option<String>,
    experimental_bearer_token: Option<String>,
    requires_openai_auth: Option<bool>,
}
fn codex(path: &Path) -> Result<(Provider, String)> {
    let text = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let doc: CodexDoc = toml::from_str(&text)
        .map_err(|_| anyhow::anyhow!("Codex config.toml is not valid TOML"))?;
    let id = doc.model_provider.unwrap_or_else(|| "openai".into());
    let selected = doc.model_providers.get(&id).cloned().unwrap_or_default();
    let mut p = Provider {
        base_url: selected.base_url.unwrap_or_default(),
        kind: "openai".into(),
        auth_env: selected.env_key.unwrap_or_default(),
        auth_mode: "bearer".into(),
        metadata_url: selected.model_catalog_url.unwrap_or_default(),
        ..Provider::default()
    };
    if id == "openai" {
        p.base_url = first([
            doc.openai_base_url.as_deref().unwrap_or(""),
            env::var("OPENAI_BASE_URL").as_deref().unwrap_or(""),
        ]);
    }
    let mut keys = vec![];
    if !p.auth_env.is_empty() {
        add(
            &mut keys,
            env::var(&p.auth_env).unwrap_or_default(),
            "bearer",
        );
        if keys.is_empty() {
            bail!("the selected Codex provider's API key environment variable is empty")
        }
    } else if let Some(token) = selected.experimental_bearer_token.filter(|s| !s.is_empty()) {
        add(&mut keys, token, "bearer");
    } else if selected.requires_openai_auth.unwrap_or(false) || id == "openai" {
        add(
            &mut keys,
            env::var("OPENAI_API_KEY").unwrap_or_default(),
            "bearer",
        );
        match read_json(&path.with_file_name("auth.json")) {
            Ok(auth) => add(&mut keys, path_string(&auth, "OPENAI_API_KEY"), "bearer"),
            Err(_) if keys.is_empty() => bail!("could not read the API key from Codex auth.json"),
            Err(_) => {}
        }
    }
    let key = keys.first().map(|c| c.value.clone()).unwrap_or_default();
    p.credentials = keys;
    Ok((p, key))
}

fn strip_jsonc(input: &str) -> String {
    fn clean(bytes: &[u8], comments: bool) -> Vec<u8> {
        let mut output = Vec::with_capacity(bytes.len());
        let mut i = 0;
        let mut string = false;
        while i < bytes.len() {
            let c = bytes[i];
            if string && c == 92 && i + 1 < bytes.len() {
                output.extend_from_slice(&bytes[i..i + 2]);
                i += 2;
                continue;
            }
            if c == b'"' {
                string = !string;
            }
            if !string {
                if comments && bytes[i..].starts_with(b"//") {
                    while i < bytes.len() && bytes[i] != 10 {
                        i += 1;
                    }
                    continue;
                }
                if !comments
                    && c == b','
                    && matches!(
                        bytes[i + 1..].iter().find(|x| !x.is_ascii_whitespace()),
                        Some(b'}' | b']')
                    )
                {
                    i += 1;
                    continue;
                }
            }
            output.push(c);
            i += 1;
        }
        output
    }
    String::from_utf8(clean(&clean(input.as_bytes(), true), false))
        .expect("JSONC cleanup preserves UTF-8")
}
pub fn pi_doc(path: &Path) -> Result<Value> {
    match fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&strip_jsonc(&s)).context("pi models.json is not valid JSON"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(serde_json::json!({"providers":{}}))
        }
        Err(_) => bail!("could not read pi models.json"),
    }
}
pub fn pi_provider_id(doc: &Value) -> String {
    if let Ok(id) = env::var("PI_PROVIDER")
        && !id.trim().is_empty()
    {
        return id.trim().into();
    }
    let providers = &doc["providers"];
    if let Some(m) = providers.as_object() {
        let mut ids: Vec<_> = m
            .iter()
            .filter(|(_, v)| !path_string(v, "baseUrl").is_empty())
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        if let Some(id) = ids.first() {
            return id.clone();
        }
        let mut all: Vec<_> = m.keys().cloned().collect();
        all.sort();
        if let Some(id) = all.first() {
            return id.clone();
        }
    }
    "pi".into()
}
fn pi_key(value: &str) -> String {
    let x = value.trim();
    if x.starts_with("$$") || x.starts_with("$!") {
        return x[1..].into();
    }
    if x.starts_with('!') {
        return String::new();
    }
    if let Some(name) = x.strip_prefix('$') {
        let name = name.trim_start_matches('{').trim_end_matches('}');
        return env::var(name).unwrap_or_default().trim().into();
    }
    x.into()
}
fn pi(path: &Path) -> Result<(Provider, String)> {
    let doc = pi_doc(path)?;
    let id = pi_provider_id(&doc);
    let entry = &doc["providers"][&id];
    let api = path_string(entry, "api");
    let mut p = Provider {
        base_url: path_string(entry, "baseUrl"),
        kind: if api.to_lowercase().contains("anthropic") {
            "anthropic"
        } else {
            "openai"
        }
        .into(),
        auth_mode: if api.to_lowercase().contains("anthropic") {
            "x-api-key"
        } else {
            "bearer"
        }
        .into(),
        ..Provider::default()
    };
    if p.base_url.is_empty() {
        bail!("pi provider {id:?} has no baseUrl in {}", path.display())
    }
    let mut keys = vec![];
    add(
        &mut keys,
        pi_key(entry["apiKey"].as_str().unwrap_or("")),
        &p.auth_mode,
    );
    if env::var("PI_PROVIDER").ok().as_deref() == Some(&id) {
        add(
            &mut keys,
            env::var("OPENAI_API_KEY").unwrap_or_default(),
            "bearer",
        );
        add(
            &mut keys,
            env::var("ANTHROPIC_API_KEY").unwrap_or_default(),
            "x-api-key",
        )
    }
    let auth = read_json(&path.with_file_name("auth.json"))?;
    let stored = &auth[&id];
    if stored["type"].as_str().unwrap_or("").is_empty() || stored["type"] == "api_key" {
        add(&mut keys, path_string(stored, "key"), &p.auth_mode)
    }
    if keys.is_empty() {
        bail!("no key for pi provider {id:?}; write one in models.json or sign in with pi's /login")
    }
    let key = keys[0].value.clone();
    p.credentials = keys;
    Ok((p, key))
}

pub fn resolve(loc: &Locations, host: &str) -> Result<(Provider, String)> {
    match host {
        "codex" => codex(&loc.codex_config),
        "pi" => pi(&loc.pi_models),
        "claude" => claude(&loc.claude_settings),
        _ => bail!("invalid host, use codex, claude, pi or dsh"),
    }
}
fn endpoint_root(s: &str) -> String {
    let mut x = s.trim().trim_end_matches('/').to_owned();
    if x.to_lowercase().ends_with("/v1") {
        x.truncate(x.len() - 3)
    }
    x.trim_end_matches('/').to_owned()
}
#[derive(Default)]
struct Desktop {
    base: String,
    key: String,
    scheme: String,
    sealed: bool,
}
fn desktop_dirs() -> Vec<std::path::PathBuf> {
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)
        .unwrap_or_default();
    let roots = if cfg!(windows) {
        env::var_os("LOCALAPPDATA")
            .map(std::path::PathBuf::from)
            .into_iter()
            .chain([home.join("AppData/Local")])
            .chain(env::var_os("APPDATA").map(std::path::PathBuf::from))
            .collect::<Vec<_>>()
    } else if cfg!(target_os = "macos") {
        vec![home.join("Library/Application Support")]
    } else {
        vec![
            env::var_os("XDG_CONFIG_HOME")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| home.join(".config")),
        ]
    };
    roots
        .into_iter()
        .map(|root| root.join("Claude-3p/configLibrary"))
        .collect()
}
fn applied_configs(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    if let Ok(meta) = read_json(&dir.join("_meta.json"))
        && let Some(id) = meta["appliedId"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && !s.contains(['/', '\\']))
    {
        out.push(dir.join(format!("{id}.json")));
    }
    let mut rest: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.file_type().is_ok_and(|t| t.is_file())
                && e.path().extension().is_some_and(|x| x == "json")
                && e.file_name() != "_meta.json"
                && !out.contains(&e.path())
        })
        .collect();
    rest.sort_by_key(|e| std::cmp::Reverse(e.metadata().and_then(|m| m.modified()).ok()));
    out.extend(rest.into_iter().map(|e| e.path()));
    out
}
fn desktop_gateway() -> Desktop {
    for dir in desktop_dirs() {
        for path in applied_configs(&dir) {
            let Ok(v) = read_json(&path) else { continue };
            let base = path_string(&v, "inferenceGatewayBaseUrl");
            if base.is_empty() {
                continue;
            }
            let raw = path_string(&v, "inferenceGatewayApiKey");
            let sealed = raw.starts_with("__sealed__:");
            let key = if sealed {
                crate::sealed::open(&raw, "inferenceGatewayApiKey").unwrap_or_default()
            } else {
                raw
            };
            let key_is_sealed = sealed && key.is_empty();
            return Desktop {
                base,
                key,
                scheme: path_string(&v, "inferenceGatewayAuthScheme"),
                sealed: key_is_sealed,
            };
        }
    }
    Desktop::default()
}
fn claude(path: &Path) -> Result<(Provider, String)> {
    let config = read_json(path).context("could not read Claude Code settings.json")?;
    let configured = path_string(&config["env"], "ANTHROPIC_BASE_URL");
    let inherited = env::var("ANTHROPIC_BASE_URL").unwrap_or_default();
    let desktop = if configured.trim().is_empty() && inherited.trim().is_empty() {
        desktop_gateway()
    } else {
        Desktop::default()
    };
    let named = first([configured.as_str(), desktop.base.as_str()]);
    let base = first([named.as_str(), inherited.as_str()]);
    let trusts_inherited = trusts_inherited_credentials(&base, &inherited);
    let mut p = Provider {
        base_url: base,
        kind: "anthropic".into(),
        auth_mode: "x-api-key".into(),
        ..Provider::default()
    };
    add(
        &mut p.credentials,
        path_string(&config["env"], "ANTHROPIC_AUTH_TOKEN"),
        "anthropic-token",
    );
    add(
        &mut p.credentials,
        path_string(&config["env"], "ANTHROPIC_API_KEY"),
        "x-api-key",
    );
    let desktop_mode = if desktop.scheme.to_lowercase().contains("bearer") {
        "anthropic-token"
    } else {
        "x-api-key"
    };
    add(&mut p.credentials, desktop.key, desktop_mode);
    if trusts_inherited {
        add(
            &mut p.credentials,
            env::var("ANTHROPIC_AUTH_TOKEN").unwrap_or_default(),
            "anthropic-token",
        );
        add(
            &mut p.credentials,
            env::var("ANTHROPIC_API_KEY").unwrap_or_default(),
            "x-api-key",
        );
    }
    let Some(cred) = p.credentials.first() else {
        if desktop.sealed {
            bail!(
                "the Claude Desktop app holds the gateway key sealed, so this hook cannot read it; give the hook a key of its own in Claude Code settings.json"
            );
        }
        bail!(
            "no gateway key reached this hook; set ANTHROPIC_AUTH_TOKEN or ANTHROPIC_API_KEY in Claude Code settings.json"
        )
    };
    p.auth_mode = cred.mode.clone();
    let key = cred.value.clone();
    Ok((p, key))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn jsonc_keeps_slashes_in_urls_and_trailing_comma() {
        let s = r#"{"url":"https://host//v1","x":[1,],}"#;
        let v: Value = serde_json::from_str(&strip_jsonc(s)).unwrap();
        assert_eq!(v["url"], "https://host//v1");
        assert_eq!(v["x"][0], 1)
    }
    #[test]
    fn endpoint_equivalence_ignores_v1() {
        assert_eq!(endpoint_root("https://a/v1/"), endpoint_root("https://a"))
    }
    #[test]
    fn inherited_credentials_follow_the_resolved_endpoint() {
        assert!(trusts_inherited_credentials(
            "https://gateway.example/",
            "https://gateway.example/v1/"
        ));
        assert!(!trusts_inherited_credentials(
            "https://desktop.example/",
            "https://shell.example/"
        ));
        assert!(!trusts_inherited_credentials("", "https://shell.example/"));
    }
}
