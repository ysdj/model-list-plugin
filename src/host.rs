use crate::store::{PLUGIN_NAME, VERSION};
use anyhow::{Context, Result, bail};
use std::{
    env, fs,
    io::Read,
    path::PathBuf,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};

fn executable(host: &str) -> PathBuf {
    if let Some(p) = env::var_os(format!(
        "MODEL_LIST_PLUGIN_{}_EXECUTABLE",
        host.to_ascii_uppercase()
    ))
    .filter(|s| !s.is_empty())
    {
        return p.into();
    }
    let names = if cfg!(windows) {
        vec![
            format!("{host}.exe"),
            format!("{host}.cmd"),
            format!("{host}.bat"),
        ]
    } else {
        vec![host.into()]
    };
    let mut directories: Vec<_> = env::var_os("PATH")
        .iter()
        .flat_map(env::split_paths)
        .collect();
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default();
    directories.push(home.join(".local/bin"));
    if cfg!(windows) {
        if let Some(p) = env::var_os("APPDATA") {
            directories.push(PathBuf::from(p).join("npm"));
        }
    } else {
        directories.extend(["/opt/homebrew/bin".into(), "/usr/local/bin".into()]);
    }
    for dir in directories {
        for name in &names {
            let p = dir.join(name);
            if p.is_file() {
                return p;
            }
        }
    }
    if cfg!(target_os = "macos") && host == "codex" {
        let codex = env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".codex"));
        for p in [codex.join("plugins/cache/openai-bundled/codex-cli/CodexCLI.app/Contents/MacOS/codex"),PathBuf::from("/Applications/Codex.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex"),home.join("Applications/Codex.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex")]{if p.is_file(){return p;}}
    }
    if ["claude", "codex"].contains(&host) {
        let roots = if cfg!(windows) {
            env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .into_iter()
                .chain([home.join("AppData/Local")])
                .collect::<Vec<_>>()
        } else {
            vec![
                home.join("Library/Application Support"),
                home.join(".local/share"),
            ]
        };
        for root in roots {
            let root = root
                .join(if host == "claude" {
                    "Claude-3p"
                } else {
                    "Codex"
                })
                .join("claude-code");
            let mut dirs: Vec<_> = fs::read_dir(root)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().is_dir())
                .collect();
            dirs.sort_by_cached_key(|e| {
                std::cmp::Reverse(e.metadata().and_then(|m| m.modified()).ok())
            });
            for dir in dirs {
                for bundle in fs::read_dir(dir.path()).into_iter().flatten().flatten() {
                    let p = bundle.path().join(if cfg!(windows) {
                        format!("{host}.exe")
                    } else {
                        format!("{host}.app/Contents/MacOS/{host}")
                    });
                    if p.is_file() {
                        return p;
                    }
                }
            }
        }
    }
    host.into()
}
fn command(host: &str, args: &[&str]) -> Command {
    let path = executable(host);
    if cfg!(windows)
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
    {
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/d", "/c"]).arg(path).args(args);
        return cmd;
    }
    let mut cmd = Command::new(path);
    cmd.args(args);
    cmd
}
pub fn output(host: &str, args: &[&str], timeout: Duration) -> Result<Output> {
    let mut child = command(host, args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().context("missing child stdout")?;
    let stderr = child.stderr.take().context("missing child stderr")?;
    let read = |p: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut data = vec![];
            p.take((16 << 20) + 1).read_to_end(&mut data).map(|_| data)
        })
    };
    let out = read(Box::new(stdout));
    let err = read(Box::new(stderr));
    let until = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Output {
                status,
                stdout: out
                    .join()
                    .map_err(|_| anyhow::anyhow!("failed to collect stdout"))??,
                stderr: err
                    .join()
                    .map_err(|_| anyhow::anyhow!("failed to collect stderr"))??,
            });
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{host} command timed out");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
pub fn update(host: &str) -> Result<()> {
    let plugin = format!("{PLUGIN_NAME}@{PLUGIN_NAME}");
    let steps = match host {
        "codex" => [
            vec!["plugin", "marketplace", "upgrade", PLUGIN_NAME],
            vec!["plugin", "add", &plugin],
        ],
        "claude" => [
            vec!["plugin", "marketplace", "update", PLUGIN_NAME],
            vec!["plugin", "update", &plugin],
        ],
        _ => bail!("update supports codex and claude"),
    };
    for step in steps {
        let out = output(host, &step, Duration::from_secs(60))?;
        if !out.status.success() {
            bail!("{host} {} failed", step.join(" "));
        }
    }
    Ok(())
}
pub fn launch_update(host: &str) -> Result<()> {
    let dir = env::temp_dir().join("model-list-plugin-updaters");
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{VERSION}-{host}{}", env::consts::EXE_SUFFIX));
    let tmp = tempfile::NamedTempFile::new_in(&dir)?;
    fs::copy(env::current_exe()?, tmp.path())?;
    tmp.persist(&path)?;
    Command::new(path)
        .args([
            "update",
            "--host",
            host,
            "--parent-pid",
            &std::process::id().to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}
#[cfg(unix)]
pub fn wait_for_process(pid: u32) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(60);
    // Signal zero asks the kernel whether the process exists without sending a signal.
    while unsafe { libc::kill(pid.try_into()?, 0) } == 0 {
        if Instant::now() >= deadline {
            bail!("timed out waiting for the update parent process");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}
#[cfg(windows)]
pub fn wait_for_process(pid: u32) -> Result<()> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, WaitForSingleObject},
    };
    // SAFETY: the returned process handle is checked and closed once.
    unsafe {
        let handle = OpenProcess(0x00100000, 0, pid);
        if handle.is_null() {
            return Ok(());
        }
        let status = WaitForSingleObject(handle, 60_000);
        CloseHandle(handle);
        if status != WAIT_OBJECT_0 {
            bail!("failed waiting for the update parent process");
        }
    }
    Ok(())
}
