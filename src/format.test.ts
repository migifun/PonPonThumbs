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

// Instants are shown in this computer's time zone: pin one for the test.
process.env.TZ = 'Asia/Tokyo'
const { parseTaken, dateLabel } = await import('./format.ts')

test('capture times: wall clock is shown as recorded', () => {
  const l = dateLabel('2024-08-01 12:34:56', 0, false)
  assert.deepEqual(l, { short: '2024/08/01 12:34', long: '2024/08/01 (木) 12:34:56', kind: 'taken' })
  // The weekday does not depend on the time zone either.
  process.env.TZ = 'America/Los_Angeles'
  assert.equal(dateLabel('2024-08-01 00:10:00', 0, false).long, '2024/08/01 (木) 00:10:00')
  process.env.TZ = 'Asia/Tokyo'
})

test('capture times: instants are shown in local time', () => {
  // 2024-08-01 03:34:56 UTC = 12:34:56 in Tokyo
  assert.equal(dateLabel('@1722483296', null, false).long, '2024/08/01 (木) 12:34:56')
  process.env.TZ = 'UTC'
  assert.equal(dateLabel('@1722483296', null, false).short, '2024/08/01 03:34')
  process.env.TZ = 'Asia/Tokyo'
})

test('no capture time: the file date, marked as such', () => {
  const mtime = Date.UTC(2023, 11, 31, 15, 0, 0) // 2024-01-01 00:00 in Tokyo
  const l = dateLabel('', mtime, false)
  assert.equal(l.kind, 'file')
  assert.equal(l.short, 'ファイル 2024/01/01')
  // Not looked at yet: wait rather than show the file date and change later.
  assert.equal(dateLabel(null, mtime, true).kind, 'wait')
  // Not read (could not be): not "no record" either.
  assert.equal(dateLabel(null, mtime, false).kind, 'unknown')
  assert.equal(dateLabel(null, mtime, false).long.includes('記録なし'), false)
  assert.equal(dateLabel('', null, false).short, '日付なし')
})

test('bad values are not dates', () => {
  assert.equal(parseTaken('garbage'), null)
  assert.equal(parseTaken('@x'), null)
  assert.equal(parseTaken(''), null)
  assert.equal(parseTaken(null), null)
})
