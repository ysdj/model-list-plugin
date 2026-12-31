import { spawn } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import type { ExtensionAPI, ExtensionContext } from '@earendil-works/pi-coding-agent'

const binary = process.platform === 'win32' ? 'model-list-plugin.exe' : 'model-list-plugin'
const executable = fileURLToPath(new URL('../../bin/' + binary, import.meta.url))

type Reply = { modelCount?: number, lastErrorByHost?: { pi?: string }, changed?: boolean }

function run(ctx: ExtensionContext, action: string, ...flags: string[]): Promise<Reply> {
  const provider = ctx.model?.provider
  return new Promise((resolve, reject) => {
    const child = spawn(executable, [action, '--host', 'pi', ...flags], {
      env: provider ? { ...process.env, PI_PROVIDER: provider } : process.env,
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    let stdout = '', stderr = ''
    child.stdout.setEncoding('utf8').on('data', chunk => { stdout += chunk })
    child.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk })
    child.on('error', reject)
    child.on('close', code => {
      if (code !== 0) return reject(new Error(stderr.trim() || 'model-list-plugin failed'))
      try { resolve(stdout ? JSON.parse(stdout) : {}) } catch (error) { reject(error) }
    })
  })
}

export default function (pi: ExtensionAPI) {
  let lastError = ''
  async function refresh(ctx: ExtensionContext) {
    await ctx.modelRegistry.refresh({ allowNetwork: false })
    const current = ctx.model
    if (!current) return
    const next = ctx.modelRegistry.find(current.provider, current.id)
    if (!next) return
    const fields = ['contextWindow', 'maxTokens', 'reasoning', 'input', 'thinkingLevelMap', 'compat'] as const
    if (fields.every(key => JSON.stringify(next[key]) === JSON.stringify(current[key]))) return
    const level = ctx.thinkingLevel
    if (await pi.setModel(next) && level && pi.getThinkingLevel() !== level) pi.setThinkingLevel(level)
  }

  async function invoke(ctx: ExtensionContext, action: string, startup = false) {
    try {
      const hook = action === 'hook'
      const flags = hook ? ['--report', ...(startup ? ['--startup'] : [])] : []
      const result = await run(ctx, action === 'sync' ? 'enable' : action, ...flags)
      if (startup || (hook ? result.changed : action !== 'status')) await refresh(ctx)
      const error = result.lastErrorByHost?.pi
      if (error) throw new Error(error)
      lastError = ''
      if (!hook) ctx.ui.notify(action + ': ' + (result.modelCount ?? 0) + ' models', 'info')
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      if (action !== 'hook' || message !== lastError) ctx.ui.notify(message, 'warning')
      lastError = message
    }
  }

  pi.on('session_start', async (_event, ctx) => invoke(ctx, 'hook', true))
  pi.on('before_agent_start', async (_event, ctx) => invoke(ctx, 'hook'))
  pi.registerCommand('model-list-plugin', {
    description: 'Show model list status or synchronize the current provider',
    handler: async (args, ctx) => {
      const action = args.trim().split(/\s+/)[0] || 'status'
      if (!['status', 'sync', 'enable', 'disable'].includes(action)) {
        ctx.ui.notify('usage: /model-list-plugin [status|sync|enable|disable]', 'info')
        return
      }
      await invoke(ctx, action)
    },
  })
}
