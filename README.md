# model-list-plugin

Synchronize a remote OpenAI-compatible or Anthropic-compatible model list and its available metadata into pi, Codex, Claude Code and DeepSeek Harness (DSH). The plugin works with Young Router or another compatible provider.

将 OpenAI 或 Anthropic 兼容接口的模型列表与元数据同步到 pi、Codex、Claude Code 和 DeepSeek Harness（DSH），支持 Young Router 或其他兼容提供商。

The plugin includes executables for macOS (Apple Silicon and Intel) and Windows x64. Installation uses the agent's plugin manager and needs no local Young Router, separate runtime, or background service.

## Install

In Young Router, open **External settings**, select **Claude**, and choose **Install** beside **Model list plugin**. The card shows installation status and controls for syncing or uninstalling. Turning on **Use Young Router API** installs the plugin when needed, enables its Claude target, and syncs once using the provider-published projection; the plugin is then the only writer of Claude Code's model list. On a machine with only Claude Desktop, the card reaches the copy of Claude Code that app installed; no `claude` command on `PATH` is required. Codex manages this plugin from Codex itself (the Codex commands above); Young Router offers no card for it.

Alternatively install directly for each agent.

```sh
codex plugin marketplace add ysdj/model-list-plugin
codex plugin add model-list-plugin@model-list-plugin
claude plugin install model-list-plugin --marketplace ysdj/model-list-plugin --scope user
pi install /path/to/model-list-plugin/plugins/model-list-plugin/pi   # or: pi install git:github.com/ysdj/model-list-plugin@main
```

Start a new agent session. Codex may ask you to review and trust the plugin's hooks before it runs them. The first hook enables synchronization for that agent and discovers its provider. Young Router's install action also starts an immediate sync.

## DeepSeek Harness (DSH) · 模型列表同步

Install the standalone [DSH bundle](plugins/model-list-plugin/dsh/README.md) into `web`. Use the local bundle directory for a linked checkout, or enter the repository URL `https://github.com/ysdj/model-list-plugin` in DSH. The repository root exposes the DSH bundle. If migrating a temporary plugin, back it up and remove its `model-list-sync` insert first.

将独立的 [DSH 组合包](plugins/model-list-plugin/dsh/README.md) 安装到 `web`。本地链接安装可选 bundle 目录；从 GitHub 安装时，在 DSH 中直接输入仓库地址 `https://github.com/ysdj/model-list-plugin`。仓库根目录已映射到 DSH bundle。迁移临时版时先备份并移除旧 `model-list-sync` 插入项。

```sh
dsh plugin --profile web add "$PWD/plugins/model-list-plugin/dsh"
```

Or add the repository URL directly · 或直接输入仓库地址：

```sh
dsh plugin --profile web add https://github.com/ysdj/model-list-plugin
```

**Only `dsh-model-list-sync` writes DSH models.** It reads each eligible OpenAI Completions, Responses or Anthropic Messages route on startup, settings changes (60 s throttle), and every 30 minutes. It updates only `llm-pi-ai.providers.<route>.models` through Settings, keeping local names and `compat`. A failed or empty listing leaves that route alone. Below half the previous count, the entire batch is rejected. Use `replace: false` to keep unlisted rows.

**只有 `dsh-model-list-sync` 写入 DSH 模型。** 启动时、模型设置变更后（60 秒节流）及每 30 分钟，插件读取各条符合条件的 OpenAI Completions、Responses 或 Anthropic Messages 路由。只经 Settings 更新 `llm-pi-ai.providers.<route>.models`，保留手改名称和 `compat`。失败或空列表保留该路由；任一路由不足原数一半则整轮不写。`replace: false` 可保留未列出的模型。

### Rust CLI · Rust 命令

The Rust `dsh` target is off by default, including on upgrades. `install` adds the package or adopts an existing installation. `enable` resumes and requests a pass; `--defer` resumes without waiting. `sync` waits up to 25 seconds for the running bundle. `disable` pauses it; `uninstall --host dsh` removes only this bundle. Both keep the last lists. No DSH hook, separate daemon or CLI model projection is needed.

Rust 的 `dsh` 目标默认关闭，升级也不会自动打开。`install` 安装或接管已有包；`enable` 恢复并请求同步，配合 `--defer` 可不等同步；`sync` 等待运行中插件的回执，最长 25 秒。`disable` 暂停同步，`uninstall --host dsh` 仅卸载该包，二者均保留最后的列表。无需 DSH 钩子、独立守护进程或 CLI 投影。

