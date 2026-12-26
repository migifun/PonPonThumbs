import { test } from 'node:test'
import assert from 'node:assert/strict'
import { anchorAt, cellY, layoutParts, moveAcross, neighbor, partAt, partHeight, scrollForAnchor, type Geo, type Part } from './sections.ts'

const g: Geo = { cols: 4, rowH: 100, hdr: 30, pad: 10, emptyH: 34 }
const part = (path: string, files: number, dirs = 0, ready = true): Part => ({ path, files, dirs, ready })

test('heights: heading, rows, gap; placeholder; empty folder', () => {
  assert.equal(partHeight(part('a', 9), g), 30 + 300 + 10)
  assert.equal(partHeight(part('a', 8), g), 30 + 200 + 10)
  assert.equal(partHeight(part('a', 0, 0, false), g), 30 + 100 + 10)
  assert.equal(partHeight(part('a', 0), g), 30 + 34 + 10)
  assert.equal(partHeight(part('a', 3, 2), g), 30 + 200 + 10, 'subfolder tiles take cells')
})

test('layout and finding the part at a height', () => {
  const { tops, total } = layoutParts([part('a', 4), part('b', 5), part('c', 1)], g)
  assert.deepEqual(tops, [0, 140, 380])
  assert.equal(total, 520)
  assert.equal(partAt(tops, 0), 0)
  assert.equal(partAt(tops, 139), 0)
  assert.equal(partAt(tops, 140), 1)
  assert.equal(partAt(tops, 9999), 2)
  assert.equal(cellY(140, 5, g), 140 + 30 + 100)
})

test('a folder added above: the screen stays on the same photo', () => {
  const parts = [part('b', 20), part('c', 8)]
  const before = layoutParts(parts, g)
  const st = before.tops[0] + 30 + 250 // middle of b's 3rd row
  const a = anchorAt(parts, before.tops, g, st)!
  assert.deepEqual(a, { path: 'b', cell: 8, frac: 0.5, off: 280 })
  const more = [part('a', 37), ...parts]
  const after = layoutParts(more, g)
  assert.equal(scrollForAnchor(a, more, after.tops, g), after.tops[1] + 30 + 250)
  // ...also when it is read and grows later
  more[0] = part('a', 3)
  const again = layoutParts(more, g)
  assert.equal(scrollForAnchor(a, more, again.tops, g)! - again.tops[1], 280)
})

test('columns change: the same photo stays at the top', () => {
  const parts = [part('a', 10), part('b', 40)]
  const l4 = layoutParts(parts, g)
  const a = anchorAt(parts, l4.tops, g, l4.tops[1] + 30 + 500)! // b row 5 = photo 20
  assert.equal(a.cell, 20)
  const g5 = { ...g, cols: 5, rowH: 80 }
  const l5 = layoutParts(parts, g5)
  assert.equal(scrollForAnchor(a, parts, l5.tops, g5), l5.tops[1] + 30 + 4 * 80) // photo 20 = row 4
})

test('anchor on a heading or a placeholder keeps its offset', () => {
  const parts = [part('a', 4), part('b', 0, 0, false)]
  const l = layoutParts(parts, g)
  const a = anchorAt(parts, l.tops, g, l.tops[1] + 12)!
  assert.deepEqual(a, { path: 'b', cell: null, frac: 0, off: 12 })
  parts[1] = part('b', 30)
  const l2 = layoutParts(parts, g)
  assert.equal(scrollForAnchor(a, parts, l2.tops, g), l2.tops[1] + 12)
  assert.equal(scrollForAnchor({ ...a, path: 'gone' }, parts, l2.tops, g), null)
})

test('arrow keys across folders', () => {
  // a: 1 subfolder + 6 photos (cells 0..6, rows of 4); b: 5 photos; c: not read yet
  const parts = [part('a', 6, 1), part('b', 5), part('c', 0, 0, false)]
  const mv = (pt: number, f: number, k: string) => moveAcross(parts, { part: pt, file: f }, k, 4)
  assert.deepEqual(mv(0, 5, 'ArrowRight'), { part: 1, file: 0 }, 'last photo -> next folder')
  assert.deepEqual(mv(1, 0, 'ArrowLeft'), { part: 0, file: 5 }, 'first photo -> previous folder')
  assert.deepEqual(mv(0, 0, 'ArrowLeft'), null)
  assert.deepEqual(mv(0, 1, 'ArrowDown'), { part: 0, file: 5 }, 'cell 2 -> cell 6')
  assert.deepEqual(mv(0, 2, 'ArrowDown'), { part: 0, file: 5 }, 'cell 3 -> shorter last row: last photo')
  assert.deepEqual(mv(0, 4, 'ArrowDown'), { part: 1, file: 1 }, 'last row, column 1 -> next folder column 1')
  assert.deepEqual(mv(1, 1, 'ArrowUp'), { part: 0, file: 4 }, 'first row, column 1 -> previous folder last row column 1')
  assert.deepEqual(mv(1, 3, 'ArrowUp'), { part: 0, file: 5 }, 'column 3 -> nearest in the shorter last row')
  assert.deepEqual(mv(0, 3, 'ArrowUp'), null, 'a subfolder tile above: stays')
  assert.deepEqual(mv(1, 4, 'ArrowDown'), null, 'next folder not read yet: stays')
  assert.deepEqual(mv(1, 4, 'ArrowRight'), null)
  // Folders without photos are passed over.
  const gap = [part('a', 2), part('e', 0), part('b', 3)]
  assert.deepEqual(moveAcross(gap, { part: 0, file: 1 }, 'ArrowRight', 4), { part: 2, file: 0 })
  assert.deepEqual(moveAcross(gap, { part: 2, file: 0 }, 'ArrowUp', 4), { part: 0, file: 0 })
})

test('neighbors are the siblings in folder-list order', () => {
  const sib = ['/p/2024-01', '/p/2024-02', '/p/2024-03']
  assert.equal(neighbor(sib, '/p/2024-02', 1), '/p/2024-03')
  assert.equal(neighbor(sib, '/p/2024-02', -1), '/p/2024-01')
  assert.equal(neighbor(sib, '/p/2024-03', 1), null)
  assert.equal(neighbor(null, '/p/x', 1), null)
  assert.equal(neighbor(sib, '/q', 1), null)
})
