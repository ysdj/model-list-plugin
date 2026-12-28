use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PLUGIN_NAME: &str = "model-list-plugin";
pub const TARGET_NAMES: [&str; 4] = ["codex", "claude", "pi", "dsh"];

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Targets {
    #[serde(default)]
    pub codex: bool,
    #[serde(default)]
    pub claude: bool,
    #[serde(default)]
    pub pi: bool,
    #[serde(default)]
    pub dsh: bool,
}
impl Targets {
    pub fn enabled(&self, host: &str) -> bool {
        match host {
            "codex" => self.codex,
            "claude" => self.claude,
            "pi" => self.pi,
            "dsh" => self.dsh,
            _ => false,
        }
    }
    pub fn set(&mut self, host: &str, value: bool) {
        match host {
            "codex" => self.codex = value,
            "claude" => self.claude = value,
            "pi" => self.pi = value,
            "dsh" => self.dsh = value,
            _ => {}
        }
    }
    pub fn any(&self) -> bool {
        self.codex || self.claude || self.pi || self.dsh
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub targets: Targets,
    #[serde(default)]
    pub initialized_targets: BTreeMap<String, bool>,
    #[serde(default = "default_interval")]
    pub sync_interval_seconds: i64,
}
fn default_interval() -> i64 {
    60
}
impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            targets: Targets {
                codex: true,
                claude: true,
                pi: false,
                dsh: false,
            },
            initialized_targets: BTreeMap::new(),
            sync_interval_seconds: 60,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_snapshot: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_aliases: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_last_picker: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_last_settings: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_had_settings: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pi_snapshot: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pi_last_models: Option<Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pi_projections: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pi_last_model_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pi_last_base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pi_last_api: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pi_had_file: Option<bool>,
}
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub managed: ManagedState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_at: Option<String>,
    #[serde(default)]
    pub last_sync_at_by_target: BTreeMap<String, String>,
    #[serde(default)]
    pub last_update_check_at_by_host: BTreeMap<String, String>,
    #[serde(default)]
    pub last_update_error_by_host: BTreeMap<String, String>,
    #[serde(default)]
    pub last_error_by_host: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_ids: Vec<String>,
}
impl State {
    pub fn new() -> Self {
        Self {
            version: VERSION.into(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug)]
pub struct Locations {
    pub data: PathBuf,
    pub config: PathBuf,
    pub state: PathBuf,
    pub lock: PathBuf,
    pub codex_config: PathBuf,
    pub codex_catalog: PathBuf,
    pub claude_settings: PathBuf,
    pub pi_models: PathBuf,
    pub dsh_profile: String,
    pub dsh_manifest: PathBuf,
    pub dsh_patch: PathBuf,
    pub dsh_status: PathBuf,
    pub dsh_control: PathBuf,
}
fn env_path(name: &str, fallback: PathBuf) -> PathBuf {
    env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or(fallback)
}
impl Locations {
    pub fn discover() -> Result<Self> {
        let home = env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)
            .context("home directory is unavailable")?;
        #[cfg(target_os = "macos")]
        let data_default = home.join("Library/Application Support").join(PLUGIN_NAME);
        #[cfg(target_os = "windows")]
        let data_default = env_path("APPDATA", home.clone()).join(PLUGIN_NAME);
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let data_default = env_path("XDG_CONFIG_HOME", home.join(".config")).join(PLUGIN_NAME);
        let data = env_path("MODEL_LIST_PLUGIN_DATA", data_default);
        let codex_home = env_path("CODEX_HOME", home.join(".codex"));
        let claude_home = env_path("CLAUDE_CONFIG_DIR", home.join(".claude"));
        let pi_home = env_path("PI_CODING_AGENT_DIR", home.join(".pi/agent"));
        let dsh_home = env_path("DSH_HOME", home.join(".dsh"));
        let profile = env::var("DSH_PROFILE")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "web".into());
        if [".", "..", "node_modules"].contains(&profile.as_str())
            || profile.chars().any(|c| {
                c.is_control()
                    || matches!(
                        c,
                        '/' | '\\' | '&' | '|' | '<' | '>' | '^' | '%' | '!' | '?' | '"'
                    )
            })
        {
            bail!("invalid DSH profile name");
        }
        let profile_dir = dsh_home.join("profiles").join(&profile);
        let sync_dir = if profile == "web" {
            &dsh_home
        } else {
            &profile_dir
        };
        Ok(Self {
            data: data.clone(),
            config: env_path("MODEL_LIST_PLUGIN_CONFIG", data.join("config.json")),
            state: data.join("state.json"),
            lock: data.join("sync.lock"),
            codex_config: codex_home.join("config.toml"),
            codex_catalog: codex_home.join(format!("{PLUGIN_NAME}-catalog.json")),
            claude_settings: env_path(
                "MODEL_LIST_PLUGIN_CLAUDE_SETTINGS",
                claude_home.join("settings.json"),
            ),
            pi_models: env_path("MODEL_LIST_PLUGIN_PI_MODELS", pi_home.join("models.json")),
            dsh_profile: profile,
            dsh_manifest: profile_dir.join("package.json"),
            dsh_patch: profile_dir.join("cordis.patch.yml"),
            dsh_status: sync_dir.join("model-list-sync.json"),
            dsh_control: sync_dir.join("model-list-sync.control.json"),
        })
    }
}

