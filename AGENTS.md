# Working notes for this repository

Operational traps found while fixing the Claude Desktop context window.  Each
entry states the symptom, the cause that was measured, and the rule that avoids
it, so a later change does not have to rediscover them.

## Claude Desktop's context readout is not `modelSettings` alone

**Symptom.** `modelSettings.<id>.autoCompactWindow` says 500000, the session is
on that id, and the app still shows `x / 200K`.

**Cause.** The meter reads the CLI's own `get_context_usage` and takes
`rawMaxTokens` from it.  Claude Desktop starts every session with
`--settings '{"env":{"CLAUDE_CODE_MAX_CONTEXT_TOKENS":"200000"}}'`.  For a model
name Claude Code does not recognise, `rawMaxTokens` is pinned to that injected
number and no `modelSettings` value overrides it.  The name is only recognised
when `modelPicker.options` carries a row for it with `behavesAs`.

**Rule.** Write one `modelPicker` row per model, under the id both apps
address it by: the provider-published `claude_alias` when present (the derived
`claude-mythos-*` alias or a kept Claude id, plus `[1m]` at 1M), otherwise the
derived alias.  `modelSettings` states the exact number under the
picker id and the suffix-free id a session runs.  Do not add a row for every
spelling a previous release published: that turned thirteen models into
fifty-six rows and made the plugin's list impossible to reconcile with the
app's own.  An older id keeps its `modelSettings` entry; the plugin does not
retire it or add a visible row for it.

**Takeover.** Young Router's "Use Young Router API" switch enables the Claude
target and syncs once.  The canonical `/v1/models` supplies `claude_alias` and
`behaves_as`; the plugin must not re-derive them.  Generators are marked
`type: "image"` by the provider and are dropped before projection.  The app
must not write `modelPicker` or `modelSettings` again while the plugin owns
the file.

**How to verify without the GUI.** Drive the CLI over its stream-json channel
and read the same control response the app reads:

```sh
printf '{"type":"control_request","request_id":"c","request":{"subtype":"get_context_usage"}}\n{"type":"user","message":{"role":"user","content":"hi"},"parent_tool_use_id":null,"session_id":"x"}\n' |
  claude --output-format stream-json --verbose --input-format stream-json \
    --model claude-mythos-495a09 \
    --settings '{"env":{"CLAUDE_CODE_MAX_CONTEXT_TOKENS":"200000"}}' |
  grep -o '"rawMaxTokens": *[0-9]*'
```

`--settings` must carry the `env` injection, otherwise the probe reproduces a
different situation than the app's.  `modelUsage.contextWindow` in `-p` output
is a different number and did not track this fix; do not use it as evidence.

## A session the app starts inherits its gateway URL, not its key

**Symptom.** A model the gateway publishes at 500K still shows `x / 200K` in a
Claude Desktop session, and `status` reports `no gateway key reached this hook`
with `lastSyncAt` stuck at an old date.

**Cause.** The app exports `ANTHROPIC_BASE_URL` to the CLI it starts, while
`inferenceGatewayApiKey` stays sealed in its applied configuration
(`Claude-3p/configLibrary/<id>.json`).  The hook is a child of that CLI and
inherits the URL only.  Skipping the app's configuration whenever the session
named a URL left the hook with no key, so the picker stayed on the last
projection and every model added since was unrecognised (200K).

**Rule.** Read the app's deployment configuration even when the session names
a base URL, and offer the app's key only to the endpoint it belongs to (same
`endpoint_root`).  A session on another gateway keeps its own key.

## Two client states, two statements

**Rule.** The plugin's effect is stated per state, and neither state implies
the other.

- **Installed and enabled (Claude target on).** The plugin owns
  `~/.claude/settings.json`: `modelPicker` names each route and
  `modelSettings.<id>.autoCompactWindow` states its window, so a published
  `500000`, `262144` or `200000` reaches a session as written.
- **Not installed, or its Claude target disabled.** The client knows only two
  windows: `200000` for an id it does not recognise, and 1M for the `[1m]`
  spelling.  A window the gateway publishes for any other size does not take
  effect, and Young Router's card must say that instead of implying the plugin
  is optional polish.

