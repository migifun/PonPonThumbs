import { test } from 'node:test'
import assert from 'node:assert/strict'
import { clampSide, previewHeight, scrollForAnchor, storedNumber } from './layout.ts'

test('left column stays between readable tree and usable list', () => {
  assert.equal(clampSide(400, 1200), 400)
  assert.equal(clampSide(100, 1200), 180, 'tree readable')
  assert.equal(clampSide(1000, 1200), 700, 'list keeps 500px')
  // Small window: the column may still be 200px, never less than the minimum.
  assert.equal(clampSide(400, 600), 200)
  assert.equal(clampSide(400, 300), 200)
  assert.equal(clampSide(150, 600), 180)
  // Made bigger again: the wanted width comes back.
  assert.equal(clampSide(400, 1400), 400)
})

test('the photo at the top stays at the top when the columns change', () => {
  // Item 40 was at the top (8 columns, row 5); with 5 columns it is in row 8.
  assert.equal(scrollForAnchor(40, 0, 5, 100, 10), 810)
  assert.equal(scrollForAnchor(40, 0.5, 4, 100, 10), 1060)
  assert.equal(scrollForAnchor(0, 0, 3, 120, 10), 10)
})

test('the preview grows with the column, the tree keeps its minimum', () => {
  assert.equal(previewHeight(1, 260, 800), 260, 'as before at first')
  assert.equal(previewHeight(1, 500, 800), 500)
  assert.equal(previewHeight(1, 700, 800), 580, 'tree keeps its room')
  // Ratio chosen with the height line, kept when the width changes.
  assert.equal(previewHeight(0.5, 260, 800), 130)
  assert.equal(previewHeight(0.5, 600, 800), 300)
  // Small window, then big again: the same ratio gives the size back.
  assert.equal(previewHeight(1, 200, 400), 180)
  assert.equal(previewHeight(1, 200, 300), 90, 'never below the minimum')
  assert.equal(previewHeight(1, 500, 800), 500)
})

test('remembered numbers that cannot be used are ignored', () => {
  assert.equal(storedNumber('300'), 300)
  assert.equal(storedNumber('12.7'), 12.7)
  for (const s of [null, '', '-50', 'Infinity', 'abc', '0', 'NaN']) assert.equal(storedNumber(s), null, String(s))
})
