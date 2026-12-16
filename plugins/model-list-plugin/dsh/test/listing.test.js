import { readFileSync } from 'node:fs'
import assert from 'node:assert/strict'
import test from 'node:test'
import {
  LISTABLE_PROTOCOLS, effortsFromListing, inputFromListing, isChatEntry, isSyncable,
  levelsFromListing, listingUrl, mapRoute, mergeLadder, parseListing, planSync,
  resolveOptions, routeIds, sameJson,
} from '../lib/index.js'

const rootPackage = JSON.parse(readFileSync(new URL('../../../../package.json', import.meta.url), 'utf8'))
const bundlePackage = JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8'))

test('repository-root install spec delegates to the DSH bundle', () => {
  assert.equal(rootPackage.name, bundlePackage.name)
  assert.equal(rootPackage.version, bundlePackage.version)
  assert.equal(rootPackage.engines.dsh, bundlePackage.engines.dsh)
  assert.equal(rootPackage['dsh'].bundle.patch, 'plugins/model-list-plugin/dsh/cordis.patch.yml')
  assert.equal(rootPackage.main, 'plugins/model-list-plugin/dsh/lib/index.js')
  assert.equal(rootPackage.exports['.'], './plugins/model-list-plugin/dsh/lib/index.js')
  assert.equal(rootPackage.exports['./locale/*.json'], './plugins/model-list-plugin/dsh/locale/*.json')
  assert.equal(rootPackage.exports['./icon'], './plugins/model-list-plugin/dsh/icon.svg')
  assert.equal(rootPackage['dsh'].engines.dsh, bundlePackage['dsh'].engines.dsh)
  assert.ok(rootPackage.files.includes('plugins/model-list-plugin/dsh/lib/'))
  assert.ok(rootPackage.files.includes('plugins/model-list-plugin/dsh/cordis.patch.yml'))
  assert.ok(rootPackage.files.includes('plugins/model-list-plugin/dsh/locale/'))
  assert.ok(rootPackage.files.includes('plugins/model-list-plugin/dsh/icon.svg'))
})

const baseURL = 'https://gateway.example/v1'
const profile = { baseURL }
const rows = (...data) => parseListing({ data })

test('parseListing prefers data, even when empty, and skips unusable ids', () => {
  const raw = { id: 'route/id', context_window: 8192 }
  const models = { other: {} }
  assert.deepEqual(parseListing({ data: [null, {}, { id: '' }, { id: 1 }, raw], models }), [
    { id: 'route/id', raw },
  ])
  assert.deepEqual(parseListing({ data: [], models }), [])
})

test('parseListing uses map keys as request ids, falling back to the nested id', () => {
  const aliased = { id: 'internal', name: 'Alias' }
  const fallback = { id: 'fallback' }
  const models = { public: aliased, '': fallback, empty: null, array: [], scalar: 'x' }
  assert.deepEqual(parseListing({ models }), [
    { id: 'public', raw: aliased }, { id: 'fallback', raw: fallback },
  ])
  assert.deepEqual(parseListing({ models: { '': {} } }), [])
})

test('parseListing rejects replies without a data array or models map', () => {
  for (const body of [null, {}, { data: {} }, { models: [] }, { models: null }, { models: 1 }]) {
    assert.throws(() => parseListing(body), /data.*models/)
  }
})

test('listingUrl normalizes trailing slashes and adds /v1 only for Anthropic', () => {
  const root = 'https://gateway.example/proxy'
  assert.equal(listingUrl({ baseURL: root }), `${root}/models`)
  for (const api of ['openai-completions', 'openai-responses']) {
    assert.equal(listingUrl({ api, baseURL: `${root}/v1///` }), `${root}/v1/models`)
  }
  for (const suffix of ['', '/', '/v1', '/v1//']) {
    assert.equal(listingUrl({ api: 'anthropic-messages', baseURL: root + suffix }), `${root}/v1/models?limit=1000`)
  }
  for (const value of [null, {}, { baseURL: '///' }, { baseURL, api: 'unsupported' }]) {
    assert.equal(listingUrl(value), undefined)
  }
})

