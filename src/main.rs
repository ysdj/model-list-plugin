mod catalog;
mod dsh;
mod host;
mod projection;
mod provider;
mod public_catalog;
mod sealed;
mod store;

use anyhow::{Result, anyhow, bail};
use catalog::fetch_catalog;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    env,
    path::Path,
    time::{Duration, Instant},
};
use store::{
    Config, Locations, Lock, State, TARGET_NAMES, Targets, VERSION, load_config, load_state,
    write_json,
};

type Object = Map<String, Value>;
fn valid_host(host: &str) -> bool {
    host.is_empty() || TARGET_NAMES.contains(&host)
}
fn help() {
    println!(
        "model-list-plugin {VERSION}\nCommands: install enable disable sync status update uninstall hook\nOptions: --host codex|claude|pi|dsh --force --defer\nDSH: install, enable, disable, sync, status, uninstall (bundle owns models; no hook)"
    );
}
fn parse(args: Vec<String>) -> Result<(String, BTreeMap<String, String>)> {
    let mut args = args.into_iter();
    let first = args.next();
    let (command, rest) = match first {
        Some(c) if !c.starts_with('-') => (c, args.collect::<Vec<_>>()),
        other => ("status".into(), other.into_iter().chain(args).collect()),
    };
    let mut opts = BTreeMap::new();
    let mut i = 0;
    while i < rest.len() {
        let item = &rest[i];
        if !item.starts_with("--") {
            bail!("unexpected argument {item:?}")
        }
        let tail = &item[2..];
        let (name, value) = if let Some((n, v)) = tail.split_once('=') {
            (n.to_owned(), v.to_owned())
        } else if rest.get(i + 1).is_some_and(|v| !v.starts_with("--")) {
            i += 1;
            (tail.to_owned(), rest[i].clone())
        } else {
            (tail.into(), "true".into())
        };
        opts.insert(name, value);
        i += 1;
    }
    Ok((command, opts))
}
fn print(value: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).expect("serializable JSON value")
    );
}
fn migrate(loc: &Locations) -> Result<()> {
    if loc.config.try_exists()? {
        return Ok(());
    }
    for name in ["CLAUDE_PLUGIN_DATA", "PLUGIN_DATA"] {
        let Some(root) = env::var_os(name).filter(|p| !p.is_empty()) else {
            continue;
        };
        let root = Path::new(&root);
        if root == loc.data {
            continue;
        }
        let old = root.join("config.json");
        let Some(data) = store::read_optional(&old)? else {
            continue;
        };
        let _: Config = serde_json::from_slice(&data)
            .map_err(|_| anyhow!("invalid JSON in {}", old.display()))?;
        if let Some(state) = store::read_optional(&root.join("state.json"))? {
            let _: State = serde_json::from_slice(&state)
                .map_err(|_| anyhow!("invalid JSON in {}", root.join("state.json").display()))?;
            store::write_file(&loc.state, &state)?;
        }
        store::write_file(&loc.config, &data)?;
        break;
    }
    Ok(())
}
fn now() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}
fn due(previous: Option<&String>, interval: i64) -> bool {
    previous
        .and_then(|x| DateTime::parse_from_rfc3339(x).ok())
        .is_none_or(|t| Utc::now().signed_duration_since(t).num_seconds() >= interval)
}
fn provider_source(loc: &Locations, host: &str) -> Value {
    if host == "dsh" {
        return dsh::status(loc);
    }
    match provider::resolve(loc, host) {
        Ok((p, key)) => {
            let safe = |url: &str| {
                catalog::endpoint(url)
                    .map(|u| {
                        let mut u = u;
                        u.set_query(None);
                        u.to_string()
                    })
                    .unwrap_or_else(|_| {
                        if url.trim().is_empty() {
                            String::new()
                        } else {
                            "invalid URL".into()
                        }
                    })
            };
            json!({"baseUrl":safe(&p.base_url),"catalogUrl":safe(&p.metadata_url),"authConfigured":!key.is_empty()})
        }
        Err(e) => {
            json!({"baseUrl":"","catalogUrl":"","authConfigured":false,"error":e.to_string()})
        }
    }
}
fn status(cfg: &Config, loc: &Locations, saved: &State, host: &str) -> Value {
    let names: Vec<_> = TARGET_NAMES
        .iter()
        .filter(|n| host.is_empty() || **n == host)
        .collect();
    let sources: Object = names
        .into_iter()
        .map(|n| ((*n).into(), provider_source(loc, n)))
        .collect();
    let paths = json!({"config":loc.config,"dataRoot":loc.data,"codexCatalog":loc.codex_catalog,"codexConfig":loc.codex_config,"claudeSettings":loc.claude_settings,"piModels":loc.pi_models,"dshPatch":loc.dsh_patch,"dshStatus":loc.dsh_status,"dshControl":loc.dsh_control});
    let mut result = json!({"version":VERSION,"enabled":cfg.enabled,"targets":cfg.targets,"syncIntervalSeconds":cfg.sync_interval_seconds,"sources":sources,"lastSyncAt":saved.last_sync_at,"lastSyncAtByTarget":saved.last_sync_at_by_target,"lastErrorByHost":saved.last_error_by_host,"modelCount":saved.model_ids.len(),"modelIds":saved.model_ids,"lastUpdateCheckAtByHost":saved.last_update_check_at_by_host,"lastUpdateErrorByHost":saved.last_update_error_by_host,"paths":paths});
    if host == "dsh" {
        result["modelCount"] = result["sources"]["dsh"]["modelCount"].clone();
        result["lastSyncAt"] = result["sources"]["dsh"]["lastPass"].clone();
        result.as_object_mut().unwrap().remove("modelIds");
    }
    result
}
fn target_paths(loc: &Locations, host: &str) -> Vec<std::path::PathBuf> {
    let mut paths = vec![loc.state.clone(), loc.config.clone()];
    match host {
        "codex" => paths.extend([loc.codex_config.clone(), loc.codex_catalog.clone()]),
        "claude" => paths.push(loc.claude_settings.clone()),
        "pi" => paths.push(loc.pi_models.clone()),
        "dsh" => paths.push(loc.dsh_control.clone()),
        _ => {}
    }
    paths
}
fn fetch_models(loc: &Locations, name: &str) -> Result<Vec<catalog::Model>> {
    let deadline = Instant::now() + Duration::from_secs(17);
    let (provider, key) = provider::resolve(loc, name)?;
    let mut models = fetch_catalog(&provider, &key, deadline)?;
    let need_pi = name == "pi"
        && models
            .iter()
            .any(|m| m.inputs.is_none() || m.efforts.is_none());
    let need_window = models.iter().any(|m| m.window == 0);
    if need_pi || need_window {
        let cache = public_catalog::load(loc, deadline);
        if need_pi {
            public_catalog::fill_pi(&mut models, &cache);
        }
        if need_window {
            models = public_catalog::fill_windows(models, &cache);
        }
    }
    if models.is_empty() {
        bail!("provider returned no conversation models");
    }
    Ok(models)
}

