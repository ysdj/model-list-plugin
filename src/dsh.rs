use crate::{
    host,
    store::{Locations, read_json, write_json},
};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::{
    env,
    path::PathBuf,
    time::{Duration, Instant},
};

const BUNDLE: &str = "dsh-model-list-sync";
const SOURCE: &str = "https://github.com/ysdj/model-list-plugin";
fn installation(loc: &Locations) -> Result<(bool, bool)> {
    let manifest = read_json(&loc.dsh_manifest)
        .map_err(|_| anyhow::anyhow!("cannot read DSH profile manifest"))?;
    Ok((
        manifest["dependencies"].get(BUNDLE).is_some(),
        manifest["dsh"]["profile"]["bundles"]
            .as_array()
            .is_some_and(|v| v.iter().any(|v| v == BUNDLE)),
    ))
}
pub fn enabled(loc: &Locations) -> Result<bool> {
    let control =
        read_json(&loc.dsh_control).map_err(|_| anyhow::anyhow!("invalid DSH control file"))?;
    if control.is_null() && !loc.dsh_control.try_exists()? {
        return Ok(true);
    }
    control["enabled"]
        .as_bool()
        .ok_or_else(|| anyhow::anyhow!("invalid DSH control file"))
}
fn ready(loc: &Locations) -> Result<()> {
    let (installed, selected) = installation(loc)?;
    if !installed {
        bail!("DSH bundle missing; run install --host dsh");
    }
    if !selected {
        bail!("enable dsh-model-list-sync in DSH Plugins first");
    }
    Ok(())
}
pub fn set_enabled(loc: &Locations, on: bool) -> Result<()> {
    if on {
        ready(loc)?;
    }
    write_json(&loc.dsh_control, &json!({"enabled":on}))
}
fn report_result(report: &Value) -> Result<usize> {
    let count = |key: &str| report[key].as_array().map_or(0, Vec::len);
    if report["error"].as_str().is_some_and(|s| !s.is_empty()) {
        bail!("DSH settings read or write failed");
    }
    if count("suspect") > 0 {
        bail!("DSH rejected a suspicious drop in model count");
    }
    if count("failures") > 0 {
        bail!(
            "DSH listing failed for {} route(s); successful routes may have changed",
            count("failures")
        );
    }
    if report["skipped"].as_str().is_some_and(|s| !s.is_empty()) || count("routes") == 0 {
        bail!("no eligible DSH provider routes");
    }
    Ok(report["routes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["total"].as_u64())
        .map(|v| v as usize)
        .sum())
}
fn own_report(loc: &Locations, report: &Value) -> bool {
    report["profile"] == loc.dsh_profile && report["writer"] == BUNDLE
}
pub fn status(loc: &Locations) -> Value {
    let mut out = json!({"profile":loc.dsh_profile,"bundle":BUNDLE,"installed":false,"selected":false,"writer":"none","writerBasis":"not-selected","runtime":"unknown","cliWritesModels":false});
    let (installed, selected) = match installation(loc) {
        Ok(v) => v,
        Err(e) => {
            out["error"] = json!(e.to_string());
            return out;
        }
    };
    out["installed"] = json!(installed);
    out["selected"] = json!(selected);
    if !installed || !selected {
        return out;
    }
    let on = match enabled(loc) {
        Ok(v) => v,
        Err(e) => {
            out["error"] = json!(e.to_string());
            return out;
        }
    };
    out["paused"] = json!(!on);
    out["writerBasis"] = json!(if on { "configured" } else { "paused-by-cli" });
    if on {
        out["writer"] = json!(BUNDLE);
    }
    match read_json(&loc.dsh_status) {
        Ok(report) if own_report(loc, &report) => {
            out["lastPass"] = report["at"].clone();
            out["changed"] = report["changed"].clone();
            match report_result(&report) {
                Ok(n) => out["modelCount"] = json!(n),
                Err(e) => out["lastPassError"] = json!(e.to_string()),
            }
        }
        Err(_) => out["error"] = json!("cannot read DSH sync status"),
        _ => {}
    }
    out
}
pub fn sync(loc: &Locations, enabling: bool) -> Result<usize> {
    ready(loc)?;
    if !enabling && !enabled(loc)? {
        bail!("DSH sync is paused; run enable --host dsh");
    }
    let request = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    write_json(
        &loc.dsh_control,
        &json!({"enabled":true,"requestedAt":request}),
    )?;
    let until = Instant::now() + Duration::from_secs(25);
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
        if let Ok(report) = read_json(&loc.dsh_status)
            && own_report(loc, &report)
            && report["requestAt"] == request
        {
            return report_result(&report);
        }
    }
    bail!("DSH did not acknowledge the request; check the running profile and plugin switch")
}
fn spec() -> Result<String> {
    let dir =
        if let Some(path) = env::var_os("MODEL_LIST_PLUGIN_DSH_BUNDLE").filter(|p| !p.is_empty()) {
            PathBuf::from(path)
        } else {
            let dir = env::current_exe()?.parent().unwrap().join("../dsh");
            if !dir.join("package.json").try_exists()? {
                return Ok(SOURCE.into());
            }
            dir.canonicalize()?
        };
    let text = dir.to_str().unwrap_or_default();
    if !dir.is_absolute()
        || text
            .chars()
            .any(|c| c.is_control() || "&|<>^%!?\"".contains(c))
        || !read_json(&dir.join("package.json")).is_ok_and(|pkg| pkg["name"] == BUNDLE)
    {
        bail!("expected an absolute dsh-model-list-sync package directory");
    }
    Ok(text.into())
}
pub fn package(loc: &Locations, install: bool) -> Result<()> {
    let (installed, selected) = installation(loc)?;
    if installed == install {
        if install && !selected {
            ready(loc)?;
        }
        return Ok(());
    }
    let action = if install { "add" } else { "remove" };
    let spec = if install { spec()? } else { BUNDLE.into() };
    let result = host::output(
        "dsh",
        &["plugin", "--profile", &loc.dsh_profile, action, &spec],
        Duration::from_secs(90),
    );
    if !result.is_ok_and(|o| o.status.success()) {
        bail!("dsh plugin {action} failed; check the DSH CLI and profile");
    }
    if installation(loc).ok() != Some((install, install)) {
        bail!("DSH did not confirm bundle selection; check DSH Plugins");
    }
    Ok(())
}