test('routeIds intersects provider and protocol allowlists with listable routes', () => {
  const providers = {
    defaultApi: profile, responses: { baseURL, api: 'openai-responses' },
    anthropic: { baseURL, api: 'anthropic-messages' }, unknown: { baseURL, api: 'other' },
    noEndpoint: {}, invalid: null,
  }
  const defaults = resolveOptions()
  assert.deepEqual(routeIds(providers, defaults), ['defaultApi', 'responses', 'anthropic'])
  assert.deepEqual(routeIds(undefined, defaults), [])
  assert.deepEqual(resolveOptions({ protocol: [] }).protocol, LISTABLE_PROTOCOLS)
  const options = resolveOptions({
    providers: ['anthropic', 'defaultApi', 'unknown', 'missing'],
    protocol: ['openai-completions', 'openai-responses', 'other'],
  })
  assert.equal(isSyncable(providers.unknown, options), false)
  assert.equal(isSyncable(providers.anthropic, options), false)
  assert.deepEqual(routeIds(providers, options), ['defaultApi'])
})

test('isChatEntry honors conversation and mode, not a media type alone', () => {
  assert.equal(isChatEntry({ type: 'image' }), true)
  assert.equal(isChatEntry({ mode: 'chat', conversation: false }), false)
  assert.equal(isChatEntry({ mode: 'image', type: 'image' }), false)
  assert.equal(isChatEntry({ mode: 'embedding', conversation: true }), false)
  assert.equal(isChatEntry({ mode: 'chat' }), true)
})

test('levelsFromListing returns unique accepted levels in escalation order', () => {
  const raw = { supported_efforts: ['max', 'high', 'off', null, 'medium', 'xhigh', 'low', 'high', 'unknown', 'minimal'] }
  const levels = ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max']
  assert.deepEqual(levelsFromListing(raw), levels)
  assert.deepEqual(levelsFromListing(raw, false), levels.slice(1))
  assert.deepEqual(levelsFromListing({ supported_efforts: ['high'] }), ['high'])
})

test('effortsFromListing maps explicit off to null and omits unsupported levels', () => {
  const raw = { supported_efforts: ['high', 'off', 'bogus', 'low', 'high'] }
  assert.deepEqual(effortsFromListing(raw), { off: null, low: 'low', high: 'high' })
  assert.deepEqual(effortsFromListing(raw, false), { low: 'low', high: 'high' })
  assert.deepEqual(effortsFromListing({ supported_efforts: ['off'] }), { off: null })
  assert.equal(effortsFromListing({ supported_efforts: ['off'] }, false), undefined)
  for (const supported_efforts of [undefined, 'high', [], [null, 'bogus']]) {
    assert.equal(levelsFromListing({ supported_efforts }), undefined)
    assert.equal(effortsFromListing({ supported_efforts }), undefined)
  }
})

test('mergeLadder replaces retired levels but keeps an existing mapping when nothing is listed', () => {
  const previous = { low: 'custom', max: 'maximum' }
  assert.deepEqual(mergeLadder(['off', 'low', 'medium'], previous), { off: null, low: 'low', medium: 'medium' })
  assert.deepEqual(mergeLadder(undefined, previous), previous)
  assert.equal(mergeLadder(undefined, undefined), undefined)
})

test('inputFromListing accepts all three spellings in priority order and normalizes modalities', () => {
  const raw = { input: ['image'], input_modalities: ['text'] }
  assert.deepEqual(inputFromListing({ ...raw, modalities: { input: ['image', 'audio', 'image', 'text'] } }), ['text', 'image'])
  assert.deepEqual(inputFromListing(raw), ['text'])
  assert.deepEqual(inputFromListing({ input: ['image'] }), ['image'])
  for (const input of [undefined, 'text', [], ['audio', 'video']]) assert.equal(inputFromListing({ input }), undefined)
})

test('mapRoute keeps the first chat row per id in listing order and drops retired rows', () => {
  const listing = rows(
    { id: 'a', mode: 'embedding' }, { id: 'b', type: 'image' }, { id: 'c', conversation: false },
    { id: 'a', mode: 'chat', display_name: 'First' }, { id: 'a', name: 'Duplicate' },
  )
  assert.deepEqual(mapRoute(profile, listing, [{ id: 'old' }], resolveOptions()), [
    { id: 'b', input: ['text', 'image'] }, { id: 'a', name: 'First', input: ['text', 'image'] },
  ])
})

test('mapRoute updates advertised fields without losing custom settings or editing the old row', () => {
  const retained = { name: 'Local name', compat: { supportsStore: false }, extra: { tag: 'mine' }, enabled: false }
  const old = Object.freeze({
    ...retained, id: 'a', contextWindow: 8192, maxTokens: 512, input: ['text'], reasoningEfforts: { max: 'maximum' },
  })
  const listing = rows({
    id: 'a', name: 'Remote name', context_window: 128000, max_output_tokens: 4096, input_modalities: ['image'],
    supported_efforts: ['off', 'low'], compat: {}, extra: 'remote',
  })
  assert.deepEqual(mapRoute(profile, listing, [old], resolveOptions({ includeOffLevel: false })), [{
    ...retained, id: 'a', contextWindow: 128000, maxTokens: 4096, input: ['image'], reasoningEfforts: { low: 'low' },
  }])
})

