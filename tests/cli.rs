use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Output},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

struct Client(TempDir);
impl Client {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn path(&self, relative: &str) -> PathBuf {
        self.0.path().join(relative)
    }
    fn put(&self, file: &str, body: impl AsRef<[u8]>) {
        let p = self.path(file);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap()
    }
    fn write(&self, file: &str, body: Value) {
        self.put(file, body.to_string())
    }
    fn read(&self, file: &str) -> Value {
        read(&self.path(file))
    }
    fn command(&self, args: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_model-list-plugin"));
        cmd.current_dir(self.0.path()).args(args.split_whitespace());
        for (key, _) in std::env::vars_os() {
            let s = key.to_string_lossy();
            if [
                "MODEL_LIST_PLUGIN_",
                "PI_",
                "OPENAI_",
                "ANTHROPIC_",
                "CLAUDE_",
                "CODEX_",
                "DSH_",
                "PLUGIN_DATA",
            ]
            .iter()
            .any(|p| s.starts_with(p))
            {
                cmd.env_remove(key);
            }
        }
        for (key, dir) in [
            ("HOME", ""),
            ("USERPROFILE", ""),
            ("APPDATA", "roaming"),
            ("LOCALAPPDATA", "local"),
            ("MODEL_LIST_PLUGIN_DATA", "plugin"),
            ("CODEX_HOME", "codex"),
            ("CLAUDE_CONFIG_DIR", "claude"),
            ("PI_CODING_AGENT_DIR", "pi"),
            ("DSH_HOME", "dsh"),
            ("MODEL_LIST_PLUGIN_CODEX_EXECUTABLE", "absent-codex"),
            ("MODEL_LIST_PLUGIN_CLAUDE_EXECUTABLE", "absent-claude"),
            ("MODEL_LIST_PLUGIN_DSH_EXECUTABLE", "absent-dsh"),
        ] {
            cmd.env(key, self.path(dir));
        }
        cmd.env("NO_PROXY", "127.0.0.1,localhost");
        cmd
    }
    fn run(&self, args: &str) -> Value {
        success(self.command(args).output().unwrap())
    }
    fn fail(&self, args: &str) -> String {
        let out = self.command(args).output().unwrap();
        assert!(!out.status.success(), "{args} unexpectedly succeeded");
        String::from_utf8(out.stderr).unwrap()
    }
    fn codex(&self, base: &str) {
        self.put("codex/config.toml",format!("model_provider = 'custom'\nmodel_catalog_json = 'prior.json' # mine\n[model_providers.custom]\nbase_url = '{base}'\nexperimental_bearer_token = 'local-example'\n"));
    }
    fn claude(&self, base: &str) {
        self.write("claude/settings.json",json!({"env":{"ANTHROPIC_BASE_URL":base,"ANTHROPIC_API_KEY":"fixture-key"},"modelPicker":{"prior":true},"modelSettings":{"local":{"keep":true}},"theme":"dark"}));
    }
    fn claude_desktop_gateway(&self, base: &str, key: &str) {
        let config = json!({"inferenceGatewayBaseUrl":base,"inferenceGatewayApiKey":key,"inferenceGatewayAuthScheme":"x-api-key"});
        for root in [
            "local/Claude-3p/configLibrary",
            "Library/Application Support/Claude-3p/configLibrary",
            ".config/Claude-3p/configLibrary",
        ] {
            self.write(
                &format!("{root}/_meta.json"),
                json!({"appliedId":"applied"}),
            );
            self.write(&format!("{root}/applied.json"), config.clone());
        }
    }
    fn dsh(&self) {
        self.write("dsh/profiles/web/package.json",json!({"dependencies":{"dsh-model-list-sync":"*"},"dsh":{"profile":{"bundles":["dsh-model-list-sync"]}}}));
    }
}
fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
fn success(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    if out.stdout.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&out.stdout).unwrap()
    }
}
fn server(replies: Vec<(u16, Value)>) -> (String, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = thread::spawn(move || {
        let mut requests = Vec::new();
        for (status, reply) in replies {
            let until = Instant::now() + Duration::from_secs(15);
            let mut stream = loop {
                match listener.accept() {
                    Ok((s, _)) => break s,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < until =>
                    {
                        thread::sleep(Duration::from_millis(10))
                    }
                    Err(e) => panic!("expected listing request: {e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut data = vec![];
            while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                let mut chunk = [0; 2048];
                let n = stream.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                data.extend_from_slice(&chunk[..n]);
            }
            requests.push(String::from_utf8(data).unwrap().to_lowercase());
            let body = reply.to_string();
            write!(stream,"HTTP/1.1 {status} Response\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
        requests
    });
    (base, task)
}
fn listing() -> Value {
    json!({"data":[{"id":"remote","display_name":"Remote","context_window":500000,"max_output_tokens":8192,"supported_efforts":["high","low"],"input_modalities":["text","image"],"claude_alias":"claude-mythos-abcdef","behaves_as":"claude-opus-4-8"},{"id":"media","type":"image"}]})
}

#[test]
fn install_enable_defer_and_uninstall() {
    let c = Client::new();
    let result = c.run("install");
    assert_eq!(result["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        result["targets"],
        json!({"codex":true,"claude":true,"pi":false,"dsh":false})
    );
    assert_eq!(result["enabled"], false);
    assert!(c.fail("sync").contains("disabled"));
    assert!(c.fail("sync --host bad").contains("host"));
    assert!(c.fail("status --unknown").contains("unknown option"));
    c.run("enable --host=pi --defer");
    assert_eq!(
        c.read("plugin/config.json")["targets"],
        json!({"codex":false,"claude":false,"pi":true,"dsh":false})
    );
    c.run("disable");
    c.run("hook --host pi");
    assert_eq!(c.run("status --host pi")["enabled"], false);
    c.run("uninstall");
    assert!(!c.path("plugin/config.json").exists());
    assert!(!c.path("plugin/state.json").exists());
}
#[test]
fn migrates_existing_disabled_config_without_reenabling() {
    let c = Client::new();
    c.write(
        "legacy/config.json",
        json!({"enabled":false,"syncIntervalSeconds":0}),
    );
    c.write("legacy/state.json",json!({"modelIds":["preserved"],"lastUpdateCheckAtByHost":{"claude":"2099-01-01T00:00:00Z"}}));
    success(
        c.command("hook --host claude")
            .env("PLUGIN_DATA", c.path("legacy"))
            .output()
            .unwrap(),
    );
    let r = c.run("status --host claude");
    assert_eq!(r["enabled"], false);
    assert_eq!(r["targets"]["dsh"], false);
    assert_eq!(r["modelIds"], json!(["preserved"]));
    assert_eq!(r["syncIntervalSeconds"], 0);
}
#[test]
fn first_hook_then_throttle_then_explicit_disable() {
    let c = Client::new();
    let (url, requests) = server(vec![(200, listing())]);
    c.claude(&url);
    c.write(
        "plugin/state.json",
        json!({"version":"0.3.6","lastUpdateCheckAtByHost":{"claude":"2099-01-01T00:00:00Z"}}),
    );
    c.run("hook --host claude");
    assert_eq!(c.read("plugin/config.json")["targets"]["claude"], true);
    assert_eq!(c.read("plugin/state.json")["modelIds"], json!(["remote"]));
    let state = c.read("plugin/state.json");
    c.run("hook --host claude");
    assert_eq!(state, c.read("plugin/state.json"));
    c.run("disable --host claude");
    c.run("hook --host claude --force");
    assert_eq!(c.read("plugin/config.json")["enabled"], false);
    assert_eq!(c.read("claude/settings.json")["modelPicker"]["prior"], true);
    assert_eq!(requests.join().unwrap().len(), 1);
}
#[test]
fn batch_enable_commits_only_success_and_retry_clears_only_own_error() {
    let c = Client::new();
    let (url, requests) = server(vec![
        (200, listing()),
        (503, json!({"error":"private upstream message"})),
        (200, listing()),
    ]);
    c.codex(&url);
    c.claude(&url);
    let err = c.fail("enable");
    assert!(err.contains("claude") && err.contains("503"));
    assert!(!err.contains("private upstream"));
    let cfg = c.read("plugin/config.json");
    assert_eq!(cfg["enabled"], true);
    assert_eq!(cfg["targets"]["claude"], false);
    assert_eq!(cfg["targets"]["codex"], true);
    let catalog = c.read("codex/model-list-plugin-catalog.json");
    assert_eq!(catalog["models"][0]["context_window"], 500000);
    assert_eq!(catalog["models"][0]["slug"], "remote");
    assert_eq!(catalog["models"].as_array().unwrap().len(), 1);
    assert_eq!(c.read("claude/settings.json")["modelPicker"]["prior"], true);
    let result = c.run("enable --host claude");
    assert_eq!(result["modelCount"], 1);
    assert!(result["status"]["lastErrorByHost"]["claude"].is_null());
    assert_eq!(
        c.read("claude/settings.json")["modelSettings"]["claude-mythos-abcdef"]["autoCompactWindow"],
        500000
    );
    c.run("disable");
    let config = fs::read_to_string(c.path("codex/config.toml")).unwrap();
    assert!(config.contains("model_catalog_json = 'prior.json' # mine"));
    assert!(!c.path("codex/model-list-plugin-catalog.json").exists());
    assert_eq!(requests.join().unwrap().len(), 3);
}
#[test]
fn failed_enable_keeps_original_config_and_records_error() {
    let c = Client::new();
    c.run("install");
    let before = c.read("plugin/config.json");
    let (url, _) = server(vec![(200, json!({"data":[]}))]);
    c.claude(&url);
    let prior = c.read("claude/settings.json");
    assert!(c.fail("enable --host claude").contains("no conversation"));
    assert_eq!(before, c.read("plugin/config.json"));
    assert_eq!(prior, c.read("claude/settings.json"));
    assert!(c.read("plugin/state.json")["lastErrorByHost"]["claude"].is_string());
}
#[test]
fn failed_first_client_does_not_prevent_next_sync() {
    let c = Client::new();
    let (url, _) = server(vec![(200, listing())]);
    c.claude(&url);
    c.put("codex/config.toml", "not = [invalid TOML");
    assert!(c.fail("enable").contains("codex"));
    let status = c.run("status");
    assert_eq!(status["targets"]["codex"], false);
    assert_eq!(status["targets"]["claude"], true);
    assert_eq!(status["modelIds"], json!(["remote"]));
    assert!(status["lastErrorByHost"]["codex"].is_string());
}
#[test]
fn foreign_metadata_url_never_receives_gateway_credentials() {
    let c = Client::new();
    let (url, _) = server(vec![(200, listing())]);
    let (meta, requests) = server(vec![(401, json!({}))]);
    c.put("codex/config.toml",format!("model_provider='gw'\n[model_providers.gw]\nbase_url='{url}'\nmodel_catalog_url='{meta}/catalog?token=example-value'\nrequires_openai_auth=true\n"));
    c.write("codex/auth.json", json!({"OPENAI_API_KEY":"alternate"}));
    let out = c
        .command("enable --host codex")
        .env("OPENAI_API_KEY", "first")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("example-value"));
    let foreign = requests.join().unwrap();
    assert_eq!(foreign.len(), 1);
    assert!(foreign[0].contains("/catalog?token=example-value"));
    assert!(!foreign[0].contains("authorization:") && !foreign[0].contains("x-api-key:"));
    assert!(
        !c.run("status --host codex")
            .to_string()
            .contains("example-value")
    );
}
#[test]
fn claude_endpoint_scopes_session_key_and_preserves_user_edits() {
    let c = Client::new();
    let (url, requests) = server(vec![(401, json!({})), (200, listing())]);
    c.claude(&format!("{url}/v1/"));
    let output = c
        .command("enable --host claude")
        .env("ANTHROPIC_BASE_URL", url)
        .env("ANTHROPIC_AUTH_TOKEN", "session")
        .output()
        .unwrap();
    success(output);
    let r = requests.join().unwrap();
    assert!(r[0].contains("x-api-key: fixture-key"));
    assert!(r[1].contains("authorization: bearer session"));
    assert!(r[1].contains("anthropic-version: 2023-06-01"));
    let mut settings = c.read("claude/settings.json");
    settings["modelSettings"]["claude-mythos-abcdef"]["autoCompactWindow"] = json!(300000);
    settings["theme"] = json!("light");
    c.write("claude/settings.json", settings);
    c.run("disable --host claude");
    let next = c.read("claude/settings.json");
    assert_eq!(next["theme"], "light");
    assert_eq!(
        next["modelSettings"]["claude-mythos-abcdef"]["autoCompactWindow"],
        300000
    );
}

#[test]
fn claude_session_credentials_work_when_settings_have_no_gateway_fields() {
    let c = Client::new();
    let (url, requests) = server(vec![(200, listing())]);
    c.write("claude/settings.json", json!({"theme":"dark"}));
    let output = c
        .command("enable --host claude")
        .env("ANTHROPIC_BASE_URL", &url)
        .env("ANTHROPIC_API_KEY", "session-key")
        .output()
        .unwrap();
    success(output);
    let requests = requests.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("x-api-key: session-key"));
    assert_eq!(
        c.read("claude/settings.json")["modelPicker"]["options"][0]["model"],
        "claude-mythos-abcdef"
    );
}
#[test]
fn claude_hook_reads_the_desktop_key_when_the_session_inherits_its_gateway() {
    let c = Client::new();
    let (url, requests) = server(vec![(200, listing())]);
    c.claude_desktop_gateway(&url, "desktop-key");
    c.write("claude/settings.json", json!({"theme":"dark"}));
    c.write(
        "plugin/state.json",
        json!({"lastUpdateCheckAtByHost":{"claude":"2099-01-01T00:00:00Z"}}),
    );
    let output = c
        .command("hook --host claude --force")
        .env("ANTHROPIC_BASE_URL", &url)
        .output()
        .unwrap();
    success(output);
    let requests = requests.join().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("x-api-key: desktop-key"));
    assert_eq!(c.read("plugin/state.json")["modelIds"], json!(["remote"]));
    assert_eq!(
        c.read("claude/settings.json")["modelPicker"]["options"][0]["model"],
        "claude-mythos-abcdef"
    );
}
#[test]
fn claude_desktop_key_never_reaches_another_inherited_gateway() {
    let c = Client::new();
    c.claude_desktop_gateway("http://desktop.invalid", "desktop-key");
    c.write("claude/settings.json", json!({"theme":"dark"}));
    let out = c
        .command("enable --host claude")
        .env("ANTHROPIC_BASE_URL", "http://other.invalid")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("no gateway key reached this hook"),
        "{stderr}"
    );
    let settings = c.read("claude/settings.json");
    assert_eq!(settings["theme"], "dark");
    assert!(settings.get("modelPicker").is_none());
}
#[test]
fn pi_force_uses_login_without_copying_keys() {
    let c = Client::new();
    let (url, requests) = server(vec![(200, listing())]);
    c.write("pi/models.json",json!({"providers":{"builtin":{"modelOverrides":{"old":{}}},"gw":{"baseUrl":url,"models":[{"id":"remote","compat":{"supportsStore":false},"cost":{"input":3}}]}}}));
    c.write(
        "pi/auth.json",
        json!({"gw":{"type":"api_key","key":"login-key"}}),
    );
    let out = c.run("sync --host pi --force");
    assert_eq!(out["modelCount"], 1);
    assert!(!c.path("plugin/config.json").exists());
    let doc = c.read("pi/models.json");
    let gw = &doc["providers"]["gw"];
    assert!(!doc.to_string().contains("login-key"));
    assert!(requests.join().unwrap()[0].contains("authorization: bearer login-key"));
    let model = &gw["models"][0];
    assert_eq!(model["maxTokens"], 8192);
    assert_eq!(model["cost"]["input"], 3);
    assert_eq!(model["compat"]["supportsStore"], false);
    assert_eq!(model["thinkingLevelMap"]["medium"], Value::Null);
    assert_eq!(model["thinkingLevelMap"]["high"], "high");
    assert_eq!(model["input"], json!(["text", "image"]));
    assert!(doc["providers"]["builtin"]["modelOverrides"]["old"].is_object());
}
#[test]
fn dsh_adopts_installed_bundle_and_only_accepts_current_receipt() {
    let c = Client::new();
    c.dsh();
    c.run("install");
    c.run("install --host dsh");
    assert_eq!(c.read("plugin/config.json")["targets"]["dsh"], true);
    c.run("disable --host dsh");
    assert_eq!(c.read("dsh/model-list-sync.control.json")["enabled"], false);
    let control = c.path("dsh/model-list-sync.control.json");
    let status = c.path("dsh/model-list-sync.json");
    let task = thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            if let Ok(bytes) = fs::read(&control)
                && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
                && let Some(stamp) = v["requestedAt"].as_str()
            {
                let mut report = json!({"profile":"other","writer":"dsh-model-list-sync","requestAt":stamp,"at":stamp,"routes":[{"total":99}]});
                fs::write(&status, report.to_string()).unwrap();
                thread::sleep(Duration::from_millis(250));
                report["profile"] = json!("web");
                report["routes"] = json!([{"total":2},{"total":1}]);
                fs::write(status, report.to_string()).unwrap();
                break;
            }
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(20));
        }
    });
    let result = c.run("enable --host dsh");
    task.join().unwrap();
    assert_eq!(result["modelCount"], 3);
    let status = c.run("status --host dsh");
    assert_eq!(status["sources"]["dsh"]["writer"], "dsh-model-list-sync");
    assert_eq!(status["modelCount"], 3);
    assert!(status.get("modelIds").is_none());
    c.run("disable --host dsh");
    let before = c.read("plugin/config.json");
    assert!(c.fail("uninstall --host dsh").contains("remove failed"));
    assert_eq!(before, c.read("plugin/config.json"));
    assert_eq!(c.read("dsh/model-list-sync.control.json")["enabled"], false);
}
#[test]
fn dsh_never_runs_as_hook_or_accepts_unsafe_profile() {
    let c = Client::new();
    c.run("hook --host dsh");
    assert!(!c.path("plugin").exists());
    assert!(
        !c.command("status --host dsh")
            .env("DSH_PROFILE", "../other")
            .output()
            .unwrap()
            .status
            .success()
    );
}
#[test]
fn lock_contention_makes_hooks_noops() {
    let c = Client::new();
    fs::create_dir_all(c.path("plugin/sync.lock")).unwrap();
    c.run("hook --host pi");
    assert!(!c.path("plugin/config.json").exists());
    assert!(c.path("plugin/sync.lock").is_dir());
}

