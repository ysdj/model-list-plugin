import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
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
    const child = spawn(executable, args, { stdio: ["ignore", "ignore", "pipe"] });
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
function runCommand(args: string[]): Promise<{ code: number | null; output: string }> {
  return new Promise((done) => {
    const child = spawn(executable, args, { stdio: ["ignore", "pipe", "pipe"] });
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

  pi.on("session_start", async (_event, ctx) => {
    // A session's provider is what the projection should own; the binary reads
    // the same variable, and passing it along keeps a start inside a session
    // that named another provider from taking that provider over.
    if (process.env.PI_PROVIDER && ctx.model?.provider && ctx.model.provider !== process.env.PI_PROVIDER) {
      return;
    }
    await runHook(ctx, { startup: true }, lastError);
    // pi reads models.json when it lists models, so a list written after the
    // picker was built is what the next /model shows.  Refresh when the binary
    // says the file changed, which is the same file the registry reloads.
    await ctx.modelRegistry.refresh().catch(() => undefined);
  });

  pi.on("before_agent_start", async (_event, ctx) => {
    const interval = Number(process.env.MODEL_LIST_PLUGIN_PI_INTERVAL ?? defaultIntervalSeconds);
    if (!Number.isFinite(interval) || interval < 0) return;
    // The binary owns the interval and its persisted timestamp; this hook only
    // has to run often enough that the binary can decide.  A zero interval
    // means "every prompt" and is left to the binary's own clock.
    await runHook(ctx, {}, lastError);
  });

  pi.registerCommand("model-list-plugin", {
    description: "Show the pi model-list-plugin status, or sync now",
    handler: async (args, ctx) => {
      const action = args.trim().split(/\s+/)[0] || "status";
      if (action === "status") {
        const { output } = await runCommand(["status", "--host", "pi"]);
        ctx.ui.notify(modelCount(output), "info");
        return;
      }
      if (action === "sync") {
        // enable syncs and records the target, which is what a user asking for
        // a sync wants to keep; `sync --force` alone would leave the hook to
        // enable it on the next session start anyway.
        const { code, output } = await runCommand(["enable", "--host", "pi"]);
        if (code !== 0) {
          ctx.ui.notify(`model-list-plugin: ${output.trim().split("\n").slice(-1)[0]}`, "warning");
          return;
        }
        await ctx.modelRegistry.refresh().catch(() => undefined);
        ctx.ui.notify(`synced: ${modelCount(output)}`, "info");
        return;
      }
      if (action === "disable" || action === "enable") {
        const { output } = await runCommand([action, "--host", "pi"]);
        ctx.ui.notify(`${action}: ${modelCount(output)}`, "info");
        return;
      }
      ctx.ui.notify("usage: /model-list-plugin [status|sync|enable|disable]", "info");
    },
  });
}