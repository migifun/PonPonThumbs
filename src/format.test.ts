// Run: npm test
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { formatDuration } from './format.ts'

test('video durations', () => {
  assert.equal(formatDuration(0), '0:00')
  assert.equal(formatDuration(2600), '0:03')
  assert.equal(formatDuration(83500), '1:24')
  assert.equal(formatDuration(3725000), '1:02:05')
})
