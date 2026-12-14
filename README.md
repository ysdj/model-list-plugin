# model-list-plugin

Synchronize a remote OpenAI-compatible or Anthropic-compatible model list and its available metadata into pi, Codex and Claude Code. The plugin works with Young Router or another compatible provider.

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

## Model source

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

Each model entry states what the endpoint published: `contextWindow` (scaled by `effective_context_window_percent` when the gateway states one), `maxTokens`, `input`, `inputLimits`, `cost`, and `thinkingLevelMap`. The thinking map is written key by key, because pi treats a missing key as its default and `null` as unsupported: a gateway reporting `low, high, max` gets exactly those three and no `medium`. Generators are dropped. Capabilities the gateway does not state are filled from the same public catalogs the window lookup uses, so a vision model is not left text-only and a reasoning model is not left without a ladder. For an `openai-completions` provider the projection also states `compat.supportsReasoningEffort`, because pi only detects that from public hostnames and would otherwise never send the effort. `anthropic-messages` providers get the subset of pi's ladder that API can carry.

Install the pi package and start a session. Its first hook enables the pi target and syncs; `/model-list-plugin [status|sync|enable|disable]` inspects or drives it, and a sync refreshes pi's model registry and rebinds the session's active model, so `/model` and the context meter show the new list and window in the same session. Hooks run on session start and prompt submission, with the same 60-second minimum interval as the other clients.

The plugin does not write `settings.json`, and it does not touch pi's built-in providers: an entry under a built-in id is the user's and is repaired only when a session runs on that id.

## Synchronization and updates

Hooks run on session start and prompt submission, with a default minimum interval of 60 seconds per agent. Changes are fetched on a later hook invocation. The host may require a new session to reload a changed catalog or plugin version.

The plugin asks the host plugin manager to check for and install updates once per day while hooks run, including when model synchronization is paused. If automatic updates were turned off in v0.2.0, update once through the host's plugin manager to resume updates. A failed model fetch keeps the previous projection and records the error against that client only. Disabling synchronization restores the previous Codex catalog pointer or Claude picker settings and preserves unrelated edits; on pi it restores the provider entry the first sync found, or removes an entry the plugin added, and leaves a list you edited afterwards alone.

## Development

```sh
go test ./...
claude plugin validate .
claude plugin validate plugins/model-list-plugin
```

Build with Go 1.24 or later. The marketplace includes the macOS universal and Windows x64 executables under `plugins/model-list-plugin/bin`; the pi package at `plugins/model-list-plugin/pi` runs that same executable.
