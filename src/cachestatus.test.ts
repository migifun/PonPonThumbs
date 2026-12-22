// Run: npm test   (node --experimental-strip-types --test)
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { CacheStatusStore, type CacheStatus } from './cachestatus.ts'

/** A store whose backend answers only when told to, and whose timer runs by hand. */
function harness() {
  const calls: { paths: string[]; resolve: (r: CacheStatus[]) => void }[] = []
  const updates: string[][] = []
  let pending: (() => void) | null = null
  const store = new CacheStatusStore(
    (paths) => new Promise((resolve) => calls.push({ paths, resolve })),
    (paths) => updates.push(paths),
    (f) => {
      pending = f
    },
  )
  const tick = async () => {
    const f = pending
    pending = null
    f?.()
    await new Promise((r) => setTimeout(r, 0))
  }
  return { store, calls, updates, tick }
}

test('asks once per folder, in one batch', async () => {
  const h = harness()
  assert.equal(h.store.get('/a'), undefined)
  h.store.get('/a')
  h.store.get('/b')
  await h.tick()
  assert.deepEqual(h.calls.map((c) => c.paths), [['/a', '/b']])
  // While the answer is on its way, showing the marks again asks nothing more.
  h.store.get('/a')
  await h.tick()
  assert.equal(h.calls.length, 1)
  h.calls[0].resolve(['full', 'none'])
  await h.tick()
  assert.equal(h.store.get('/a'), 'full')
  assert.deepEqual(h.updates, [['/a', '/b']])
})

test('keeps showing the old mark while refreshing after a folder switch', async () => {
  const h = harness()
  h.store.get('/a')
  await h.tick()
  h.calls[0].resolve(['partial'])
  await h.tick()
  h.store.newRound()
  assert.equal(h.store.get('/a'), 'partial', 'no flicker')
  await h.tick()
  assert.equal(h.calls.length, 2)
  h.calls[1].resolve(['full'])
  await h.tick()
  assert.equal(h.store.get('/a'), 'full')
  await h.tick()
  assert.equal(h.calls.length, 2, 'fresh again: no more asking')
})

test('moving to another folder while an answer is on its way asks again', async () => {
  const h = harness()
  h.store.get('/a')
  await h.tick()
  h.store.newRound() // the user moved on before the answer came
  h.store.get('/a')
  await h.tick()
  assert.equal(h.calls.length, 2, 'asked again for the new round')
  h.calls[0].resolve(['partial'])
  h.calls[1].resolve(['full'])
  await h.tick()
  assert.equal(h.store.get('/a'), 'full')
  await h.tick()
  assert.equal(h.calls.length, 2)
})

test('a late answer does not overwrite a newer one', async () => {
  const h = harness()
  h.store.get('/a')
  await h.tick()
  h.store.refresh('/a') // status changed while the first answer is on its way
  await h.tick()
  assert.equal(h.calls.length, 2)
  h.calls[1].resolve(['full'])
  await h.tick()
  h.calls[0].resolve(['none']) // the older one arrives last
  await h.tick()
  assert.equal(h.store.get('/a'), 'full')
})

test('a failed request is retried when the mark is shown again', async () => {
  let asked = 0
  const store = new CacheStatusStore(
    () => {
      asked++
      return Promise.reject(new Error('x'))
    },
    () => {},
    (f) => f(),
  )
  store.get('/a')
  await new Promise((r) => setTimeout(r, 0))
  assert.equal(store.get('/a'), undefined)
  await new Promise((r) => setTimeout(r, 0))
  assert.equal(asked, 2)
})
