import test from 'node:test'
import assert from 'node:assert/strict'
import { AsyncLocalStorage } from 'node:async_hooks'
import { mkdtempSync, readFileSync, rmSync, writeFileSync, existsSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { apply, fetchListing, mapRoute, resolveOptions } from '../lib/index.js'

const route = (models = []) => ({ baseURL: 'https://fixture.invalid/v1', models })
const data = (...ids) => Response.json({ data: ids.map((id) => ({ id })) })

function harness(t, providers, config = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'dsh-sync-'))
  const previous = { DSH_PROFILE: process.env.DSH_PROFILE, DSH_HOME: process.env.DSH_HOME }
  process.env.DSH_HOME = dir
  process.env.DSH_PROFILE = 'web'
  const status = join(dir, 'model-list-sync.json')
  const control = join(dir, 'model-list-sync.control.json')
  const executing = new AsyncLocalStorage()
  const calls = [], logs = [], intervals = new Map(), events = new Map(), pending = new Map()
  const write = (...args) => logs.push(args)
  const settings = {
    describe: () => [{ ns: 'llm-pi-ai', user: { providers }, revision: 4 }],
    mutate: async (...args) => { calls.push([executing.getStore(), ...args]) },
  }
  let cleanup = () => {}
  const ctx = {
    get: (key) => key === 'hmr' ? { executing } : undefined,
    on: (key, fn) => events.set(key, fn),
    effect: (fn) => { cleanup = fn() },
    logger: { info: write, warn: write },
    inject: ([key], fn) => fn({ [key]: key === 'settings' ? settings : ctx.get(key), interval(fn, delay) {
      assert.equal(executing.getStore(), undefined)
      intervals.set(delay, fn)
    } }),
  }
  t.mock.method(globalThis, 'setTimeout', (fn, delay) => {
    assert.equal(executing.getStore(), undefined)
    pending.set(fn, delay)
    return fn
  })
  t.mock.method(globalThis, 'clearTimeout', (fn) => pending.delete(fn))
  const request = t.mock.method(globalThis, 'fetch', async () => data('new'))
  t.after(() => {
    cleanup()
    for (const [key, value] of Object.entries(previous)) {
      if (value === undefined) delete process.env[key]
      else process.env[key] = value
    }
    rmSync(dir, { recursive: true, force: true })
  })
  executing.run(true, () => apply(ctx, config))
  const tick = async (delay) => {
    assert.deepEqual([...pending.values()], [delay])
    const [fn] = pending.keys()
    pending.delete(fn)
    executing.run(true, fn)
    await new Promise((resolve) => setImmediate(resolve))
  }
  return { settings, calls, request, events, intervals, pending, tick, logs, control, cleanup,
    report: () => existsSync(status) ? JSON.parse(readFileSync(status, 'utf8')) : undefined }
}

test('mount, revision-checked write outside HMR, feedback throttle and forced interval', async (t) => {
  const h = harness(t, { one: route() })
  await h.tick(500)
  assert.equal(h.report().changed, true)
  assert.deepEqual(h.calls, [[undefined, 'llm-pi-ai', [{ op: 'set', path: ['providers', 'one', 'models'], value: [{ id: 'new', input: ['text', 'image'] }] }], 4]])
  const last = h.report()
  const update = h.events.get('settings/document-updated')
  update('other')
  assert.equal(h.pending.size, 0)
  update('llm-pi-ai')
  update('llm-pi-ai')
  await h.tick(800)
  assert.deepEqual(h.report(), last)
  assert.equal(h.request.mock.callCount(), 1)
  h.intervals.get(1_800_000)()
  await h.tick(0)
  assert.equal(h.request.mock.callCount(), 2)
})

test('a failed route is preserved while another syncs; logs do not echo exceptions', async (t) => {
  const h = harness(t, { broken: route([{ id: 'keep' }]), ok: route() })
  h.request.mock.mockImplementationOnce(async () => { throw new Error('do-not-print') })
  await h.tick(500)
  assert.equal(h.report().failures.length, 1)
  assert.equal(JSON.stringify([h.logs, h.report()]).includes('do-not-print'), false)
  assert.deepEqual(h.calls[0][2].map((op) => op.path[1]), ['ok'])
})

test('less than half vetoes the batch; exactly half is allowed', async (t) => {
  const models = ['a','b','c'].map((id) => ({ id }))
  const h = harness(t, { short: route(models), ok: route() })
  await h.tick(500)
  assert.deepEqual(h.report().suspect, ['short'])
  assert.equal(h.calls.length, 0)
  models.pop()
  h.intervals.get(1_800_000)()
  await h.tick(0)
  assert.equal(h.calls[0][2].length, 2)
})

test('disabled config registers nothing', (t) => {
  const h = harness(t, {}, { enabled: false })
  assert.equal(h.intervals.size + h.pending.size + h.events.size, 0)
})

test('CLI pause, one-shot acknowledgement, and disposal during an in-flight read', async (t) => {
  const h = harness(t, { one: route() }, { intervalMinutes: 0 })
  writeFileSync(h.control, JSON.stringify({ enabled: false }))
  await h.tick(500)
  assert.equal(h.request.mock.callCount(), 0)
  const requestedAt = new Date().toISOString()
  writeFileSync(h.control, JSON.stringify({ enabled: true, requestedAt }))
  h.intervals.get(1_000)()
  await h.tick(0)
  assert.equal(h.report().requestAt, requestedAt)
  h.intervals.get(1_000)()
  assert.equal(h.pending.size, 0)
  h.request.mock.mockImplementationOnce(async () => { h.cleanup(); return data('later') })
  writeFileSync(h.control, JSON.stringify({ enabled: true, requestedAt: new Date(Date.now() - 300).toISOString() }))
  h.intervals.get(1_000)()
  await h.tick(0)
  assert.equal(h.calls.length, 1)
})

test('validation failures produce safe diagnostics and no retry', async (t) => {
  const h = harness(t, { one: route() })
  h.settings.mutate = () => { h.calls.push(1); throw new Error('do-not-print') }
  await h.tick(500)
  assert.equal(h.calls.length, 1)
  assert.equal(h.report().changed, false)
  assert.ok(h.report().error)
  assert.equal(JSON.stringify([h.logs, h.report()]).includes('do-not-print'), false)
})

test('protocol headers, redirect guard, rejected and empty replies', async (t) => {
  const options = resolveOptions()
  const mock = t.mock.method(globalThis, 'fetch', async () => data('a'))
  for (const api of options.protocol) {
    const anthropic = api === 'anthropic-messages'
    const key = crypto.randomUUID()
    await fetchListing({ ...route(), api }, key, options)
    const [, request] = mock.mock.calls.at(-1).arguments
    assert.equal(request.redirect, 'error')
    assert.equal(request.headers.get('accept'), 'application/json')
    assert.ok(request.headers.get('authorization') === (anthropic ? null : `Bearer ${key}`))
    assert.ok(request.headers.get('x-api-key') === (anthropic ? key : null))
    assert.equal(request.headers.get('anthropic-version'), anthropic ? '2023-06-01' : null)
  }
  mock.mock.mockImplementationOnce(async () => new Response(null, { status: 503 }))
  await assert.rejects(fetchListing(route(), undefined, options), /answered 503/)
  mock.mock.mockImplementationOnce(async () => data())
  await assert.rejects(fetchListing(route(), undefined, options), /listed no models/)
  assert.equal(mapRoute({}, [{ id: 'a', raw: { supported_efforts: ['off'] } }], [], options)[0].reasoningEfforts, false)
})
