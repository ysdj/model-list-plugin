import { spawn } from "node:child_process";
import { existsSync, statSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

/**
 * The plugin's own executable, shipped beside the marketplace manifests.  The
 * pi package sits in `pi/`, so the binary is two directories up and one into
 * `bin`; a checkout that has not been built yet still names the path so the
 * failure says what to build instead of saying the binary is missing.
 */
const here = dirname(fileURLToPath(import.meta.url));
const pluginRoot = resolve(here, "..", "..");
const executable = join(pluginRoot, "bin", process.platform === "win32" ? "model-list-plugin.exe" : "model-list-plugin");

const defaultIntervalSeconds = 60;

type SyncOptions = { force?: boolean; startup?: boolean };

type ActiveModel = NonNullable<ExtensionContext["model"]>;

function expandHome(path: string): string {
  if (path === "~") return homedir();
  if (path.startsWith("~/") || path.startsWith("~\\")) return join(homedir(), path.slice(2));
  return path;
}

/** The models.json this session's provider entry lives in. */
function modelsPath(): string {
  if (process.env.MODEL_LIST_PLUGIN_PI_MODELS) return expandHome(process.env.MODEL_LIST_PLUGIN_PI_MODELS);
  const agentDir = process.env.PI_CODING_AGENT_DIR
    ? expandHome(process.env.PI_CODING_AGENT_DIR)
    : join(homedir(), ".pi", "agent");
  return join(agentDir, "models.json");
}

/** A cheap change marker for the file the binary may have rewritten. */
function fileStamp(path: string): string {
  try {
    const info = statSync(path);
    return `${info.mtimeMs}:${info.size}`;
  } catch {
    return "";
  }
}

/**
 * pi exposes PI_PROVIDER to commands run through its shell tool, not to the
 * pi process or to a hook this extension spawns.  The session's current model
 * is therefore the only reliable source for the provider the projection owns;
 * without it the binary falls back to the first provider with a baseUrl, which
 * is not necessarily the provider this session is using.
 */
function hookEnv(ctx: ExtensionContext): NodeJS.ProcessEnv {
  const provider = ctx.model?.provider ?? process.env.PI_PROVIDER;
  return provider ? { ...process.env, PI_PROVIDER: provider } : process.env;
}

function sameModel(a: ActiveModel, b: ActiveModel): boolean {
  return (
    a.contextWindow === b.contextWindow &&
    a.maxTokens === b.maxTokens &&
    a.reasoning === b.reasoning &&
    JSON.stringify(a.input ?? null) === JSON.stringify(b.input ?? null) &&
    JSON.stringify(a.thinkingLevelMap ?? null) === JSON.stringify(b.thinkingLevelMap ?? null)
  );
}

/**
 * Run one hook pass.  The binary is silent on success and prints a JSON status
 * only for the commands a user asks for, so hook output is not echoed into the
 * session; a failure is reported once per distinct message, because a hook runs
 * on every prompt and repeating the same warning turns into noise.
 */
async function runHook(ctx: ExtensionContext, options: SyncOptions, lastError: { message: string }): Promise<void> {
  const notify = (message: string, type: "info" | "warning") => ctx.ui.notify(message, type);
  if (!existsSync(executable)) {
    const message = `model-list-plugin is not built: ${executable}`;
    if (lastError.message !== message) {
      lastError.message = message;
      notify(message, "warning");
    }
    return;
  }
  const args = ["hook", "--host", "pi"];
  if (options.force) args.push("--force");
  if (options.startup) args.push("--startup");
  const result = await new Promise<{ code: number | null; stderr: string }>((done) => {
    const child = spawn(executable, args, { stdio: ["ignore", "ignore", "pipe"], env: hookEnv(ctx) });
    let stderr = "";
    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (chunk: string) => {
      stderr += chunk;
    });
    child.on("error", (error) => done({ code: -1, stderr: error.message }));
    child.on("close", (code) => done({ code, stderr }));
  });
  const message = result.code === 0 ? "" : result.stderr.trim().split("\n").slice(-1)[0] || "sync failed";
  if (message && message !== lastError.message) {
    lastError.message = message;
    notify(`model-list-plugin: ${message}`, "warning");
  } else if (!message) {
    lastError.message = "";
  }
}