```sh
model-list-plugin install --host dsh
model-list-plugin enable --host dsh
model-list-plugin sync --host dsh
model-list-plugin status --host dsh
model-list-plugin disable --host dsh
model-list-plugin uninstall --host dsh
```

`DSH_PROFILE` defaults to `web`; `DSH_HOME` defaults to `~/.dsh`. Set `MODEL_LIST_PLUGIN_DSH_BUNDLE` to an absolute local package path to override sibling `dsh/` or the GitHub fallback. See `sources.dsh.writer`, `writerBasis`, `runtime`, `lastPass`, `lastPassError` and `paths.dshStatus` in status. The profile switch in **Plugins** must also be on. A failed target returns an error without rolling back successful clients.

`DSH_PROFILE` 默认 `web`，`DSH_HOME` 默认 `~/.dsh`。可用 `MODEL_LIST_PLUGIN_DSH_BUNDLE` 指定本地包绝对路径，优先于随附的 `dsh/` 和 GitHub 来源。状态中的 `sources.dsh.writer`、`writerBasis`、`runtime`、`lastPass`、`lastPassError` 和 `paths.dshStatus` 显示配置的写入方及其依据、未在线探测的运行状态、上轮结果和状态文件位置。**插件**页也必须启用该包。某个目标失败会报错，但不回滚其他已成功的客户端。

## Model source (Codex, Claude Code and pi)

Each sync reads the selected Codex provider from `config.toml`, the Claude Code gateway from `settings.json`, or the pi provider the session runs on from `models.json`. Change the API in the corresponding client configuration. In Young Router, turning off **Use Young Router API** opens the client's direct connection form. The form writes the client's settings. Earlier plugin source overrides are ignored.

The selected API supplies the model IDs and any metadata it publishes. When the client uses Young Router, the router's `/v1/models` returns the public context window from its own registry, including the value you set for a public model. A Codex provider with a `model_catalog_url` can supply additional metadata for its listed models. Claude Code has no corresponding field in its gateway configuration.

The key is taken from the same place the client reads it. A copy can lag behind: a gateway key replaced in the app, an `OPENAI_API_KEY` left in the environment from another install, or a `settings.json` edited by hand. When the API rejects the configured key, the sync retries with the credential the running session carries (Claude's `ANTHROPIC_AUTH_TOKEN`/`ANTHROPIC_API_KEY`, Codex's `OPENAI_API_KEY` or `auth.json`) and keeps whichever the endpoint accepts for the rest of that sync. A Claude session's key is only offered to the endpoint its own `ANTHROPIC_BASE_URL` names.

When a listed model has no context window, the plugin looks it up in the same public catalogs used by Young Router: Pi, the Codex catalog, and models.dev. The plugin caches this public data for six hours. Unmatched models use the client's defaults. Claude Code's auto-compaction window stays within its supported range.

Claude Code resolves a model's window from the picker row that names it: an id
it does not recognise falls back to 200000, and Claude Desktop pins that
fallback for the whole session. The projection writes **one row per model**,
under the id both Claude apps address it by: the provider-published
``claude_alias`` when it states one (Young Router does), otherwise the derived
alias, with the client's ``[1m]`` spelling for a route published at 1M. ``modelSettings`` states the window under both the
picker id and the suffix-free id a session actually sends.

Claude Code and Claude Desktop's Code mode read the same file, so one
projection serves both. What a session can use depends on the plugin's state:

| Client state | Context windows a session can use | Source |
| --- | --- | --- |
| Plugin installed, Claude target on | Each route's published window as written: `500000`, `262144`, `200000`, and so on | `modelPicker` plus `modelSettings.<id>.autoCompactWindow` in `~/.claude/settings.json` |
| Plugin not installed, or Claude target off | Only `200000` for an id the client does not recognise, and 1M for the `[1m]` spelling | Client built-ins; any other window the gateway publishes is ignored |
| Claude Desktop main chat | The profile's default window and its 1M flag only | Desktop profile; the plugin does not write it, and a static `inferenceModels` list of non-Anthropic ids is dropped at launch |

A provider that publishes ``behaves_as`` decides the client behavior tier;
without it the projection uses the same 200k/1M tiers Young Router uses. Rows
the client already knows (a real Claude id) keep their own label, effort ladder
and behavior. Generators are dropped. Older spellings are not duplicated as
picker rows: that made the list four times longer than the app's own and was
the reason a takeover could not match the Desktop list. A session still pinned
to an old id can keep its window entry, but it does not get a visible row.

