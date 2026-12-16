/**
 * The bundle is the sole writer of llm-pi-ai provider models. The Go CLI
 * installs it and requests one pass; it never projects models or edits YAML.
 * Failed routes keep their lists; a suspicious drop vetoes the whole batch.
 */
import { readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'

export const name = 'model-list-sync'

/** The settings namespace whose provider routes are synchronized. */
const TARGET_NS = 'llm-pi-ai'

/** Protocols that expose a readable model listing. */
export const LISTABLE_PROTOCOLS = ['openai-completions', 'openai-responses', 'anthropic-messages']

/** pi-ai's accepted thinking levels, in escalation order. */
const LEVELS = ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max']

/** pi-ai's accepted request modalities. */
const MODALITIES = ['text', 'image']

/** Debounce settings feedback, not explicit requests or the interval. */
const MIN_FETCH_INTERVAL_MS = 60_000

const DEFAULTS = {
  enabled: true,
  providers: [],
  protocol: LISTABLE_PROTOCOLS,
  replace: true,
  intervalMinutes: 30,
  timeoutMs: 20_000,
  includeOffLevel: true,
  newModelInput: ['text', 'image'],
}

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

/**
 * One route's listing URL. OpenAI protocols list at `{baseURL}/models`;
 * Anthropic lists at `{root}/v1/models` where the root drops one trailing
 * `/v1` (gateway documentation publishes both spellings of the same root).
 */
export function listingUrl(profile) {
  const base = String(profile?.baseURL ?? '').replace(/\/+$/, '')
  if (base.length === 0) return undefined
  const api = profile?.api ?? 'openai-completions'
  if (!LISTABLE_PROTOCOLS.includes(api)) return undefined
  if (api !== 'anthropic-messages') return `${base}/models`
  return `${base.endsWith('/v1') ? base.slice(0, -3) : base}/v1/models?limit=1000`
}

// Only controlled messages reach diagnostics, never URLs, headers, response
// bodies, credential-service exceptions or Settings validation payloads.
class ListingError extends Error {
  constructor(url, reason) {
    super(`${url} ${reason}`)
    this.reason = reason
  }
}

/** A positive integer field of a listing entry, or `undefined`. */
function positive(...candidates) {
  for (const candidate of candidates) {
    if (typeof candidate === 'number' && Number.isInteger(candidate) && candidate > 0) return candidate
  }
  return undefined
}

/** A non-empty string field of a listing entry, or `undefined`. */
function text(...candidates) {
  for (const candidate of candidates) {
    if (typeof candidate === 'string' && candidate.length > 0) return candidate
  }
  return undefined
}

/**
 * The listing entries of one reply, as `{ id, raw }`.
 *
 * The standard `data` array wins over an enriched `models` map, whose property
 * key is the request-facing id. Rows without a usable id are skipped rather
 * than failing the whole read.
 */
export function parseListing(body) {
  const data = body?.data
  if (Array.isArray(data)) {
    return data.map((raw) => ({ id: text(raw?.id), raw })).filter((row) => row.id !== undefined)
  }
  const models = body?.models
  if (models === null || typeof models !== 'object' || Array.isArray(models)) throw new Error('listing has neither a "data" array nor a "models" object')
  return Object.entries(models)
    .filter(([, raw]) => raw !== null && typeof raw === 'object' && !Array.isArray(raw))
    .map(([key, raw]) => ({ id: text(key, raw?.id), raw }))
    .filter((row) => row.id !== undefined)
}

/** Whether one listing entry can serve a chat request. */
export function isChatEntry(raw) {
  if (raw?.conversation === false) return false
  const mode = raw?.mode
  if (typeof mode === 'string' && mode.length > 0 && mode !== 'chat') return false
  // A media type alone is not a signal that this route stopped serving a model.
  return true
}

/** An identity ladder: each level sends its own name, `off` sends nothing. */
function ladder(levels) {
  const dict = {}
  for (const level of LEVELS) if (levels.includes(level)) dict[level] = level === 'off' ? null : level
  return dict
}

/** The reasoning levels a listing declares, in escalation order. */
export function levelsFromListing(raw, includeOff = true) {
  const values = Array.isArray(raw?.supported_efforts) ? raw.supported_efforts : undefined
  if (values === undefined) return undefined
  const offered = new Set()
  for (const value of values) if (typeof value === 'string' && LEVELS.includes(value)) offered.add(value)
  const usable = LEVELS.filter((level) => offered.has(level) && (includeOff || level !== 'off'))
  return usable.length === 0 ? undefined : usable
}

/** The reasoning ladder a listing declares, as a pi-ai `reasoningEfforts` dict. */
export function effortsFromListing(raw, includeOff = true) {
  const usable = levelsFromListing(raw, includeOff)
  return usable === undefined ? undefined : ladder(usable)
}

/**
 * The ladder one model should carry.
 *
 * The listing wins: it is the gateway's own answer to "which levels do you
 * accept", so a level it retires is dropped and a level it adds appears on the
 * next pass. Only when the listing says nothing does the row's existing ladder
 * stay, because a hand-written entry is better than a model with no way to
 * think.
 */
export function mergeLadder(listed, previous) {
  if (listed === undefined) return previous
  return ladder(listed)
}

/** The input modalities a listing declares, filtered to what pi-ai accepts. */
export function inputFromListing(raw) {
  const declared = raw?.modalities?.input ?? raw?.input_modalities ?? raw?.input
  if (!Array.isArray(declared)) return undefined
  const usable = MODALITIES.filter((modality) => declared.includes(modality))
  return usable.length === 0 ? undefined : usable
}

/** Structural equality for JSON-shaped values: key order does not matter. */
export function sameJson(a, b) {
  return stable(a) === stable(b)
}

function stable(value) {
  if (Array.isArray(value)) return `[${value.map((item) => stable(item)).join(',')}]`
  if (value !== null && typeof value === 'object') {
    return `{${Object.keys(value).sort().map((key) => `${JSON.stringify(key)}:${stable(value[key])}`).join(',')}}`
  }
  return JSON.stringify(value)
}

/**
 * Map one route's listing onto its full `models` array.
 * @param profile - the provider profile from the settings document.
 * @param rows - `{ id, raw }` rows in endpoint order.
 * @param previous - the models currently configured for this route.
 * @param options - plugin options.
 * @returns the models array to store.
 */
export function mapRoute(profile, rows, previous, options) {
  const byId = new Map()
  for (const model of Array.isArray(previous) ? previous : []) {
    if (model !== null && typeof model === 'object' && typeof model.id === 'string') byId.set(model.id, model)
  }
  const seen = new Set()
  const next = []
  for (const { id, raw } of rows) {
    if (seen.has(id) || !isChatEntry(raw)) continue
    seen.add(id)
    const old = byId.get(id)
    const entry = old === undefined ? { id } : { ...old, id }
    const displayName = text(old?.name, raw?.name, raw?.display_name)
    if (displayName !== undefined) entry.name = displayName
    const contextWindow = positive(raw?.context_window, raw?.contextWindow, raw?.max_input_tokens, raw?.context_length, raw?.limit?.context, old?.contextWindow)
    if (contextWindow !== undefined) entry.contextWindow = contextWindow
    const maxTokens = positive(raw?.max_output_tokens, raw?.maxOutputTokens, raw?.max_tokens, raw?.maxTokens, raw?.limit?.output, raw?.top_provider?.max_completion_tokens, old?.maxTokens)
    if (maxTokens !== undefined) entry.maxTokens = maxTokens
    entry.input = inputFromListing(raw) ?? (Array.isArray(old?.input) && old.input.length > 0 ? [...old.input] : undefined) ?? [...options.newModelInput]
    const efforts = mergeLadder(levelsFromListing(raw, options.includeOffLevel), old?.reasoningEfforts)
    // DSH rejects ladders with no level beyond off.
    if (efforts !== undefined) entry.reasoningEfforts = efforts && Object.keys(efforts).every((key) => key === 'off') ? false : efforts
    if (old?.compat !== undefined) entry.compat = old.compat
    next.push(entry)
  }
  if (options.replace === false) {
    for (const [id, old] of byId) if (!seen.has(id)) next.push(old)
  }
  return next
}

/** Whether a route should be read at all. */
export function isSyncable(profile, options) {
  if (profile === null || typeof profile !== 'object') return false
  const api = profile.api ?? 'openai-completions'
  if (!options.protocol.includes(api)) return false
  return listingUrl(profile) !== undefined
}

/** The route ids the plugin reads, honouring an explicit allowlist. */
export function routeIds(providers, options) {
  const entries = Object.entries(providers ?? {}).filter(([, profile]) => isSyncable(profile, options))
  const ids = entries.map(([id]) => id)
  return options.providers.length === 0 ? ids : ids.filter((id) => options.providers.includes(id))
}

/**
 * Compute the settings ops that make every route equal to its listing.
 * @param providers - the raw `providers` dict from the settings document.
 * @param listings - `route → rows`, only for routes whose fetch succeeded.
 * @param options - plugin options.
 * @returns the path ops and a per-route report.
 */
export function planSync(providers, listings, options) {
  const ops = []
  const report = []
  for (const providerId of routeIds(providers, options)) {
    const rows = listings.get(providerId)
    if (rows === undefined) continue
    const profile = providers[providerId]
    const current = Array.isArray(profile.models) ? profile.models : []
    const next = mapRoute(profile, rows, current, options)
    const added = next.filter((model) => !current.some((old) => old?.id === model.id)).map((model) => model.id)
    const removed = options.replace === false ? [] : current.filter((model) => !next.some((item) => item.id === model?.id)).map((model) => model?.id)
    const changed = !sameJson(current, next)
    if (changed) ops.push({ op: 'set', path: ['providers', providerId, 'models'], value: next })
    report.push({ providerId, total: next.length, added, removed, changed })
  }
  return { ops, report }
}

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
  if (!response.ok) throw new ListingError(url, `answered ${response.status}`)
  const rows = parseListing(await response.json())
  if (rows.length === 0) throw new ListingError(url, 'listed no models')
  return { url, rows }
}

/** Build the effective options from the loader entry config. */
export function resolveOptions(config = {}) {
  const options = { ...DEFAULTS, ...config }
  options.providers = Array.isArray(config.providers) ? config.providers : []
  options.protocol = Array.isArray(config.protocol) && config.protocol.length > 0 ? config.protocol : [...LISTABLE_PROTOCOLS]
  return options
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
        const reason = error instanceof ListingError ? error.reason : error?.name === 'TimeoutError' ? 'timeout' : 'listing failed'
        failures.push(`${id}: ${reason}`)
      }
    }))
    // A reload, pause or cancelled request during a fetch invalidates the plan.
    const control = readControl(controlPath)
    if (disposed || settings !== service || !control.enabled || (requestAt && control.requestedAt !== requestAt)) return
    const { ops, report } = planSync(providers, listings, options)
    const result = { requestAt, changed: false, routes: report, failures }
    const suspect = report.filter((row) => row.total * 2 < (providers[row.providerId].models?.length ?? 0))
    if (suspect.length) {
      result.suspect = suspect.map((row) => row.providerId)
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
    // No Go daemon: accept one explicit request even if the periodic pass is off.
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
