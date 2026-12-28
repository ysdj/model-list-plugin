// Cordis owns the Settings revision, timers, credentials and network I/O.
import { readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'
import { invoke } from './dsh_core.cjs'

export const name = 'model-list-sync'
const TARGET_NS = 'llm-pi-ai'
const MIN_FETCH_INTERVAL_MS = 60_000

function core(method, ...args) {
  try {
    return JSON.parse(invoke(method, JSON.stringify(args))) ?? undefined
  } catch (error) {
    if (typeof error === 'string') throw new Error(error)
    throw error
  }
}

export const LISTABLE_PROTOCOLS = core('protocols')
export const resolveOptions = (config = {}) => core('options', config)
export const listingUrl = (profile) => core('url', profile)
export const parseListing = (body) => core('parse', body)
export const isChatEntry = (raw) => core('chat', raw)
export const levelsFromListing = (raw, includeOff = true) => core('levels', raw, includeOff)
export const mergeLadder = (listed, previous) => core('ladder', listed, previous)
export const effortsFromListing = (raw, includeOff = true) => mergeLadder(levelsFromListing(raw, includeOff))
export const inputFromListing = (raw) => core('input', raw)
export const sameJson = (a, b) => core('equal', a, b)
export const mapRoute = (_profile, rows, previous, options) => core('map', rows, previous, options)
export const isSyncable = (profile, options) => core('eligible', profile, options)
export const routeIds = (providers, options) => core('routes', providers, options)
export const planSync = (providers, listings, options) => core('plan', providers, Object.fromEntries(listings), options)

/** Read one scalar entry of the managed credential document's `refs:` block. */
export function readStoredRef(home, name, dir = join(home, '.dsh')) {
  let text
  try {
    text = readFileSync(join(dir, '.credentials.yaml'), 'utf8')
  } catch {
    return undefined
  }
  let inRefs = false
  for (const line of text.split(/\r?\n/)) {
    if (/^refs:\s*$/.test(line)) {
      inRefs = true
      continue
    }
    if (inRefs && /^[^\s#]/.test(line)) break
    if (!inRefs) continue
    const match = line.match(/^ {2,}([A-Za-z_][A-Za-z0-9_]*):\s*(.+?)\s*$/)
    if (match === null || match[1] !== name) continue
    let value = match[2]
    if ((value.startsWith('"') && value.endsWith('"')) || (value.startsWith("'") && value.endsWith("'"))) value = value.slice(1, -1)
    return value.length === 0 ? undefined : value
  }
  return undefined
}

class ListingError extends Error {}

/** Read one route's listing. @throws when the endpoint refuses, fails, or lists nothing usable. */
export async function fetchListing(profile, key, options) {
  const url = listingUrl(profile)
  const api = profile.api ?? 'openai-completions'
  const headers = new Headers({ accept: 'application/json' })
  if (api === 'anthropic-messages') {
    headers.set('anthropic-version', '2023-06-01')
    if (key !== undefined) headers.set('x-api-key', key)
  } else if (key !== undefined) headers.set('authorization', `Bearer ${key}`)
  const response = await fetch(url, { headers, redirect: 'error', signal: AbortSignal.timeout(options.timeoutMs) })
  if (!response.ok) throw new ListingError(`answered ${response.status}`)
  const rows = parseListing(await response.json())
  if (rows.length === 0) throw new ListingError('listed no models')
  return { url, rows }
}

// The optional CLI writes only this command file. Absence means standalone mode.
function readControl(path) {
  try {
    const value = JSON.parse(readFileSync(path, 'utf8'))
    if (typeof value?.enabled === 'boolean') return value
  } catch (error) {
    if (error.code === 'ENOENT') return { enabled: true }
  }
  return { enabled: false } // Unreadable or malformed: fail closed.
}

export function apply(ctx, config = {}) {
  const options = resolveOptions(config)
  if (options.enabled === false) return
  const home = homedir()
  const dshHome = process.env.DSH_HOME || join(home, '.dsh')
  const profile = process.env.DSH_PROFILE || 'web'
  const dir = profile === 'web' ? dshHome : join(dshHome, 'profiles', profile)
  const statusPath = join(dir, 'model-list-sync.json')
  const controlPath = join(dir, 'model-list-sync.control.json')
  let settings, hmr, pending, running, handled
  let disposed = false
  let lastFetchAt = 0

  // Timer callbacks inherit apply's AsyncLocalStorage transaction. Exit before
  // creating timers or mutating Settings; never replay a callback that threw.
  const outside = (fn) => {
    let entered = false
    try {
      const store = hmr?.executing ?? ctx.get('hmr')?.executing
      if (typeof store?.exit === 'function') return store.exit(() => {
        entered = true
        return fn()
      })
    } catch (error) {
      if (entered) throw error
    }
    return fn()
  }

  const writeStatus = (record) => {
    const tmp = `${statusPath}.${process.pid}.tmp`
    try {
      const result = { plugin: name, writer: 'dsh-model-list-sync', profile, at: new Date().toISOString(), ...record }
      writeFileSync(tmp, JSON.stringify(result, null, 2) + '\n', { mode: 0o600 })
      renameSync(tmp, statusPath)
    } catch {
      try { rmSync(tmp, { force: true }) } catch { /* Reporting is best effort. */ }
    }
  }

  const resolveKey = async (route) => {
    const ref = route.apiKeyEnv
    if (typeof ref !== 'string' || !ref) return undefined
    try {
      const hit = await ctx.get('credentials')?.resolve(ref)
      if (hit?.value) return hit.value
    } catch { /* Try the configured reference locally. */ }
    return process.env[ref] || readStoredRef(home, ref, dshHome)
  }

  const pass = async (service, requestAt) => {
    const descriptor = service.describe({ redactSecrets: false }).find((row) => row.ns === TARGET_NS)
    const providers = descriptor?.user?.providers
    if (!providers || typeof providers !== 'object' || Array.isArray(providers)) {
      writeStatus({ requestAt, skipped: 'llm-pi-ai carries no providers section' })
      return
    }
    const ids = routeIds(providers, options)
    if (!ids.length) {
      if (requestAt) writeStatus({ requestAt, skipped: 'no eligible routes' })
      return
    }
    lastFetchAt = Date.now()
    const listings = new Map()
    const failures = []
    await Promise.all(ids.map(async (id) => {
      const route = providers[id]
      try {
        const { rows } = await fetchListing(route, await resolveKey(route), options)
        listings.set(id, rows)
      } catch (error) {
        const reason = error instanceof ListingError ? error.message : error?.name === 'TimeoutError' ? 'timeout' : 'listing failed'
        failures.push(`${id}: ${reason}`)
      }
    }))
    // A reload, pause or cancelled request during a fetch invalidates the plan.
    const control = readControl(controlPath)
    if (disposed || settings !== service || !control.enabled || (requestAt && control.requestedAt !== requestAt)) return
    const { ops, report, suspect = [] } = planSync(providers, listings, options)
    const result = { requestAt, changed: false, routes: report, failures }
    if (suspect.length) {
      result.suspect = suspect
      ctx.logger.warn('model-list-sync: large drop on %s; kept all lists', result.suspect.join(', '))
    } else if (ops.length) {
      try {
        // The revision guard keeps edits made during the fetch, including name and compat.
        await outside(() => service.mutate(TARGET_NS, ops, descriptor.revision))
        result.changed = true
        ctx.logger.info('model-list-sync: synced %s', report.map((r) => `${r.providerId}: ${r.total}`).join(', '))
      } catch {
        result.error = 'settings write failed or configuration changed'
        ctx.logger.warn('model-list-sync: %s', result.error)
      }
    }
    if (failures.length) ctx.logger.warn('model-list-sync: kept previous models (%s)', failures.join('; '))
    if (!disposed) writeStatus(result)
  }

  const sync = (force = false) => {
    if (disposed || !settings || running) return running
    const control = readControl(controlPath)
    if (!control.enabled) return
    const stamp = control.requestedAt
    const age = Date.now() - Date.parse(stamp)
    const requestAt = stamp !== handled && age >= 0 && age < 30_000 ? stamp : undefined
    if (!force && !requestAt && Date.now() - lastFetchAt < MIN_FETCH_INTERVAL_MS) return
    handled = stamp
    running = pass(settings, requestAt).catch(() => {
      if (disposed) return
      writeStatus({ requestAt, changed: false, error: 'settings read or planning failed' })
      ctx.logger.warn('model-list-sync: settings read or planning failed')
    }).finally(() => { running = undefined })
    return running
  }

  const schedule = (delay = 800, force = false) => {
    if (disposed) return
    clearTimeout(pending)
    pending = outside(() => setTimeout(() => { void sync(force) }, delay))
  }
  ctx.inject(['hmr'], (hctx) => { hmr = hctx.hmr })
  ctx.inject(['settings'], (sctx) => {
    settings = sctx.settings
    schedule(500)
    return () => { settings = undefined }
  })
  ctx.on('settings/document-updated', (ns) => {
    if (ns === TARGET_NS) schedule()
  })
  ctx.inject(['timer'], (tctx) => {
    const minutes = Number(options.intervalMinutes)
    if (Number.isFinite(minutes) && minutes > 0) {
      outside(() => tctx.interval(() => schedule(0, true), Math.round(minutes * 60_000)))
    }
    // Accept one explicit request even if the periodic pass is off.
    outside(() => tctx.interval(() => {
      const { enabled, requestedAt } = readControl(controlPath)
      if (enabled && requestedAt && requestedAt !== handled && !running) schedule(0, true)
    }, 1_000))
  })
  ctx.effect(() => () => {
    disposed = true
    clearTimeout(pending)
  }, 'model-list-sync: pending pass')
}