#[test]
fn pi_switching_providers_restores_only_owned_lists() {
    let c = Client::new();
    let (one, requests1) = server(vec![(200, listing())]);
    let mut second = listing();
    second["data"][0]["id"] = json!("second");
    let (two, requests2) = server(vec![(200, second)]);
    c.write("pi/models.json",json!({"providers":{"first":{"baseUrl":one,"apiKey":"keep-private-one","models":[{"id":"prior-one"}]},"second":{"baseUrl":two,"apiKey":"keep-private-two","models":[{"id":"prior-two"}]},"other":{"modelOverrides":{"custom":{}}}}}));
    for id in ["first", "second"] {
        success(
            c.command("enable --host pi")
                .env("PI_PROVIDER", id)
                .output()
                .unwrap(),
        );
    }
    assert_eq!(requests1.join().unwrap().len(), 1);
    assert_eq!(requests2.join().unwrap().len(), 1);
    let mut current = c.read("pi/models.json");
    assert_eq!(current["providers"]["first"]["models"][0]["id"], "remote");
    assert_eq!(current["providers"]["second"]["models"][0]["id"], "second");
    assert!(
        !c.read("plugin/state.json")
            .to_string()
            .contains("keep-private")
    );
    current["providers"]["first"]["apiKey"] = json!("edited");
    current["providers"]["other"]["models"] = current["providers"]["second"]["models"].clone();
    c.write("pi/models.json", current);
    c.run("disable --host pi");
    let providers = c.read("pi/models.json")["providers"].clone();
    assert_eq!(providers["first"]["models"][0]["id"], "prior-one");
    assert_eq!(providers["second"]["models"][0]["id"], "prior-two");
    assert_eq!(providers["first"]["apiKey"], "edited");
    assert_eq!(providers["other"]["models"][0]["id"], "second");
}
#[test]
fn pi_hook_reports_sync_and_throttle_only_when_requested() {
    let c = Client::new();
    let (url, server) = server(vec![(200, listing())]);
    c.write(
        "pi/models.json",
        json!({"providers":{"example":{"baseUrl":url,"apiKey":"fixture"}}}),
    );
    assert_eq!(c.run("hook --host pi --startup --report")["changed"], true);
    assert_eq!(c.run("hook --host pi --report")["changed"], false);
    assert_eq!(c.run("hook --host pi"), Value::Null);
    assert_eq!(server.join().unwrap().len(), 1);
}
#[test]
fn restores_old_pi_state_without_rolling_back_keys_or_other_providers() {
    let c = Client::new();
    let old_list = json!([{"id":"last"}]);
    c.write("plugin/state.json",json!({"version":"0.3.6","managed":{"piSnapshot":{"custom":{"baseUrl":"https://fixture.invalid","apiKey":"old-key","models":[{"id":"before"}]},"other":{"baseUrl":"https://other.invalid"}},"piLastModels":old_list,"piLastBaseUrl":"https://fixture.invalid","piLastApi":"openai-completions","piHadFile":true}}));
    c.write("pi/models.json",json!({"providers":{"custom":{"baseUrl":"https://fixture.invalid","api":"openai-completions","apiKey":"new-key","models":old_list},"other":{"baseUrl":"https://other.invalid","models":old_list}}}));
    c.run("disable --host pi");
    let current = c.read("pi/models.json");
    assert_eq!(current["providers"]["custom"]["models"][0]["id"], "before");
    assert_eq!(current["providers"]["custom"]["apiKey"], "new-key");
    assert_eq!(current["providers"]["other"]["models"], old_list);
}
#[test]
fn registered_claude_window_and_provider_behavior_survive_the_picker() {
    let c = Client::new();
    let (url, requests) = server(vec![(
        200,
        json!({"data":[{"id":"full","claude_alias":"claude-mythos-abcdef[1m]","context_window":1000000,"behaves_as":"claude-opus-5-5"},{"id":"other","claude_alias":"claude-sonnet-4-6","context_window":200000},{"id":"image","type":"image"}]}),
    )]);
    c.claude(&url);
    c.run("enable --host claude");
    requests.join().unwrap();
    let doc = c.read("claude/settings.json");
    let options = doc["modelPicker"]["options"].as_array().unwrap();
    assert_eq!(options.len(), 2);
    assert!(
        options.iter().any(
            |r| r["model"] == "claude-mythos-abcdef[1m]" && r["behavesAs"] == "claude-opus-5-5"
        )
    );
    for name in ["claude-mythos-abcdef", "claude-mythos-abcdef[1m]"] {
        assert_eq!(doc["modelSettings"][name]["autoCompactWindow"], 1000000);
    }
    assert!(
        !c.read("plugin/state.json")
            .to_string()
            .contains("fixture-key")
    );
}
#[test]
fn metadata_only_provider_and_empty_selection() {
    let c = Client::new();
    let (url, requests) = server(vec![(200, listing())]);
    c.put("codex/config.toml",format!("model_provider = 'external'\n[model_providers.external]\nmodel_catalog_url='{url}/index'\n"));
    let result = c.run("enable --host codex");
    assert_eq!(result["modelCount"], 1);
    assert!(requests.join().unwrap()[0].starts_with("get /index "));
    c.run("disable --host codex");
    assert!(c.fail("enable").contains("no targets selected"));
}
#[test]
fn failed_dsh_receipt_restores_pause_and_omits_private_diagnostics() {
    let c = Client::new();
    c.dsh();
    c.run("disable --host dsh");
    let control = c.path("dsh/model-list-sync.control.json");
    let status = c.path("dsh/model-list-sync.json");
    let prior = c.read("plugin/config.json");
    let responder = thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(bytes) = fs::read(&control)
                && let Ok(v) = serde_json::from_slice::<Value>(&bytes)
                && let Some(stamp) = v["requestedAt"].as_str()
            {
                fs::write(status,json!({"writer":"dsh-model-list-sync","profile":"web","requestAt":stamp,"error":"private-url-and-key"}).to_string()).unwrap();
                break;
            }
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(20));
        }
    });
    let error = c.fail("enable --host dsh");
    responder.join().unwrap();
    assert!(!error.contains("private-url-and-key"));
    assert!(
        !c.read("plugin/state.json")
            .to_string()
            .contains("private-url-and-key")
    );
    assert_eq!(c.read("dsh/model-list-sync.control.json")["enabled"], false);
    assert_eq!(c.read("plugin/config.json"), prior);
}

