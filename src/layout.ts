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
