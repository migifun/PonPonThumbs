// Sizes of the main window's parts (kept apart from main.ts so they can be tested).

/** Narrowest left column: the tree stays readable. */
export const SIDE_MIN = 180
/** The photo list keeps at least this much of the window... */
export const LIST_MIN = 500
/** ...but the left column may always be this wide (small windows). */
export const SIDE_MAX_FLOOR = 200

/** Left column width for a wanted width `w` in a window `winW` wide (same limits as the CSS). */
export function clampSide(w: number, winW: number): number {
  return Math.round(Math.max(SIDE_MIN, Math.min(w, Math.max(SIDE_MAX_FLOOR, winW - LIST_MIN))))
}

/** Scroll position that puts the row of item `item` at the top again, `frac` of a
 * row scrolled past, after the grid got `cols` columns of `rowH` pixels. */
export function scrollForAnchor(item: number, frac: number, cols: number, rowH: number, pad: number): number {
  return pad + Math.floor(item / cols) * rowH + frac * rowH
}

/** Preview height per pixel of left column width, at first (260 x 260). */
export const PV_RATIO = 1
/** Lowest preview, and what the rest of the column (tree at its minimum, the
 * buttons, the legend, the cache line) needs below/above it. */
export const PV_MIN = 90
export const PV_ROOM = 220

/** Preview height: grows with the column's width (`ratio`), so a wider column
 * makes portrait pictures bigger too; the tree keeps its minimum height. */
export function previewHeight(ratio: number, sideW: number, sideH: number): number {
  return Math.round(Math.max(PV_MIN, Math.min(ratio * sideW, sideH - PV_ROOM)))
}

/** A remembered positive number, or null if missing or not usable ("-50", "Infinity", "abc"). */
export function storedNumber(s: string | null): number | null {
  if (!s) return null
  const n = Number(s)
  return Number.isFinite(n) && n > 0 ? n : null
}
