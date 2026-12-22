// Path helpers for the UI. Paths come from the OS as-is: `/Volumes/photos/a` on
// macOS, `C:\photos\a` or `\\server\share\a` (UNC) on Windows.

export const sepOf = (p: string) => (p.includes('\\') && !p.includes('/') ? '\\' : '/')

/** `\\server\share` (optionally with a trailing `\`): the top of a network share. */
const isUncRoot = (p: string) => /^\\\\[^\\]+\\[^\\]+\\?$/.test(p)
/** `\\server` (or `\\` alone): above any share, nothing to go up to. */
const isUncServer = (p: string) => /^\\\\[^\\]*\\?$/.test(p)
const isDriveRoot = (p: string) => /^[A-Za-z]:\\?$/.test(p)

export function join(dir: string, name: string) {
  const s = sepOf(dir)
  return dir.endsWith(s) ? dir + name : dir + s + name
}

export function baseName(p: string) {
  const s = sepOf(p)
  const t = p.length > 1 && p.endsWith(s) ? p.slice(0, -1) : p
  return t.slice(t.lastIndexOf(s) + 1) || t
}

/** The folder above `p`, or null at the top (`/`, `C:\`, `\\server\share`, `\\server`). */
export function parentOf(p: string): string | null {
  if (isDriveRoot(p) || isUncRoot(p) || isUncServer(p)) return null
  const s = sepOf(p)
  const t = p.length > 1 && p.endsWith(s) ? p.slice(0, -1) : p
  const i = t.lastIndexOf(s)
  if (i < 0 || t === s) return null
  if (i === 0) return s
  const r = t.slice(0, i)
  return isDriveRoot(r) ? r + '\\' : r
}

export const isUnder = (p: string, root: string) =>
  p === root || p.startsWith(root.endsWith(sepOf(root)) ? root : root + sepOf(root))

/** A dropped path that is a file we show (then its folder is opened). */
export const looksLikeMediaFile = (p: string) =>
  /\.(jpe?g|heic|heif|png|gif|webp|bmp|tiff?|mov|mp4|m4v)$/i.test(p)