**Who reads the file.** Claude Code and Claude Desktop's Code mode run the same
CLI against the same config directory (`~/.claude` unless `CLAUDE_CONFIG_DIR`
is set), so one projection serves both, and the card names both.  Claude
Desktop's main chat is not part of this: its profile carries a default window
and a 1M flag only, and a static `inferenceModels` list holding non-Anthropic
ids is dropped at launch (measured on 7.37095.0).  Do not describe the plugin
as fixing the main chat.

## The pi target writes pi's own file, not one of ours

**Symptom.** A pi session lists the gateway's models with stale windows and no
image input, or a second provider in `models.json` loses its `modelOverrides`.

**Cause.** pi reads `models.json` (`$PI_CODING_AGENT_DIR` or `~/.pi/agent`), and
that one file holds every provider the user configured.  A projection that
owned the file, or wrote model entries without merging, would take the other
providers and the user's own fields with it.

**Rule.** Repair one provider entry per sync, named by `PI_PROVIDER` when the
caller knows it (the pi extension passes the session's `ctx.model.provider`),
else the first provider that states a `baseUrl`.  An entry carrying only
`modelOverrides` describes a built-in provider and has no endpoint to fetch
from, so it cannot be the source.  Replace `models` only; leave `baseUrl`,
`api`, `apiKey`, every other provider, `modelOverrides`, `$schema`, and any
entry field the projection does not state.  A key that pi stores through
`/login` stays in `auth.json`; do not copy it into `models.json`.  Read the
file as pi does (JSONC: `//` comments and trailing commas), and write it back
as strict JSON with `$schema` only when the file had none.

**Why the thinking map is written key by key.** pi reads `thinkingLevelMap`
per level: a string is sent, `null` hides the level, and a missing key keeps
pi's default.  A gateway reporting `low, high, max` therefore needs `null` on
`off`, `minimal`, `medium` and `xhigh`, or `/thinking` keeps offering a medium
the gateway never accepted.  `openai-completions` also needs
`compat.supportsReasoningEffort: true`: pi detects that field from public
hostnames and would otherwise never send an effort to a custom gateway.

**Which provider a session runs on.** pi exposes `PI_PROVIDER` only to
commands run through its shell tool, not to the pi process or to a hook an
extension spawns.  The extension therefore passes `ctx.model.provider` in the
hook's environment, and a bare CLI invocation falls back to the first provider
with a `baseUrl`.  `PI_MODEL` names the model, not the provider; do not use it
for this.

**Refreshing the running session.** `ctx.modelRegistry.refresh()` reloads
`models.json` but leaves the session's current `Model` object untouched,
including its old `contextWindow`.  After a sync that changed the file, the
extension re-reads the model from the registry and calls `pi.setModel(...)` so
the footer and `/model` show the new window without a restart.  Without that,
the thread keeps the window it started with even though the file is correct.

**Verification without a session.**
`PI_CODING_AGENT_DIR=<dir> PI_PROVIDER=<id> bin/model-list-plugin sync --host pi`
then `PI_CODING_AGENT_DIR=<dir> pi --list-models` shows the windows, output caps,
thinking availability and image support the file states.

## DSH ownership and migration · DSH 写入归属与迁移

**One writer.** The `dsh-model-list-sync` bundle alone updates `llm-pi-ai.providers.<route>.models` via revision-checked Settings operations. Never project DSH models from the native CLI, edit the profile YAML in the plugin, or put the patch in a CLI rollback. Exit the HMR transaction before timers and Settings writes. Preserve local `name` and `compat`; keep failed routes, and veto the batch below half. Do not log raw service errors, URLs or keys.

**唯一写入方。** 仅 `dsh-model-list-sync` 通过带版本校验的 Settings 操作更新 `llm-pi-ai.providers.<route>.models`。禁止原生 CLI 直接投影、插件改写 profile YAML 或 CLI 回滚整个补丁。创建定时器与写设置前退出 HMR 事务。保留用户 `name`、`compat`，失败路由不写，任一路由不足一半则整批不写。不得记录原始服务异常、URL 或密钥。

**Lifecycle.** The Rust `dsh` switch is opt-in on new and migrated configurations; the standalone bundle defaults on. Back up and remove a legacy `model-list-sync` insert before selecting the package. `install/enable/disable/sync/status/uninstall --host dsh` control the bundle, never a second sync loop. Only accept the matching request, writer and profile as an acknowledgement. Each target needs its own timeout, rollback and error; never wrap batch enable in a global rollback.

**生命周期。** Rust 的 `dsh` 开关在新旧配置中均默认关闭，独立 bundle 默认启用。选包前备份并移除旧 `model-list-sync` 插入项。`install/enable/disable/sync/status/uninstall --host dsh` 管理同一插件，不启动第二套同步。仅接受匹配请求、写入方和 profile 的回执。各目标独立超时、回滚和记录错误，批量启用不得套全局回滚。

**Verify / 验证：** `cargo test --workspace --locked`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `npm --prefix plugins/model-list-plugin/dsh test`. Check `sources.dsh.writer` and the last report on `web`; a selected bundle alone does not prove it ran. 检查 `web` 下的写入方和最近回执；仅选中组合包不能证明运行成功。

## Windows and the desktop app

- A process started from the Bash tool is killed by the tool's process-tree
  cleanup.  Start the app with
  `powershell -NoProfile -Command "Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{CommandLine='\"<app path>\"'}"`.
- `CloseMainWindow()` does not exit it; `taskkill //IM claude.exe //F` does.
- The Claude hooks run `scripts/run.sh` through `sh`; a native Windows session
  does not put that on `PATH`, so each hook also states `commandWindows` that
  runs the shipped `.exe`.  Keep both variants in step when a hook argument
  changes.
- Mouse clicks issued through the accessibility tooling in this setup return
  `POLICY_DENIED`.  Clicking works through `SetCursorPos` + `mouse_event` from
  PowerShell, but the coordinates must be the ones UIA reports in physical
  pixels.  These are not the screenshot's pixel coordinates: screenshots come
  back at `scale_factor` 2.
- `desktop_set_value` inserts text without keystrokes, so a slash command typed
  this way never opens its menu.  Use it for ordinary prompts, and note that
  `/model <name>` is sent as a chat message, not executed.

## Building the shipped binaries

The marketplace ships a macOS universal executable and Windows x64 executable, both committed under `plugins/model-list-plugin/bin`. Rust is the only CLI implementation.

```sh
cargo fmt --all --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --release --locked --target aarch64-apple-darwin
cargo build --release --locked --target x86_64-apple-darwin
cargo build --release --locked --target x86_64-pc-windows-msvc
```

Combine the two Mach-O slices into a 16 KiB-aligned universal binary. Build Windows with MSVC or cross-compile with `cargo xwin build --release --locked --target x86_64-pc-windows-msvc`. Rebuild the DSH WebAssembly module and Node bindings as described in README.md when changing `dsh-core`. Verify with `file plugins/model-list-plugin/bin/model-list-plugin`, which must report both architectures, and run the Windows executable in CI.

## Version bumps

A CLI release updates the Cargo package version in `Cargo.toml`, and these five manifests together: `plugins/model-list-plugin/.claude-plugin/plugin.json`, `plugins/model-list-plugin/.codex-plugin/plugin.json`, `plugins/model-list-plugin/pi/package.json`, `plugins/model-list-plugin/dsh/package.json`, and the repository-root `package.json` DSH install facade. The root and nested DSH manifests must stay in sync. The Codex manifest is easy to miss because it lives in its own hidden directory, and the pi package version is what a `pi install` pinned to a tag reports.

发布时同步更新 Cargo 和五份分发清单，提交 macOS 通用版（16 KiB 对齐）和 Windows x64 可执行文件。

## Scratch paths and tools

- Git Bash `/tmp` and Python's `C:/tmp` are different directories.  Write
  temporary files under `$PI_SCRATCH_DIR` and pass absolute Windows paths to
  Python.
- This checkout is a shallow clone; `git fetch --unshallow` is needed before
  tagging a release, otherwise `git describe` and push refs are misleading.
