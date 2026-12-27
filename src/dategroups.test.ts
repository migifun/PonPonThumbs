import { test } from 'node:test'
import assert from 'node:assert/strict'
import { groupByDate, groupTitle, settled, type Dated } from './dategroups.ts'

const at = (y: number, m: number, d: number) => new Date(y, m - 1, d, 12).getTime()
const f = (name: string, taken: string | null, mtime: number | null = at(2030, 1, 1), state = 1) => ({ name, taken, mtime, state })
const names = (l: { name: string }[]) => l.map((x) => x.name).join()

test('by day: one heading per day, oldest first, folder order under it', () => {
  const list = [f('a', '2024-08-02 09:00:00'), f('b', '2024-08-01 23:59:59'), f('c', '2024-08-02 08:00:00'), f('d', '2024-08-01 00:00:00'), f('e', '2023-12-31 10:00:00')]
  const r = groupByDate(list, 'day', false)
  assert.equal(names(r.files), 'e,b,d,a,c')
  assert.deepEqual(r.groups.map((g) => [g.title, g.n]), [['2023年12月31日（日）', 1], ['2024年8月1日（木）', 2], ['2024年8月2日（金）', 2]])
  assert.equal(names(list), 'a,b,c,d,e', 'the list given is not changed')
})

test('by month', () => {
  const r = groupByDate([f('a', '2024-10-02 09:00:00'), f('b', '2024-09-30 09:00:00'), f('c', '2024-10-31 09:00:00')], 'month', false)
  assert.deepEqual(r.groups.map((g) => [g.key, g.title, g.n]), [['2024-09', '2024年9月', 1], ['2024-10', '2024年10月', 2]])
})

test('the same date as shown under the photo: capture date, else the file\'s', () => {
  const r = groupByDate([f('recorded', '2024-08-01 12:00:00', at(2025, 5, 5)), f('none', '', at(2025, 5, 5)), f('nothing', '', null)], 'day', false)
  assert.deepEqual(r.groups.map((g) => g.title), ['2024年8月1日（木）', '2025年5月5日（月）', '日付が分からないもの'])
})

test('dates still being read: last, not under a wrong date', () => {
  const wait: Dated[] = [f('new', null, at(2024, 1, 1), 0), f('old cache', null, at(2024, 1, 1), 1)]
  assert.deepEqual(wait.map((x) => settled(x, false)), [false, false])
  // Looked up and still missing: could not be read. One without a thumbnail yet may still come.
  assert.deepEqual(wait.map((x) => settled(x, true)), [false, true])
  const r = groupByDate([...(wait as ReturnType<typeof f>[]), f('a', '2024-08-01 12:00:00')], 'day', false)
  assert.equal(names(r.files), 'a,new,old cache')
  assert.equal(r.groups[1].title, '日付を読んでいます…')
  assert.equal(groupTitle(groupByDate([wait[1]], 'day', true).groups[0].key), '日付が分からないもの')
})