#[test]
fn manual_sync_can_target_an_inactive_provider_without_enabling_it() {
    let c = Client::new();
    let (url, requests) = server(vec![(200, listing())]);
    c.claude(&url);
    c.run("enable --host codex --defer");
    let status = c.run("sync --host claude");
    assert_eq!(status["modelCount"], 1);
    assert_eq!(c.read("plugin/config.json")["targets"]["claude"], false);
    assert_eq!(requests.join().unwrap().len(), 1);
}
#[test]
fn catalog_fills_an_unavailable_listing_and_reuses_its_same_origin_key() {
    let c = Client::new();
    let (url, requests) = server(vec![(404, json!({})), (200, listing())]);
    c.put("codex/config.toml",format!("model_provider='gw'\n[model_providers.gw]\nbase_url='{url}'\nmodel_catalog_url='{url}/catalog'\nexperimental_bearer_token='fixture'\n"));
    let result = c.run("enable --host codex");
    assert_eq!(result["modelCount"], 1);
    let log = requests.join().unwrap();
    assert!(log[0].starts_with("get /v1/models "));
    assert!(log[1].starts_with("get /catalog "));
    assert!(log[1].contains("authorization: bearer fixture"));
}
#[test]
fn pi_user_edits_survive_disable_and_explicitly_paused_prompt_hooks() {
    let c = Client::new();
    let (url, requests) = server(vec![(200, listing())]);
    c.write(
        "pi/models.json",
        json!({"providers":{"gw":{"baseUrl":url,"apiKey":"private","models":[]}}}),
    );
    let paused = c
        .command("hook --host pi --report")
        .env("MODEL_LIST_PLUGIN_PI_INTERVAL", "-1")
        .output()
        .unwrap();
    success(paused);
    assert!(!c.path("plugin/config.json").exists());
    c.run("enable --host pi");
    assert_eq!(requests.join().unwrap().len(), 1);
    let mut doc = c.read("pi/models.json");
    doc["providers"]["gw"]["models"][0]["name"] = json!("Local");
    c.write("pi/models.json", doc.clone());
    c.run("disable --host pi");
    assert_eq!(doc, c.read("pi/models.json"));
}
#[test]
fn codex_failed_projection_preserves_user_configuration() {
    let c = Client::new();
    let (url, requests) = server(vec![(200, listing())]);
    c.codex(&url);
    let before = fs::read(c.path("codex/config.toml")).unwrap();
    fs::create_dir(c.path("codex/model-list-plugin-catalog.json")).unwrap();
    let err = c.fail("enable --host codex");
    assert!(err.contains("codex"));
    assert_eq!(requests.join().unwrap().len(), 1);
    assert_eq!(fs::read(c.path("codex/config.toml")).unwrap(), before);
    assert!(!c.path("plugin/config.json").exists());
    assert!(
        c.read("plugin/state.json")["managed"]
            .get("codex")
            .is_none()
    );
}