// Commit the projection, state and optional enable as one change per target.
fn sync_one(
    loc: &Locations,
    saved: &mut State,
    name: &str,
    primary: bool,
    enabling: Option<&Config>,
) -> Result<usize> {
    let models = if name == "dsh" {
        Vec::new()
    } else {
        fetch_models(loc, name)?
    };
    let mut next = saved.clone();
    let count = store::transaction(&target_paths(loc, name), || {
        let mut count = models.len();
        match name {
            "codex" => projection::apply_codex(&models, loc, &mut next.managed)?,
            "claude" => projection::apply_claude(&models, loc, &mut next.managed)?,
            "pi" => projection::apply_pi(&models, loc, &mut next.managed)?,
            "dsh" => count = dsh::sync(loc, enabling.is_some())?,
            _ => bail!("invalid host {name}"),
        }
        let time = now();
        next.last_sync_at = Some(time.clone());
        next.version = VERSION.into();
        next.last_sync_at_by_target.insert(name.into(), time);
        next.last_error_by_host.remove(name);
        if primary && name != "dsh" {
            next.model_ids = models.into_iter().map(|m| m.id).collect();
        }
        write_json(&loc.state, &next)?;
        if let Some(cfg) = enabling {
            write_json(&loc.config, cfg)?;
        }
        Ok(count)
    })?;
    *saved = next;
    Ok(count)
}

