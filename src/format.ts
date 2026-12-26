/** Video duration for the tile badge: 83500 -> "1:24", 3725000 -> "1:02:05". */
export function formatDuration(ms: number): string {
  const t = Math.round(ms / 1000)
  const h = Math.floor(t / 3600)
  const m = Math.floor((t % 3600) / 60)
  const sec = String(t % 60).padStart(2, '0')
  return h ? `${h}:${String(m).padStart(2, '0')}:${sec}` : `${m}:${sec}`
}

const WEEK = ['日', '月', '火', '水', '木', '金', '土']
const p2 = (n: number) => String(n).padStart(2, '0')

type Parts = { y: number; mo: number; d: number; h: number; mi: number; s: number; wd: number }

function partsOf(date: Date): Parts {
  return {
    y: date.getFullYear(),
    mo: date.getMonth() + 1,
    d: date.getDate(),
    h: date.getHours(),
    mi: date.getMinutes(),
    s: date.getSeconds(),
    wd: date.getDay(),
  }
}

/**
 * A capture time as stored by the backend (see `src-tauri/src/taken.rs`):
 * "YYYY-MM-DD HH:MM:SS" = the wall clock where it was taken, shown as is (no time
 * zone shift: 9:00 in Paris stays 9:00); "@<unix seconds>" = an instant, shown in
 * this computer's time zone. Anything else: null.
 */
export function parseTaken(taken: string | null | undefined): Parts | null {
  if (!taken) return null
  if (taken.startsWith('@')) {
    const secs = Number(taken.slice(1))
    return Number.isFinite(secs) ? partsOf(new Date(secs * 1000)) : null
  }
  const m = /^(\d{4})-(\d{2})-(\d{2}) (\d{2}):(\d{2}):(\d{2})$/.exec(taken)
  if (!m) return null
  const [y, mo, d, h, mi, s] = m.slice(1).map(Number)
  // Day of the week of that calendar date (independent of any time zone).
  const wd = new Date(Date.UTC(y, mo - 1, d)).getUTCDay()
  return { y, mo, d, h, mi, s, wd }
}

/** What the label under a tile / in the preview says about when a photo is from. */
export type DateLabel = {
  /** short, for the tile: "2024/08/01" (the capture date, or else the file's) */
  short: string
  /** long, for the preview and the large view: "2024/08/01 (木) 12:34:56" */
  long: string
  /** what it is, for the text shown when the mouse is over it */
  about: string
  /**
   * "taken": recorded in the file; "file": the file records none, so the file's own
   * date; "wait": being read; "unknown": not read (could not be), so nothing is said
   * about whether the file records one.
   */
  kind: 'taken' | 'file' | 'wait' | 'unknown'
}

const shortOf = (p: Parts) => `${p.y}/${p2(p.mo)}/${p2(p.d)}`
const longOf = (p: Parts) => `${p.y}/${p2(p.mo)}/${p2(p.d)} (${WEEK[p.wd]}) ${p2(p.h)}:${p2(p.mi)}:${p2(p.s)}`

/**
 * taken: as stored (null = not looked at yet, "" = the file records none).
 * mtime: the file's modification time (ms), the fallback when nothing is recorded.
 * pending: the capture time may still come (thumbnail or look-up not done).
 */
export function dateLabel(taken: string | null, mtime: number | null, pending: boolean): DateLabel {
  const t = parseTaken(taken)
  if (t) return { short: shortOf(t), long: longOf(t), about: `撮影日 ${longOf(t)}`, kind: 'taken' }
  if (taken === null && pending) return { short: '…', long: '撮影日を読んでいます…', about: '撮影日を読んでいます…', kind: 'wait' }
  // Not read: never shown as "no record" (it may well have one).
  if (taken === null) return { short: '撮影日不明', long: '撮影日を読めませんでした', about: '撮影日を読めませんでした', kind: 'unknown' }
  if (mtime === null) return { short: '日付なし', long: '日付なし', about: '撮影日の記録なし（ファイルの日付もなし）', kind: 'file' }
  // Shown like a capture date (the owner's choice: capture date first, else the
  // file's, no word added); only the text under the mouse says which it is.
  const f = partsOf(new Date(mtime))
  return { short: shortOf(f), long: longOf(f), about: `撮影日の記録なし（ファイルの日付 ${longOf(f)}）`, kind: 'file' }
}
