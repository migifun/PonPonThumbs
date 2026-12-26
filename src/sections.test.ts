import { test } from 'node:test'
import assert from 'node:assert/strict'
import { anchorAt, blocksOf, blockTops, cellsBetween, cellY, colOf, layoutParts, moveAcross, nextPhotoFolder, partAt, partHeight, scrollForAnchor, type Geo, type Part } from './sections.ts'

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
  assert.equal(cellY(part('b', 5), 140, 5, g), 140 + 30 + 100)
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

/** A made-up library: folder -> [photos, subfolder names]. */
function library(def: Record<string, [number, string[]]>) {
  const reads: string[] = []
  const read = new Set<string>()
  const k = {
    kids: (p: string) => (read.has(p) && def[p] ? def[p][1].map((c) => `${p}/${c}`) : null),
    photos: (p: string) => (read.has(p) && def[p] ? def[p][0] : null),
  }
  /** walks like the app: reads what is needed (counted), until a folder with photos or the end */
  const next = (from: string, d: number, root = '/lib') => {
    for (;;) {
      const r = nextPhotoFolder(from, d, root, k)
      if (!r || 'path' in r) return r?.path ?? null
      reads.push(r.need)
      read.add(r.need)
    }
  }
  const walk = (from: string, d: number, root = '/lib') => {
    const out: string[] = []
    for (let p: string | null = from; (p = next(p, d, root)); ) out.push(p.slice(root.length + 1))
    return out
  }
  return { reads, read, walk, next }
}

test('order: the folder list with every folder opened, folders without photos passed over', () => {
  const empties = Array.from({ length: 100 }, (_, i) => `empty-${String(i).padStart(3, '0')}`)
  const def: Record<string, [number, string[]]> = {
    '/lib': [0, ['2023', '2023-trip', '2024', 'deep', ...empties, 'zz-last']],
    '/lib/2023': [0, ['day-a']],
    '/lib/2023/day-a': [10, []],
    '/lib/2023-trip': [15, []], // a photo folder next to the years
    '/lib/2024': [5, ['day-b', 'day-c']], // photos right in the year
    '/lib/2024/day-b': [10, []],
    '/lib/2024/day-c': [10, []],
    '/lib/deep': [0, ['a']],
    '/lib/deep/a': [0, ['b']],
    '/lib/deep/a/b': [0, ['c']],
    '/lib/deep/a/b/c': [6, []],
    '/lib/zz-last': [8, []],
  }
  for (const e of empties) def[`/lib/${e}`] = [0, []]
  const lib = library(def)
  for (const p of ['/lib', '/lib/2023', '/lib/2023/day-a']) lib.read.add(p) // (the folder opened and the list above it)
  assert.deepEqual(lib.walk('/lib/2023/day-a', 1), ['2023-trip', '2024', '2024/day-b', '2024/day-c', 'deep/a/b/c', 'zz-last'])
  // Each folder on the way read once: 2023-trip, 2024, day-b, day-c, deep, a, b, c, the 100 empty ones, zz-last.
  assert.equal(lib.reads.length, 109)
  assert.equal(new Set(lib.reads).size, lib.reads.length, 'nothing read twice')
  // Back up: the same order the other way, nothing read again.
  const before = lib.reads.length
  assert.deepEqual(lib.walk('/lib/zz-last', -1), ['deep/a/b/c', '2024/day-c', '2024/day-b', '2024', '2023-trip', '2023/day-a'])
  assert.equal(lib.reads.length, before)
  // Never outside the folder at the top of the list.
  assert.equal(lib.next('/lib/2024/day-b', 1, '/lib/2024'), '/lib/2024/day-c')
  assert.equal(lib.next('/lib/2024/day-c', 1, '/lib/2024'), null)
  assert.equal(lib.next('/lib/2024/day-b', -1, '/lib/2024'), '/lib/2024', 'the top folder itself has photos')
  assert.equal(lib.next('/lib/2024', -1, '/lib/2024'), null)
})

test('order: going up from a folder not read yet reads only what is on the way', () => {
  const lib = library({
    '/lib': [0, ['2023', '2024']],
    '/lib/2023': [0, ['12-30', '12-31']],
    '/lib/2023/12-30': [3, []],
    '/lib/2023/12-31': [3, []],
    '/lib/2024': [0, ['01-01']],
    '/lib/2024/01-01': [3, []],
  })
  for (const p of ['/lib', '/lib/2024', '/lib/2024/01-01']) lib.read.add(p)
  assert.equal(lib.next('/lib/2024/01-01', -1), '/lib/2023/12-31')
  assert.deepEqual(lib.reads, ['/lib/2023', '/lib/2023/12-31'])
  assert.equal(lib.next('/lib/2024/01-01', 1), null)
})