pub fn read_json(path: &Path) -> Result<Value> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .with_context(|| format!("invalid JSON in {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Value::Null),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}
pub fn load_config(path: &Path) -> Result<Config> {
    if !path.try_exists()? {
        return Ok(Config::default());
    }
    let raw = read_json(path)?;
    let mut c: Config = serde_json::from_value(raw.clone())
        .with_context(|| format!("invalid configuration in {}", path.display()))?;
    let defaults = Config::default();
    for name in TARGET_NAMES {
        if raw["targets"].get(name).is_none() {
            c.targets.set(name, defaults.targets.enabled(name));
        }
    }
    if raw.get("initializedTargets").is_none() {
        c.initialized_targets = BTreeMap::from([
            ("codex".into(), true),
            ("claude".into(), true),
            ("pi".into(), false),
            ("dsh".into(), false),
        ]);
    }
    if c.sync_interval_seconds < 0 {
        bail!("syncIntervalSeconds must be non-negative");
    }
    Ok(c)
}

pub fn load_state(path: &Path) -> Result<State> {
    if !path.try_exists()? {
        return Ok(State::new());
    }
    let mut state: State = serde_json::from_slice(&fs::read(path)?)
        .with_context(|| format!("invalid JSON in {}", path.display()))?;
    if state.version.is_empty() {
        state.version = VERSION.into();
    }
    Ok(state)
}
pub fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("file has no parent")?;
    fs::create_dir_all(parent)?;
    use std::io::Write;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.persist(path)?;
    Ok(())
}
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(10);
    write_file(path, &bytes)
}
pub fn remove_file(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}
pub struct Lock {
    path: PathBuf,
}
impl Lock {
    pub fn acquire(path: &Path, wait: Duration) -> Result<Self> {
        fs::create_dir_all(path.parent().context("lock has no parent")?)?;
        let start = Instant::now();
        loop {
            match fs::create_dir(path) {
                Ok(()) => {
                    return Ok(Self {
                        path: path.to_owned(),
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if fs::metadata(path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > Duration::from_secs(120))
                    {
                        if path.is_dir() {
                            fs::remove_dir(path)?;
                        } else {
                            remove_file(path)?;
                        }
                        continue;
                    }
                    if start.elapsed() >= wait {
                        bail!("another model-list-plugin operation is running");
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
}
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.path);
    }
}

pub fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(data) => Ok(Some(data)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

pub fn transaction<T>(paths: &[PathBuf], action: impl FnOnce() -> Result<T>) -> Result<T> {
    let snapshots: Vec<_> = paths
        .iter()
        .map(|p| read_optional(p).map(|v| (p.clone(), v)))
        .collect::<Result<_>>()?;
    match action() {
        Ok(value) => Ok(value),
        Err(action_error) => {
            let mut failures = Vec::new();
            for (path, contents) in snapshots {
                if read_optional(&path).is_ok_and(|current| current == contents) {
                    continue;
                }
                let result = if let Some(contents) = contents {
                    write_file(&path, &contents)
                } else {
                    remove_file(&path)
                };
                if let Err(error) = result {
                    failures.push(format!("{}: {error}", path.display()));
                }
            }
            if failures.is_empty() {
                Err(action_error)
            } else {
                Err(action_error.context(format!("rollback failed for {}", failures.join(", "))))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_match_current_contract() {
        let c = Config::default();
        assert!(c.targets.codex && c.targets.claude);
        assert!(!c.targets.pi && !c.targets.dsh);
        assert_eq!(VERSION, env!("CARGO_PKG_VERSION"));
    }
}