fn sync_targets(
    cfg: &mut Config,
    loc: &Locations,
    saved: &mut State,
    only: &str,
    enabling: bool,
) -> Result<usize> {
    let mut first = None;
    let mut errors = Vec::new();
    let requested = cfg.targets;
    for name in TARGET_NAMES {
        if !requested.enabled(name) || (!only.is_empty() && name != only) {
            continue;
        }
        let next = enabling.then(|| {
            let mut next = cfg.clone();
            // Global disable retained the selection, not active hosts.
            if !next.enabled {
                next.targets = Targets::default();
            }
            next.enabled = true;
            next.targets.set(name, true);
            next
        });
        match sync_one(loc, saved, name, first.is_none(), next.as_ref()) {
            Ok(count) => {
                first.get_or_insert(count);
                if let Some(next) = next {
                    *cfg = next;
                }
            }
            Err(error) => {
                saved
                    .last_error_by_host
                    .insert(name.into(), format!("{error:#}"));
                errors.push(format!("{name}: {error:#}"));
                if let Err(write) = write_json(&loc.state, saved) {
                    errors.push(format!("{name}: {write:#}"));
                }
            }
        }
    }
    if !errors.is_empty() {
        bail!("{}", errors.join("\n"));
    }
    if enabling && first.is_none() {
        bail!("no targets selected; use enable --host HOST");
    }
    Ok(first.unwrap_or(0))
}
fn disable_one(cfg: &mut Config, saved: &mut State, loc: &Locations, host: &str) -> Result<()> {
    let old_cfg = cfg.clone();
    let old_state = saved.clone();
    let paths = target_paths(loc, host);
    let result = store::transaction(&paths, || {
        match host {
            "codex" => projection::restore_codex(loc, &mut saved.managed)?,
            "claude" => projection::restore_claude(loc, &mut saved.managed)?,
            "pi" => projection::restore_pi(loc, &mut saved.managed)?,
            "dsh" => dsh::set_enabled(loc, false)?,
            _ => bail!("invalid host"),
        };
        cfg.targets.set(host, false);
        cfg.enabled = cfg.enabled && cfg.targets.any();
        cfg.initialized_targets.insert(host.into(), true);
        saved.last_error_by_host.remove(host);
        write_json(&loc.state, saved)?;
        write_json(&loc.config, cfg)
    });
    if result.is_err() {
        *cfg = old_cfg;
        *saved = old_state;
    }
    result
}
fn disable_all(cfg: &mut Config, saved: &mut State, loc: &Locations) -> Result<()> {
    let old_cfg = cfg.clone();
    let old_state = saved.clone();
    let mut paths = target_paths(loc, "codex");
    paths.extend([loc.claude_settings.clone(), loc.pi_models.clone()]);
    if cfg.targets.dsh {
        paths.push(loc.dsh_control.clone());
    }
    let result = store::transaction(&paths, || {
        projection::restore_codex(loc, &mut saved.managed)?;
        projection::restore_claude(loc, &mut saved.managed)?;
        projection::restore_pi(loc, &mut saved.managed)?;
        if cfg.targets.dsh {
            dsh::set_enabled(loc, false)?;
        }
        cfg.enabled = false;
        cfg.initialized_targets = TARGET_NAMES.iter().map(|h| ((*h).into(), true)).collect();
        saved.last_error_by_host.clear();
        write_json(&loc.state, saved)?;
        write_json(&loc.config, cfg)
    });
    if result.is_err() {
        *cfg = old_cfg;
        *saved = old_state;
    }
    result
}
fn run(args: Vec<String>) -> Result<()> {
    let (command, options) = parse(args)?;
    if command == "help" || options.get("help").is_some_and(|v| v == "true") {
        help();
        return Ok(());
    }
    if let Some(name) = options.keys().find(|k| {
        !matches!(
            k.as_str(),
            "host" | "force" | "defer" | "parent-pid" | "startup" | "help" | "report"
        )
    }) {
        bail!("unknown option --{name}")
    }
    let host = options.get("host").map(String::as_str).unwrap_or("");
    if !valid_host(host) {
        bail!("invalid host, use codex, claude, pi or dsh");
    }
    if command == "hook" && host == "dsh" {
        return Ok(());
    }
    if command == "hook"
        && host == "pi"
        && options.get("startup").is_none_or(|v| v != "true")
        && let Ok(value) = env::var("MODEL_LIST_PLUGIN_PI_INTERVAL")
        && !value.trim().is_empty()
        && !value
            .trim()
            .parse::<f64>()
            .is_ok_and(|seconds| seconds.is_finite() && seconds >= 0.0)
    {
        return Ok(());
    }
    let loc = Locations::discover()?;
    if command == "update" {
        let target = options
            .get("host")
            .cloned()
            .or_else(|| env::var("MODEL_LIST_PLUGIN_HOST").ok())
            .unwrap_or_else(|| "claude".into());
        if let Some(pid) = options.get("parent-pid") {
            let pid = pid
                .parse()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| anyhow!("invalid update parent process"))?;

            host::wait_for_process(pid)?;
        }
        let update = host::update(&target);
        let _lock = Lock::acquire(&loc.lock, Duration::from_secs(30))?;
        let mut saved = load_state(&loc.state)?;
        saved
            .last_update_check_at_by_host
            .insert(target.clone(), now());
        if let Err(e) = &update {
            saved
                .last_update_error_by_host
                .insert(target.clone(), e.to_string());
        } else {
            saved.last_update_error_by_host.remove(&target);
        }
        write_json(&loc.state, &saved)?;
        return update;
    }
    let wait = if command == "hook" {
        Duration::ZERO
    } else {
        Duration::from_secs(3)
    };
    let _lock = match Lock::acquire(&loc.lock, wait) {
        Ok(x) => x,
        Err(_) if command == "hook" => return Ok(()),
        Err(e) => return Err(e),
    };
    migrate(&loc)?;
    let mut cfg = load_config(&loc.config)?;
    let mut saved = load_state(&loc.state)?;
    match command.as_str() {
        "install" => {
            if host == "dsh" {
                store::transaction(&[loc.config.clone(), loc.dsh_control.clone()], || {
                    let gate = dsh::enabled(&loc)?;
                    cfg.initialized_targets.insert("dsh".into(), true);
                    if !cfg.enabled && gate {
                        cfg.targets = Targets::default();
                    }
                    cfg.targets.dsh = gate;
                    cfg.enabled |= gate;
                    write_json(&loc.config, &cfg)?;
                    dsh::package(&loc, true)
                })?;
            }
            if !loc.config.try_exists()? {
                write_json(&loc.config, &cfg)?;
            }
            print(&status(&cfg, &loc, &saved, host));
        }
        "status" => print(&status(&cfg, &loc, &saved, host)),
        "enable" => {
            if !host.is_empty() {
                cfg.initialized_targets.insert(host.into(), true);
                if !cfg.enabled {
                    cfg.targets = Targets::default();
                }
                cfg.targets.set(host, true);
            }
            if options.get("defer").is_some_and(|v| v == "true") {
                if !cfg.targets.any() {
                    bail!("no targets selected; use enable --host HOST")
                }
                cfg.enabled = true;
                if cfg.targets.dsh && (host.is_empty() || host == "dsh") {
                    store::transaction(&target_paths(&loc, "dsh"), || {
                        dsh::set_enabled(&loc, true)?;
                        write_json(&loc.config, &cfg)
                    })?;
                } else {
                    write_json(&loc.config, &cfg)?;
                }
                print(&status(&cfg, &loc, &saved, host));
            } else {
                let count = sync_targets(&mut cfg, &loc, &mut saved, host, true)?;
                print(
                    &json!({"enabled":true,"modelCount":count,"status":status(&cfg,&loc,&saved,host)}),
                );
            }
        }
        "disable" => {
            if host.is_empty() {
                disable_all(&mut cfg, &mut saved, &loc)?;
                print(&json!({"enabled":false}));
            } else {
                disable_one(&mut cfg, &mut saved, &loc, host)?;
                print(&status(&cfg, &loc, &saved, host));
            }
        }
        "sync" => {
            if !cfg.enabled && options.get("force").is_none_or(|v| v != "true") {
                bail!("plugin is disabled; use enable or sync --force")
            }
            let mut requested = cfg.clone();
            if !host.is_empty() && !cfg.targets.enabled(host) {
                requested.targets.set(host, true);
            }
            let count = sync_targets(&mut requested, &loc, &mut saved, host, false)?;
            print(
                &json!({"synced":true,"modelCount":count,"status":status(&cfg,&loc,&saved,host)}),
            );
        }
        "uninstall" => {
            if !host.is_empty() {
                if host != "dsh" {
                    bail!(
                        "only DSH supports targeted uninstall; use disable --host for other targets"
                    )
                }
                store::transaction(&target_paths(&loc, "dsh"), || {
                    cfg.targets.dsh = false;
                    cfg.enabled = cfg.enabled && cfg.targets.any();
                    cfg.initialized_targets.remove("dsh");
                    saved.last_sync_at_by_target.remove("dsh");
                    saved.last_error_by_host.remove("dsh");
                    write_json(&loc.config, &cfg)?;
                    write_json(&loc.state, &saved)?;
                    dsh::set_enabled(&loc, false)?;
                    dsh::package(&loc, false)?;
                    store::remove_file(&loc.dsh_control)?;
                    Ok(())
                })?;
                print(&json!({"uninstalled":true,"host":"dsh"}));
            } else {
                disable_all(&mut cfg, &mut saved, &loc)?;
                store::remove_file(&loc.config)?;
                store::remove_file(&loc.state)?;
                print(
                    &json!({"uninstalled":true,"message":"Local configuration removed. Use the host plugin manager to remove the plugin."}),
                );
            }
        }
        "hook" => {
            if host.is_empty() {
                bail!("hook requires --host")
            };
            if !cfg.initialized_targets.get(host).copied().unwrap_or(false) {
                if !cfg.enabled {
                    cfg.targets = Targets::default();
                }
                cfg.initialized_targets.insert(host.into(), true);
                cfg.enabled = true;
                cfg.targets.set(host, true);
                write_json(&loc.config, &cfg)?;
            }
            let mut changed = false;
            if cfg.enabled
                && cfg.targets.enabled(host)
                && (options.get("force").is_some_and(|v| v == "true")
                    || due(
                        saved.last_sync_at_by_target.get(host),
                        cfg.sync_interval_seconds,
                    ))
            {
                changed = sync_targets(&mut cfg, &loc, &mut saved, host, false).is_ok();
            }
            if host == "pi" && options.get("report").is_some_and(|v| v == "true") {
                print(&json!({"changed":changed,"lastErrorByHost":saved.last_error_by_host}));
            }
            let startup = options.get("startup").is_some_and(|v| v == "true");
            if ["codex", "claude"].contains(&host)
                && (startup || due(saved.last_update_check_at_by_host.get(host), 86400))
            {
                saved
                    .last_update_check_at_by_host
                    .insert(host.into(), now());
                if write_json(&loc.state, &saved).is_ok()
                    && ["codex", "claude"].contains(&host)
                    && let Err(err) = host::launch_update(host)
                {
                    saved
                        .last_update_error_by_host
                        .insert(host.into(), err.to_string());
                    write_json(&loc.state, &saved)?;
                }
            }
        }
        _ => bail!("unknown command {command:?}"),
    }
    Ok(())
}
fn main() {
    if let Err(error) = run(env::args().skip(1).collect()) {
        eprintln!("model-list-plugin: {error:#}");
        std::process::exit(1);
    }
}