test('screen on a folder not read yet: it keeps to the folder below', () => {
  // Scrolling up into c (not read yet, one placeholder row) above d.
  const parts = [part('c', 0, 0, false), part('d', 30)]
  const before = layoutParts(parts, g)
  const st = before.tops[0] + 60 // in c's placeholder
  const a = anchorAt(parts, before.tops, g, st)!
  assert.equal(a.path, 'd')
  // c is read: 100 photos (25 rows). The screen shows c's last rows, just above d.
  parts[0] = part('c', 100)
  const after = layoutParts(parts, g)
  const y = scrollForAnchor(a, parts, after.tops, g)!
  assert.equal(after.tops[1] - y, before.tops[1] - st, 'same distance to d as before')
  assert.ok(y > after.tops[0] + 30 + 20 * 100, 'near the end of c, not its first photo')
})

// Headings by month or day inside a folder.
const days: Part = { path: 'd', dirs: 0, files: 11, ready: true, groups: [5, 2, 4] }

test('date headings: each starts a row of its own', () => {
  assert.deepEqual(blocksOf(days), [{ from: 0, n: 5 }, { from: 5, n: 2 }, { from: 7, n: 4 }])
  // 5 photos: 2 rows; 2 and 4: 1 row each
  assert.deepEqual(blockTops(days, g), [0, 240, 380])
  assert.equal(partHeight(days, g), 520)
  assert.equal(cellY(days, 1000, 5, g), 1000 + 240 + 30, 'the next day does not share the row')
  assert.deepEqual([4, 5, 6, 7].map((c) => colOf(days, c, g)), [0, 0, 1, 0])
  // Subfolder tiles of the folder opened: under the folder's own heading.
  assert.deepEqual(blocksOf({ ...days, dirs: 2 }).map((b) => b.from), [0, 2, 7, 9])
  assert.deepEqual(blocksOf({ ...days, files: 0, groups: [] }), [{ from: 0, n: 0 }])
})

test('date headings: the cells on screen', () => {
  assert.deepEqual(cellsBetween(days, g, 140, 300), [[4, 4], [5, 6]])
  assert.deepEqual(cellsBetween(days, g, 0, 5000), [[0, 4], [5, 6], [7, 10]])
  assert.deepEqual(cellsBetween(part('a', 9), g, 0, 50), [[0, 3]])
})

test('date headings: the screen stays where it was', () => {
  const parts = [part('a', 4), days]
  const { tops } = layoutParts(parts, g)
  for (const off of [5, 60, 170, 245, 300, 385, 450]) {
    const a = anchorAt(parts, tops, g, tops[1] + off)!
    assert.equal(scrollForAnchor(a, parts, tops, g), tops[1] + off, `at ${off}`)
    const more = [part('x', 30), ...parts]
    const l = layoutParts(more, g)
    assert.equal(scrollForAnchor(a, more, l.tops, g), l.tops[2] + off, `at ${off}, a folder added above`)
  }
})

test('date headings: arrow keys go on under the next heading', () => {
  const parts = [part('a', 4), days, part('b', 3)]
  const mv = (pt: number, f: number, k: string) => moveAcross(parts, { part: pt, file: f }, k, 4)
  assert.deepEqual(mv(1, 1, 'ArrowDown'), { part: 1, file: 4 }, 'shorter last row')
  assert.deepEqual(mv(1, 4, 'ArrowDown'), { part: 1, file: 5 })
  assert.deepEqual(mv(1, 6, 'ArrowDown'), { part: 1, file: 8 }, 'same column')
  assert.deepEqual(mv(1, 10, 'ArrowDown'), { part: 2, file: 2 }, 'the next folder, nearest column')
  assert.deepEqual(mv(1, 8, 'ArrowUp'), { part: 1, file: 6 })
  assert.deepEqual(mv(1, 6, 'ArrowUp'), { part: 1, file: 4 })
  assert.deepEqual(mv(2, 1, 'ArrowUp'), { part: 1, file: 8 })
  assert.deepEqual(mv(1, 1, 'ArrowUp'), { part: 0, file: 1 })
  assert.deepEqual(mv(1, 4, 'ArrowRight'), { part: 1, file: 5 })
  assert.deepEqual(moveAcross([{ ...days, dirs: 1 }], { part: 0, file: 0 }, 'ArrowUp', 4), null, 'subfolder tiles above')
})
