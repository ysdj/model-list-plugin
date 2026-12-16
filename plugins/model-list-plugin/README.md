# model-list-plugin

Synchronize provider model lists into Codex, Claude Code, pi and DeepSeek Harness. The [repository guide](https://github.com/ysdj/model-list-plugin) covers all clients. Codex, Claude Code and pi use the shipped macOS universal or Windows x64 binary; DSH uses a standalone Host bundle.

将提供商模型列表同步到 Codex、Claude Code、pi 和 DeepSeek Harness。[仓库指南](https://github.com/ysdj/model-list-plugin) 介绍所有客户端。前三者使用随附的 macOS 通用或 Windows x64 可执行文件；DSH 使用独立宿主组合包。

Install the plugin from Claude Code with `claude plugin install model-list-plugin --marketplace ysdj/model-list-plugin --scope user`. The first session reads the client settings and begins synchronization. Use `/model-list-plugin:model-list-plugin` to inspect its status or sync now. The plugin checks for updates automatically.

在 Claude Code 中用上方命令安装，首次会话自动读取配置并开始同步。用 `/model-list-plugin:model-list-plugin` 查看状态或立即同步，插件会自动检查更新。

## DeepSeek Harness (DSH) · 模型列表同步

Install the standalone [DSH bundle](dsh/README.md) into `web`. Use the local bundle directory for a linked checkout, or enter `https://github.com/ysdj/model-list-plugin` in DSH. The repository root exposes the bundle. If migrating a temporary plugin, back it up and remove its `model-list-sync` insert first.

将独立的 [DSH 组合包](dsh/README.md) 安装到 `web`。本地链接可选 bundle 目录；从 GitHub 安装时，在 DSH 中输入 `https://github.com/ysdj/model-list-plugin` 即可。仓库根目录会映射到 DSH bundle。迁移临时版时先备份并移除旧 `model-list-sync` 插入项。

```sh
dsh plugin --profile web add "$PWD/plugins/model-list-plugin/dsh"
```

Or add the repository URL directly · 或直接输入仓库地址：

```sh
dsh plugin --profile web add https://github.com/ysdj/model-list-plugin
```

**Only `dsh-model-list-sync` writes DSH models.** It reads each eligible OpenAI Completions, Responses or Anthropic Messages route on startup, settings changes (60 s throttle), and every 30 minutes. It updates only `llm-pi-ai.providers.<route>.models` through Settings, keeping local names and `compat`. A failed or empty listing leaves that route alone. Below half the previous count, the entire batch is rejected. Use `replace: false` to keep unlisted rows.

**只有 `dsh-model-list-sync` 写入 DSH 模型。** 启动时、模型设置变更后（60 秒节流）及每 30 分钟，插件读取各条符合条件的 OpenAI Completions、Responses 或 Anthropic Messages 路由。只经 Settings 更新 `llm-pi-ai.providers.<route>.models`，保留手改名称和 `compat`。失败或空列表保留该路由；任一路由不足原数一半则整轮不写。`replace: false` 可保留未列出的模型。

### Optional Go CLI · 可选 Go 命令

The Go `dsh` target is off by default, including on upgrades. `install` adds the package or adopts an existing installation. `enable` resumes and requests a pass; `--defer` resumes without waiting. `sync` waits up to 25 seconds for the running bundle. `disable` pauses it; `uninstall --host dsh` removes only this bundle. Both keep the last lists. No DSH hook, separate daemon or Go model projection is needed.

Go 的 `dsh` 目标默认关闭，升级也不会自动打开。`install` 安装或接管已有包；`enable` 恢复并请求同步，配合 `--defer` 可不等同步；`sync` 等待运行中插件的回执，最长 25 秒。`disable` 暂停同步，`uninstall --host dsh` 仅卸载该包，二者均保留最后的列表。无需 DSH 钩子、独立守护进程或 Go 投影。

```sh
model-list-plugin install --host dsh
model-list-plugin enable --host dsh
model-list-plugin sync --host dsh
model-list-plugin status --host dsh
model-list-plugin disable --host dsh
model-list-plugin uninstall --host dsh
```

`DSH_PROFILE` defaults to `web`; `DSH_HOME` defaults to `~/.dsh`. Set `MODEL_LIST_PLUGIN_DSH_BUNDLE` to an absolute local package path to override sibling `dsh/` or the GitHub fallback. See `sources.dsh.writer`, `writerBasis`, `runtime`, `lastPass`, `lastPassError` and `paths.dshStatus` in status. The profile switch in **Plugins** must also be on. A failed target returns an error without rolling back successful clients.

`DSH_PROFILE` 默认 `web`，`DSH_HOME` 默认 `~/.dsh`。可用 `MODEL_LIST_PLUGIN_DSH_BUNDLE` 指定本地包绝对路径，优先于随附的 `dsh/` 和 GitHub 来源。状态中的 `sources.dsh.writer`、`lastPass`、`lastPassError` 和 `paths.dshStatus` 显示写入方、上轮结果及状态文件位置。**插件**页也必须启用该包。某个目标失败会报错，但不回滚其他已成功的客户端。