## pi

pi reads a gateway's models from its own `models.json` (`~/.pi/agent/models.json`, or `$PI_CODING_AGENT_DIR/models.json`), so the pi target writes there instead of owning a file. One provider entry is repaired per sync: the models list is replaced, while `baseUrl`, `api`, `apiKey`, every other provider, `modelOverrides`, a `$schema` and keys the plugin does not state are left untouched. A price you wrote for a model survives, and an `apiKey` pi stores through `/login` stays in `auth.json` rather than being copied into the file.

The provider is the one the session runs on: the pi extension passes `ctx.model.provider`, and a bare CLI invocation reads `PI_PROVIDER`, then the first provider in the file that states a `baseUrl`. An entry carrying only `modelOverrides` is a built-in provider without an endpoint, so it is never chosen as the sync source. An entry outside that name is never rewritten. A `models.json` that accepts `//` comments and trailing commas is read as pi reads it; writing it back resolves both.

Each model entry states what the endpoint published: `contextWindow` (scaled by `effective_context_window_percent` when the gateway states one), `maxTokens`, `input`, `inputLimits`, `cost`, and `thinkingLevelMap`. The thinking map is written key by key, because pi treats a missing key as its default and `null` as unsupported: a gateway reporting `low, high, max` gets exactly those three and no `medium`. Generators are dropped. Capabilities the gateway does not state are filled from the same public catalogs the window lookup uses, so a vision model is not left text-only and a reasoning model is not left without a ladder. If neither the gateway nor the public catalogs specify inputs for a route such as `model(pro)` or `model(awsq/kiro)`, pi inherits image support from the base model, checking the gateway first. An explicit text-only route stays text-only. For an `openai-completions` provider the projection also states `compat.supportsReasoningEffort`, because pi only detects that from public hostnames and would otherwise never send the effort. `anthropic-messages` providers get the subset of pi's ladder that API can carry.

Install the pi package and start a session. Its first hook enables the pi target and syncs; `/model-list-plugin [status|sync|enable|disable]` inspects or drives it, and a sync refreshes pi's model registry and rebinds the session's active model, so `/model` and the context meter show the new list and window in the same session. Hooks run on session start and prompt submission, with the same 60-second minimum interval as the other clients.

The plugin does not write `settings.json`, and it does not touch pi's built-in providers: an entry under a built-in id is the user's and is repaired only when a session runs on that id.

## Synchronization and updates (Codex, Claude Code and pi)

Hooks run on session start and prompt submission, with a default minimum interval of 60 seconds per agent. Changes are fetched on a later hook invocation. The host may require a new session to reload a changed catalog or plugin version.

The plugin asks the host plugin manager to check for and install updates once per day while hooks run, including when model synchronization is paused. If automatic updates were turned off in v0.2.0, update once through the host's plugin manager to resume updates. A failed model fetch keeps the previous projection and records the error against that client only. Disabling synchronization restores the previous Codex catalog pointer or Claude picker settings and preserves unrelated edits; on pi it restores the provider entry the first sync found, or removes an entry the plugin added, and leaves a list you edited afterwards alone.

## Development

```sh
cargo fmt --all --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
npm --prefix plugins/model-list-plugin/dsh test
claude plugin validate .
claude plugin validate plugins/model-list-plugin
```

Build the CLI with Rust using `cargo build --release --locked`. The marketplace includes a macOS universal binary (Intel and Apple Silicon) and a Windows x64 binary under `plugins/model-list-plugin/bin`. The pi package at `plugins/model-list-plugin/pi` runs the same executable.

The DSH bundle includes a Rust WebAssembly module. Node provides Cordis lifecycle events, network access and revision-checked Settings writes. The pi extension passes the active provider to the CLI and refreshes the model registry after changes.

To rebuild the DSH module from the repository root, install the wasm32 target and the matching wasm-bindgen CLI, then regenerate the Node bindings.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked
cargo build --locked --release -p dsh-core --target wasm32-unknown-unknown
wasm-bindgen --target nodejs --no-typescript --out-dir plugins/model-list-plugin/dsh/lib target/wasm32-unknown-unknown/release/dsh_core.wasm
mv plugins/model-list-plugin/dsh/lib/dsh_core.js plugins/model-list-plugin/dsh/lib/dsh_core.cjs
npm --prefix plugins/model-list-plugin/dsh test
```
