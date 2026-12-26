// Folders shown one after another in the photo list (see DESIGN.md "続くスクロール").
// Geometry and order only, kept apart from main.ts so they can be tested.

import { isUnder, parentOf } from './paths.ts'

/** What the geometry needs to know about one folder's part of the list. */
export type Part = {
  path: string
  /** subfolder tiles first, then the photos */
  dirs: number
  files: number
  /** contents known (else a one-row placeholder: being read, or could not be) */
  ready: boolean
}

export type Geo = { cols: number; rowH: number; hdr: number; pad: number; emptyH: number }

export function cellsOf(p: Part): number {
  return p.dirs + p.files
}

/** Height of a folder's part: heading, then its rows (or one placeholder line), then a gap. */
export function partHeight(p: Part, g: Geo): number {
  const n = cellsOf(p)
  const body = !p.ready ? g.rowH : n ? Math.ceil(n / g.cols) * g.rowH : g.emptyH
  return g.hdr + body + g.pad
}

/** Top of each part, and the height of all. */
export function layoutParts(parts: Part[], g: Geo): { tops: number[]; heights: number[]; total: number } {
  const tops: number[] = []
  const heights: number[] = []
  let y = 0
  for (const p of parts) {
    tops.push(y)
    const h = partHeight(p, g)
    heights.push(h)
    y += h
  }
  return { tops, heights, total: y }
}

/** Index of the part at height `y` (the last one for anything below). */
export function partAt(tops: number[], y: number): number {
  let lo = 0
  let hi = tops.length - 1
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1
    if (tops[mid] <= y) lo = mid
    else hi = mid - 1
  }
  return Math.max(0, lo)
}

/** Top of the row holding `cell` in a part starting at `top`. */
export function cellY(top: number, cell: number, g: Geo): number {
  return top + g.hdr + Math.floor(cell / g.cols) * g.rowH
}

/** Where the screen is, in a way that survives parts added above and columns changing. */
export type Anchor = { path: string; cell: number | null; frac: number; off: number }

export function anchorAt(parts: Part[], tops: number[], g: Geo, scrollTop: number): Anchor | null {
  if (!parts.length) return null
  const k = partAt(tops, scrollTop)
  const p = parts[k]
  const off = scrollTop - tops[k]
  // A folder not read yet is one placeholder row now and much taller once read:
  // the screen keeps to the folder below it (its end), so the rows read come in
  // above the screen instead of pushing the screen down to the folder's start.
  if (!p.ready && k + 1 < parts.length) return { path: parts[k + 1].path, cell: null, frac: 0, off: scrollTop - tops[k + 1] }
  if (!p.ready || off < g.hdr || !cellsOf(p)) return { path: p.path, cell: null, frac: 0, off }
  const pos = (off - g.hdr) / g.rowH
  const row = Math.min(Math.floor(pos), Math.max(0, Math.ceil(cellsOf(p) / g.cols) - 1))
  return { path: p.path, cell: row * g.cols, frac: pos - row, off }
}

/** The scroll position that shows the anchor where it was (null: its folder is gone). */
export function scrollForAnchor(a: Anchor, parts: Part[], tops: number[], g: Geo): number | null {
  const k = parts.findIndex((p) => p.path === a.path)
  if (k < 0) return null
  const p = parts[k]
  if (a.cell === null || !p.ready || !cellsOf(p)) return Math.max(0, tops[k] + Math.min(a.off, partHeight(p, g)))
  const cell = Math.min(a.cell, cellsOf(p) - 1)
  return cellY(tops[k], cell, g) + a.frac * g.rowH
}

/** A photo: which part, and which of its photos (not counting subfolder tiles). */
export type Pos = { part: number; file: number }

/**
 * Arrow keys over the list, across folders. ← → go through the photos one by one
 * (on to the next folder's first / the previous folder's last). ↑ ↓ go a row up or
 * down; past a folder's end into the next folder's first row at the same column
 * (or its nearest photo), past its start into the previous folder's last row.
 * Parts that are not ready, or have no photos, are passed over. null: nowhere to go.
 */