test('mapRoute falls back to stored metadata, then configured input, without invented limits or efforts', () => {
  const old = { id: 'a', contextWindow: 8192, maxTokens: 512, input: ['image'], reasoningEfforts: { low: 'custom' } }
  const listing = rows(
    { id: 'a', context_window: -1, max_output_tokens: 1.5, input: ['audio'], supported_efforts: ['bogus'] },
    { id: 'b', name: 'Preferred', display_name: 'Secondary', max_tokens: '512', context_length: 0 },
    { id: 'c' },
  )
  const options = resolveOptions({ newModelInput: ['text'] })
  assert.deepEqual(mapRoute(profile, listing, [old, { id: 'b', input: [] }], options), [
    old, { id: 'b', name: 'Preferred', input: ['text'] }, { id: 'c', input: ['text'] },
  ])
})

test('mapRoute uses the first positive integer across context and output aliases', () => {
  const cases = [
    { context_window: 8192, contextWindow: 1, max_output_tokens: 512, maxOutputTokens: 1 },
    { context_window: 0, contextWindow: 8192, max_output_tokens: -2, maxOutputTokens: 512 },
    { max_input_tokens: 8192, max_tokens: 512 },
    { context_length: 8192, maxTokens: 512 },
    { limit: { context: 8192, output: 512 } },
    { context_window: '8192', limit: { context: 8192 }, top_provider: { max_completion_tokens: 512 } },
  ]
  for (const raw of cases) {
    const [model] = mapRoute(profile, rows({ id: 'a', ...raw }), undefined, resolveOptions())
    assert.equal(model.contextWindow, 8192)
    assert.equal(model.maxTokens, 512)
  }
})

test('sameJson ignores nested key order but distinguishes array order, types and missing keys', () => {
  assert.equal(sameJson({ a: [{ x: 1, y: 2 }], b: null }, { b: null, a: [{ y: 2, x: 1 }] }), true)
  assert.equal(sameJson(['text', 'image'], ['image', 'text']), false)
  assert.equal(sameJson({ n: 1 }, { n: '1' }), false)
  assert.equal(sameJson({ off: null }, {}), false)
})

test('planSync only writes changed model lists and skips failed or unselected routes', () => {
  const providers = {
    updated: { baseURL, models: [{ id: 'retired' }, { id: 'kept', input: ['text'] }] },
    stable: { baseURL, models: [{ input: ['text'], id: 'same' }] },
    failed: { baseURL, models: [{ id: 'untouched' }] }, excluded: profile,
  }
  const listings = new Map([
    ['updated', rows({ id: 'kept', context_window: 8192 }, { id: 'new' })],
    ['stable', rows({ id: 'same' })], ['excluded', rows({ id: 'ignored' })],
  ])
  const options = resolveOptions({ providers: ['updated', 'stable', 'failed'] })
  const value = [{ id: 'kept', input: ['text'], contextWindow: 8192 }, { id: 'new', input: ['text', 'image'] }]
  assert.deepEqual(planSync(providers, listings, options), {
    ops: [{ op: 'set', path: ['providers', 'updated', 'models'], value }],
    report: [
      { providerId: 'updated', total: 2, added: ['new'], removed: ['retired'], changed: true },
      { providerId: 'stable', total: 1, added: [], removed: [], changed: false },
    ],
  })
  assert.deepEqual(planSync({ ...providers, updated: { baseURL, models: value } }, listings, options).ops, [])
})

test('planSync with replace false appends unlisted models after the listing in their old order', () => {
  const first = { id: 'first', extra: 1 }
  const last = { id: 'last', name: 'Local' }
  const providers = { route: { baseURL, models: [first, { id: 'kept', input: ['text'] }, last] } }
  const listings = new Map([['route', rows({ id: 'new' }, { id: 'kept', input: ['image'] })]])
  const value = [{ id: 'new', input: ['text', 'image'] }, { id: 'kept', input: ['image'] }, first, last]
  assert.deepEqual(planSync(providers, listings, resolveOptions({ replace: false })), {
    ops: [{ op: 'set', path: ['providers', 'route', 'models'], value }],
    report: [{ providerId: 'route', total: 4, added: ['new'], removed: [], changed: true }],
  })
})
