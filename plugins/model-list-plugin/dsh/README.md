# DSH model list sync · DSH 模型列表同步

`dsh-model-list-sync` is a self-contained Cordis Host bundle for DSH `^0.3.0-rc.2`. It needs no native CLI binary, hooks or separate service. Configure your routes in **Settings → Models**, then enable **Model list sync** under **Plugins**.

`dsh-model-list-sync` 是适用于 DSH `^0.3.0-rc.2` 的独立 Cordis 宿主插件，无需本机 CLI、钩子或额外服务。在**设置 → 模型**配置路由，在**插件 → 模型列表同步**中启用。

The bundle ships its Rust listing and merge code as WebAssembly. The Node entry point calls the DSH Settings and credentials services. No Rust toolchain is required to use the plugin.

## Install · 安装

For a local checkout, add the bundle directory. To install from GitHub, enter the repository URL `https://github.com/ysdj/model-list-plugin` in DSH. The repository root manifest exposes this bundle. Remove a legacy `model-list-sync` insert before installing: the bundle supplies that row.

本地 checkout 可添加 bundle 目录；从 GitHub 安装时，在 DSH 中直接输入仓库地址 `https://github.com/ysdj/model-list-plugin`。仓库根目录清单会指向此 bundle。安装前移除临时插件的 `model-list-sync` 插入项；正式包已提供该行。

```sh
dsh plugin --profile web add "$PWD/plugins/model-list-plugin/dsh"
```

Or enter the repository URL directly · 或直接输入仓库地址：

```sh
dsh plugin --profile web add https://github.com/ysdj/model-list-plugin
```

## Single writer · 唯一写入方

Only the bundle writes `llm-pi-ai.providers.<route>.models` via Settings, using the revision it read. No other provider fields are replaced. The optional Rust CLI manages the package and a pause switch; `sync --host dsh` sends one request and waits up to 25 seconds for its matching report. It never fetches or writes DSH models. `enable --host dsh --defer` resumes without waiting. A disabled DSH plugin or deselected bundle must be re-enabled in Plugins. Pausing or removing leaves the last lists in place.

只有 bundle 经 Settings 按读取时的版本写入 `llm-pi-ai.providers.<route>.models`，不替换路由其他字段。可选的 Rust CLI 管理包和暂停开关；`sync --host dsh` 只发送一次请求并等待对应回执，超时 25 秒。CLI 不拉取或写入 DSH 模型。`enable --host dsh --defer` 恢复运行但不等同步。若在 DSH 中禁用了插件或组合包，请先在插件页重新启用。暂停和卸载都保留最后的列表。

The web profile writes `model-list-sync.json` (last pass) and optionally `model-list-sync.control.json` (CLI pause/request) under `$DSH_HOME` (default `~/.dsh`). Other profiles keep these two files under `$DSH_HOME/profiles/<profile>`. `status --host dsh` separates the CLI target from the selected bundle, its `writerBasis` (`configured`, not runtime-confirmed), `runtime: unknown` and the last observed pass. A saved selection is not proof of a running process.

web 的 `model-list-sync.json`（上次结果）及可选的 `model-list-sync.control.json`（CLI 暂停或请求）位于 `$DSH_HOME`（默认 `~/.dsh`），其他 profile 放在 `$DSH_HOME/profiles/<profile>`。`status --host dsh` 分别显示 CLI 目标开关、组合包选中状态、配置的写入方和最近一次同步结果。已选中不等于进程正在运行。

## Optional CLI · 可选命令

| Command · 命令 | Effect · 效果 |
| --- | --- |
| `model-list-plugin install --host dsh` | Install or adopt the package · 安装或接管已有包 |
| `model-list-plugin status --host dsh` | Check `sources.dsh.writer` and `lastPass` · 查看写入方和上次结果 |
| `model-list-plugin sync --host dsh` | Request one pass and wait · 请求一次同步并等待回执 |
| `model-list-plugin disable --host dsh` | Pause the bundle’s work · 暂停同步，不卸载插件 |
| `model-list-plugin enable --host dsh` | Resume and sync · 恢复并同步 |
| `model-list-plugin uninstall --host dsh` | Remove this bundle only · 只卸载这个组合包 |

## Behavior · 行为

- At startup, after model settings change (60 s minimum between ordinary reads), every 30 minutes and on manual requests, list each eligible route in parallel. OpenAI Completions and Responses use `/models`; Anthropic Messages uses one `/v1/models?limit=1000`. Only explicit `supported_efforts` change the reasoning ladder. Existing names, compatibility and other local fields survive.
- 启动、模型设置变更（普通读取最短间隔 60 秒）、每 30 分钟及手动请求时并行拉取路由。两种 OpenAI 协议使用 `/models`，Anthropic Messages 使用不重复的 `/v1/models?limit=1000`。只有明确列出的 `supported_efforts` 更新推理档位，已有名称、兼容设置及其他本地字段保留。
- Failed or empty listings retain that route. If any projected list falls **below half** the current count, the whole pass writes nothing. Inspect `failures`, `suspect` or `error` in the report. Credentials are resolved on the host; reports never contain keys or raw service errors.
- 拉取失败或空列表保留该路由；任一路由新列表**不足原数一半**则整轮不写入。可查看结果的 `failures`、`suspect`、`error`。凭据由宿主本地解析，结果不包含密钥或原始服务错误。

## Configuration · 配置

Defaults below. Override the existing entry, not a second insert. `providers: []` selects all eligible routes. Set `replace: false` for additions without removals, `intervalMinutes: 0` to stop periodic reads or `enabled: false` to stop all activity. `newModelInput` only fills missing capabilities.

以下为默认值。覆盖已有条目，不要重复插入。`providers: []` 表示所有合格路由，`replace: false` 只增不删，`intervalMinutes: 0` 关闭周期拉取，`enabled: false` 关闭全部活动。`newModelInput` 只补缺失的输入能力。

```yaml
- id: model-list-sync
  name: dsh-model-list-sync
  config:
    enabled: true
    providers: []
    protocol: [openai-completions, openai-responses, anthropic-messages]
    replace: true
    intervalMinutes: 30
    timeoutMs: 20000
    includeOffLevel: true
    newModelInput: [text, image]
```