export function moveAcross(parts: Part[], at: Pos, key: string, cols: number): Pos | null {
  const p = parts[at.part]
  const withFiles = (k: number) => !!parts[k] && parts[k].ready && parts[k].files > 0
  const nextPart = (from: number, d: number) => {
    for (let k = from + d; k >= 0 && k < parts.length; k += d) {
      if (withFiles(k)) return k
      if (!parts[k].ready) return -1 // not known yet: stop there
    }
    return -1
  }
  if (key === 'ArrowLeft' || key === 'ArrowRight') {
    const d = key === 'ArrowRight' ? 1 : -1
    const f = at.file + d
    if (f >= 0 && f < p.files) return { part: at.part, file: f }
    const k = nextPart(at.part, d)
    if (k < 0) return null
    return { part: k, file: d > 0 ? 0 : parts[k].files - 1 }
  }
  const cell = at.file + p.dirs
  const col = cell % cols
  const n = cellsOf(p)
  if (key === 'ArrowDown') {
    if (cell + cols < n) return { part: at.part, file: cell + cols - p.dirs }
    // A shorter last row below: its last photo.
    if (Math.floor(cell / cols) < Math.floor((n - 1) / cols)) return { part: at.part, file: p.files - 1 }
    const k = nextPart(at.part, 1)
    if (k < 0) return null
    const q = parts[k]
    return { part: k, file: Math.min(q.files - 1, Math.max(0, col - q.dirs)) }
  }
  if (key === 'ArrowUp') {
    if (cell - cols >= p.dirs) return { part: at.part, file: cell - cols - p.dirs }
    if (cell - cols >= 0) return null // a subfolder tile above: photos only
    const k = nextPart(at.part, -1)
    if (k < 0) return null
    const q = parts[k]
    const m = cellsOf(q)
    const lastRow = Math.floor((m - 1) / cols)
    const target = Math.min(m - 1, lastRow * cols + col)
    return { part: k, file: Math.max(0, target - q.dirs) }
  }
  return null
}

/** What is known of a folder's contents: its subfolders (full paths, in the order
 * of the folder list) and how many photos and videos it has. null: not read yet. */
export type Known = { kids: (p: string) => string[] | null; photos: (p: string) => number | null }

/** A folder found, a folder to read first (names only) to go on, or the end (null). */
export type Next = { path: string } | { need: string } | null

/** The folder right before (d = -1) or after (d = 1) `path` in the folder list
 * with every folder opened: a folder, then its subfolders, then the next folder
 * (depth first). Never outside `root` (the folder at the top of the list). */
export function stepInOrder(path: string, d: number, root: string | null, k: Known): Next {
  if (!root || !isUnder(path, root)) return null
  if (d > 0) {
    const own = k.kids(path)
    if (own === null) return { need: path }
    if (own.length) return { path: own[0] }
    for (let cur = path; cur !== root; ) {
      const parent = parentOf(cur)
      if (!parent || !isUnder(parent, root)) return null
      const sib = k.kids(parent)
      if (sib === null) return { need: parent }
      const i = sib.indexOf(cur)
      if (i < 0) return null
      if (i + 1 < sib.length) return { path: sib[i + 1] }
      cur = parent
    }
    return null
  }
  if (path === root) return null
  const parent = parentOf(path)
  if (!parent || !isUnder(parent, root)) return null
  const sib = k.kids(parent)
  if (sib === null) return { need: parent }
  const i = sib.indexOf(path)
  if (i < 0) return null
  if (i === 0) return { path: parent }
  // The one before: the last folder inside the previous sibling, all the way down.
  let s = sib[i - 1]
  for (;;) {
    const c = k.kids(s)
    if (c === null) return { need: s }
    if (!c.length) return { path: s }
    s = c[c.length - 1]
  }
}

/** The next folder in that order with photos or videos (folders without any are
 * passed over: they get no heading). `need`: read that folder first. */
export function nextPhotoFolder(path: string, d: number, root: string | null, k: Known): Next {
  let p = path
  for (let guard = 0; guard < 100000; guard++) {
    const s = stepInOrder(p, d, root, k)
    if (!s || 'need' in s) return s
    const n = k.photos(s.path)
    if (n === null) return { need: s.path }
    if (n > 0) return s
    p = s.path
  }
  return null
}
