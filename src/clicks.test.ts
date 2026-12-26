// Run: npm test
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { ClickPairs } from './clicks.ts'

test('a double click on one photo opens it', () => {
  const c = new ClickPairs()
  c.click('a.jpg')
  c.click('a.jpg')
  assert.equal(c.opens('a.jpg'), true)
})

test('double clicking a folder does not open what lands under the second click', () => {
  const c = new ClickPairs()
  c.click(null) // the folder tile; the folder opens...
  c.reset() // ...and its tiles replace the old ones
  c.click('b.jpg')
  assert.equal(c.opens('b.jpg'), false)
})

test('clicking another photo quickly (after scrolling) does not open it', () => {
  const c = new ClickPairs()
  c.click('a.jpg')
  c.click('b.jpg')
  assert.equal(c.opens('b.jpg'), false)
  assert.equal(c.opens('a.jpg'), false)
  // A real double click afterwards still works.
  c.click('b.jpg')
  assert.equal(c.opens('b.jpg'), true)
})
