// Headings by month or day in the photo list (see DESIGN.md "見出し"). No DOM, so it
// can be tested on its own.

import { parseTaken } from './format.ts'

export type GroupMode = 'folder' | 'month' | 'day'

/** What the grouping needs to know about a photo. */
export type Dated = { taken: string | null; mtime: number | null; state: number }

/** One heading: `n` photos in a row under `title`. */
export type Group = { key: string; title: string; n: number }

const p2 = (n: number) => String(n).padStart(2, '0')
/** After every date: no date to be had, then dates still being read. */
const NONE = '~1'
const WAIT = '~2'

/** Is it known what date the photo goes under? `looked`: the capture times missing
 * from the cache were looked up (what is still missing cannot be read). */
export function settled(f: Dated, looked: boolean): boolean {
  if (f.taken === null) return f.state !== 0 && looked
  return true
}

/** Where a photo goes: the date shown under it (capture date, else the file's). */
export function groupKey(f: Dated, mode: 'month' | 'day', looked: boolean): string {
  if (!settled(f, looked)) return WAIT
  let p = parseTaken(f.taken)
  if (!p && f.taken !== null && f.mtime !== null) p = parseTaken(`@${f.mtime / 1000}`)
  if (!p) return NONE
  const month = `${String(p.y).padStart(4, '0')}-${p2(p.mo)}`
  return mode === 'month' ? month : `${month}-${p2(p.d)}`
}

export function groupTitle(key: string): string {
  if (key === NONE) return '日付が分からないもの'
  if (key === WAIT) return '日付を読んでいます…'
  const [y, m, d] = key.split('-').map(Number)
  if (!d) return `${y}年${m}月`
  return `${y}年${m}月${d}日（${'日月火水木金土'[new Date(Date.UTC(y, m - 1, d)).getUTCDay()]}）`
}

/**
 * Puts the photos of one folder in the order of their headings: oldest date first,
 * then those without a date, then those whose date is still being read. Under one
 * heading they keep the order of the folder (`list` as listed).
 */
export function groupByDate<T extends Dated>(list: T[], mode: 'month' | 'day', looked: boolean): { files: T[]; groups: Group[] } {
  const by = new Map<string, T[]>()
  for (const f of list) {
    const k = groupKey(f, mode, looked)
    const g = by.get(k)
    if (g) g.push(f)
    else by.set(k, [f])
  }
  const keys = [...by.keys()].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0))
  return {
    files: keys.flatMap((k) => by.get(k)!),
    groups: keys.map((k) => ({ key: k, title: groupTitle(k), n: by.get(k)!.length })),
  }
}