/** Run a user command and show the JSON status it prints. */
function runCommand(args: string[], env: NodeJS.ProcessEnv): Promise<{ code: number | null; output: string }> {
  return new Promise((done) => {
    const child = spawn(executable, args, { stdio: ["ignore", "pipe", "pipe"], env });
    let output = "";
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => {
      output += chunk;
    });
    child.stderr.on("data", (chunk: string) => {
      output += chunk;
    });
    child.on("error", (error) => done({ code: -1, output: error.message }));
    child.on("close", (code) => done({ code, output }));
  });
}

function modelCount(output: string): string {
  try {
    const status = JSON.parse(output) as { modelCount?: number; lastErrorByHost?: Record<string, string> };
    const count = status.modelCount ?? 0;
    const failure = status.lastErrorByHost?.pi;
    return failure ? `${count} models, last error: ${failure}` : `${count} models`;
  } catch {
    return output.trim().split("\n").slice(-1)[0] ?? "";
  }
}

export default function (pi: ExtensionAPI) {
  // The hook answers "has this session's target been turned on yet?" by
  // writing the plugin config on its first run, the same way the Codex and
  // Claude hooks do.  Keeping the decision on this side means a fresh install
  // starts syncing without a separate enable step.
  const lastError = { message: "" };

  // Refreshing the registry reloads models.json, but the session keeps the
  // Model object it started with, including its old contextWindow.  Rebind the
  // active model so the footer and /model show the window the file now states.
  async function refreshModels(ctx: ExtensionContext): Promise<void> {
    await ctx.modelRegistry.refresh({ allowNetwork: false }).catch(() => undefined);
    const current = ctx.model;
    if (!current) return;
    const refreshed = ctx.modelRegistry.find(current.provider, current.id);
    if (!refreshed || sameModel(current, refreshed)) return;
    const level = ctx.thinkingLevel;
    try {
      const selected = await pi.setModel(refreshed);
      // Selecting the same model to refresh its metadata must not silently
      // reset a thinking level the user chose by hand.
      if (selected && level && pi.getThinkingLevel() !== level) pi.setThinkingLevel(level);
    } catch {
      // An older pi may lack this API, and a provider without configured auth
      // cannot be selected; the refreshed registry still serves new sessions.
    }
  }

  pi.on("session_start", async (_event, ctx) => {
    await runHook(ctx, { startup: true }, lastError);
    await refreshModels(ctx);
  });

  pi.on("before_agent_start", async (_event, ctx) => {
    const interval = Number(process.env.MODEL_LIST_PLUGIN_PI_INTERVAL ?? defaultIntervalSeconds);
    if (!Number.isFinite(interval) || interval < 0) return;
    // The binary owns the interval and its persisted timestamp; this hook only
    // has to run often enough that the binary can decide.  A zero interval
    // means "every prompt" and is left to the binary's own clock.
    const path = modelsPath();
    const before = fileStamp(path);
    await runHook(ctx, {}, lastError);
    if (fileStamp(path) !== before) await refreshModels(ctx);
  });

  pi.registerCommand("model-list-plugin", {
    description: "Show the pi model-list-plugin status, or sync now",
    handler: async (args, ctx) => {
      const action = args.trim().split(/\s+/)[0] || "status";
      const env = hookEnv(ctx);
      if (action === "status") {
        const { output } = await runCommand(["status", "--host", "pi"], env);
        ctx.ui.notify(modelCount(output), "info");
        return;
      }
      if (action === "sync") {
        // enable syncs and records the target, which is what a user asking for
        // a sync wants to keep; `sync --force` alone would leave the hook to
        // enable it on the next session start anyway.
        const { code, output } = await runCommand(["enable", "--host", "pi"], env);
        if (code !== 0) {
          ctx.ui.notify(`model-list-plugin: ${output.trim().split("\n").slice(-1)[0]}`, "warning");
          return;
        }
        await refreshModels(ctx);
        ctx.ui.notify(`synced: ${modelCount(output)}`, "info");
        return;
      }
      if (action === "disable" || action === "enable") {
        const { output } = await runCommand([action, "--host", "pi"], env);
        await refreshModels(ctx);
        ctx.ui.notify(`${action}: ${modelCount(output)}`, "info");
        return;
      }
      ctx.ui.notify("usage: /model-list-plugin [status|sync|enable|disable]", "info");
    },
  });
}