import assert from 'node:assert/strict'
import childProcess from 'node:child_process'
import { EventEmitter } from 'node:events'
import { syncBuiltinESMExports } from 'node:module'
import { mock, test } from 'node:test'

let reply = {}
mock.method(childProcess, 'spawn', () => {
  const child = new EventEmitter()
  child.stdout = new EventEmitter()
  child.stderr = new EventEmitter()
  child.stdout.setEncoding = child.stderr.setEncoding = function () { return this }
  queueMicrotask(() => {
    child.stdout.emit('data', JSON.stringify(reply))
    child.emit('close', 0)
  })
  return child
})
syncBuiltinESMExports()

const { default: extension } = await import('../plugins/model-list-plugin/pi/extensions/model-list-plugin.ts')

for (const event of ['session_start', 'before_agent_start']) {
  test(`${event} refreshes compatibility changes and preserves thinking level`, async () => {
    const handlers = new Map()
    const current = { provider: 'yr', id: 'gpt-6.3-astra', contextWindow: 475000 }
    const next = { ...current, compat: { supportsMidConvoSystemMessages: true } }
    let thinking = 'high'
    let selected
    extension({
      on: (name, handler) => handlers.set(name, handler),
      registerCommand() {},
      async setModel(model) { selected = model; thinking = 'medium'; return true },
      getThinkingLevel: () => thinking,
      setThinkingLevel: level => { thinking = level },
    })
    reply = { changed: true }
    const ctx = {
      model: current, thinkingLevel: 'high',
      modelRegistry: {
        async refresh(options) { assert.deepEqual(options, { allowNetwork: false }) },
        find(provider, id) {
          assert.equal(provider, current.provider)
          assert.equal(id, current.id)
          return next
        },
      },
      ui: { notify(message) { assert.fail(message) } },
    }
    await handlers.get(event)({}, ctx)
    assert.equal(selected, next)
    assert.equal(thinking, 'high')
    selected = undefined
    ctx.model = { ...next, compat: { ...next.compat } }
    await handlers.get(event)({}, ctx)
    assert.equal(selected, undefined)
  })
}
