// PonPonThumbs UI: folder tree (left) + virtualized thumbnail grid (right).
// Only the tiles on screen exist in the DOM, so 1000+ photos scroll smoothly.

import { invoke, convertFileSrc } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open as openDialog, ask } from '@tauri-apps/plugin-dialog'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { dateLabel, formatDuration, type DateLabel } from './format.ts'
import { ClickPairs } from './clicks.ts'
import { clampSide, previewHeight, PV_MIN, PV_RATIO, PV_ROOM, storedNumber } from './layout.ts'
import { anchorAt, blockOfCell, blocksOf, blockTops, cellsBetween, cellY, colOf, layoutParts, moveAcross, nextPhotoFolder, partAt, scrollForAnchor, type Anchor, type Geo, type Known, type Part } from './sections.ts'
import { groupByDate, settled, type Group, type GroupMode } from './dategroups.ts'
import { CacheStatusStore, type CacheStatus } from './cachestatus.ts'
import { baseName, isUnder, join, looksLikeMediaFile, parentOf } from './paths.ts'
import { deleteQuestion, halfText, moveQuestion, placeText, stayText, notDone, outcomeText, troubleText, withRaws, type Outcome, type Plan, type Question, type Trouble } from './fileops.ts'
import { copyQuestion, copyResult, notCopied, notPicked, sizeText, tooFull, type CopyDone, type CopyPlan } from './albumtext.ts'
import { PictureBox } from './picture.ts'
import { heicNotice, storeFailedText, storeLabel, type HeicSupport } from './heicnotice.ts'

/** size/mtime are null while not known yet (the folder was read by names only) */
type FileInfo = {
  path: string
  name: string
  size: number | null
  mtime: number | null
  state: number
  /** mov / mp4 / m4v: state 2 means "no frame", shown as a plain video tile */
  video: boolean
  /** a camera RAW file */
  raw: boolean
  /** video duration in ms, once known */
  dur: number | null
  /** capture time (see format.ts parseTaken): null = not known yet, "" = the file records none */
  taken: string | null
}
type ListingOut = {
  gen: number
  path: string
  dirs: string[]
  files: FileInfo[]
  cached: boolean
  list_ms: number
  /** thumbnail results with a higher seq happened after this listing was made */
  seq: number
}
type OpenResult = { gen: number; cached: ListingOut | null }
/** items: [path, state, seq, size, mtime, dur, taken] (size/mtime as seen when the file was opened) */
type ThumbItem = [string, number, number, number | null, number | null, number | null, string | null]
type ThumbsOut = { gen: number; items: ThumbItem[]; done: number; total: number; elapsed_ms: number }

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T

/** Settings are saved, except during a development self test (which must not
 * change the user's own settings: last folder, sizes, label mode). */
const saving: Promise<boolean> = invoke<boolean>('selftest_enabled').then((t) => !t, () => true)
function save(key: string, value: string) {
  saving.then((ok) => ok && localStorage.setItem(key, value))
}

// ------------------------------------------------------------------ state

let gen = 0 // current folder session (from the backend)
let cur: string | null = null
let dirs: string[] = [] // full paths of subfolders
let files: FileInfo[] = []
let index = new Map<string, number>()
let listing: 'none' | 'loading' | 'cached' | 'fresh' | 'error' = 'none'
let listMs = 0
let openedAt = 0
let finishedMs = 0
/** latest thumbnail result per path, to apply to listings made before it */
let lateStates = new Map<string, ThumbItem>()
/** events for a session whose id we don't know yet (open_folder still returning) */
let early: { kind: 'listing' | 'thumbs' | 'confirmed' | 'error' | 'dates'; payload: any }[] = []
/** selected photo/video (path); single click or arrow keys */
let sel: string | null = null
/** label under the tiles */
let labelMode: 'name' | 'date' = localStorage.getItem('label') === 'date' ? 'date' : 'name'
/** what the headings stand for: folders, or the months / days of the photos in them */
let groupMode: GroupMode = (['month', 'day'] as const).find((m) => m === localStorage.getItem('group')) ?? 'folder'
/** camera RAW files are in the list. Hidden, they are nowhere in it: not counted, not
 * selected, not reached with the arrow keys (see `isShown`). */
let rawShown = localStorage.getItem('raw') !== 'hide'
const isShown = (f: FileInfo) => rawShown || !f.raw
/** capture times of old thumbnails are being looked up (see fill_dates) */
let datesPending = false

const scroller = $<HTMLDivElement>('scroller')
const spacer = $<HTMLDivElement>('spacer')
const empty = $<HTMLDivElement>('empty')
const statusEl = $<HTMLDivElement>('status')
const pathEl = $<HTMLDivElement>('path')

// ------------------------------------------------------------------ grid

const PAD = 10
const GAP = 6
const LABEL = 20
let tileW = Number(localStorage.getItem('zoom') || 160)
let cols = 1
let cellW = tileW
let rowH = tileW + LABEL
/** Something on screen in the photo list: a tile (cell = its place in its folder's
 * part: subfolders first, then photos), a heading (-1, of block `block`) or a line that
 * stands for a folder's contents (-2: being read, could not be read, no photos). */
type Shown = { el: HTMLDivElement; sec: Section; cell: number; block: number }
const rendered = new Map<string, Shown>()

function thumbUrl(f: FileInfo) {
  return convertFileSrc(f.path, 'thumb') + `?v=${f.size}-${f.mtime}`
}

// ------------------------------------------------------------------ folders after one another
//
// The list shows the folder opened and, as the user scrolls on, the folders
// before and after it in the order of the folder list with every folder opened
// (a folder, its subfolders, the next folder; never outside the folder at the top
// of the list), each under a heading. Folders without photos are passed over. The current folder has the session in the backend (all its thumbnails
// made, its listing refreshed, sizes checked): the folder opened or the selected
// photo's folder, and once the user scrolls, the selected photo's folder while
// that is on screen, else the folder at the top. Photos of the other folders get
// thumbnails while they are on screen (`set_shown`). The other folders show what
// the cache has (`peek_folder`); a folder the cache does not know is listed (names
// only) when it comes on screen. Folders are added one at a time as the user nears
// either end, so nothing far away is read.

type Section = {
  path: string
  /** full paths of its subfolders */
  dirs: string[]
  /** in the order shown (by month or day: under their headings, see `arrange`) */
  files: FileInfo[]
  /** where each is in `files` */
  index: Map<string, number>
  /** in the order of the folder (as listed; what the backend counts by), with the RAW
   * files that are hidden */
  list: FileInfo[]
  /** ...by path */
  all: Map<string, FileInfo>
  /** headings by month or day; null: one heading for the folder */
  groups: Group[] | null
  /** shown by month or day once (it does not go back while more dates are read) */
  grouped: boolean
  /** capture times missing from the cache were looked up (see fill_dates) */
  looked: boolean
  /** ...or are still to be asked for (the current folder: see `maybeFillDates`) */
  toLook: boolean
  /** pending: contents not known yet; error: could not be read */
  state: 'pending' | 'ready' | 'error'
  message: string
  /** being looked up in the cache or listed */
  loading: boolean
  /** null: not looked up yet; false: the cache does not know it (listed when on screen) */
  cached: boolean | null
  top: number
  height: number
  /** the folder opened (the others show their photos only: their subfolders follow them) */
  opened: boolean
  /** could not be read: when it was last tried, and whether it has left the screen since */
  triedAt: number
  away: boolean
}
/** height of a heading (style.css: #sticky) and the room above the next one */
const HDR = 46
const SEC_GAP = 28
const EMPTY_H = 34
let sections: Section[] = []
/** the folder with the backend session (`cur`, `dirs`, `files`, `index` are its) */
let curSec: Section | null = null

function newSection(path: string, opened = false): Section {
  return { path, dirs: [], files: [], index: new Map(), list: [], all: new Map(), groups: null, grouped: false, looked: false, toLook: true, state: 'pending', message: '', loading: false, cached: null, top: 0, height: 0, opened, triedAt: 0, away: false }
}

function sectionOf(folder: string | null): Section | undefined {
  return folder === null ? undefined : sections.find((s) => s.path === folder)
}

/** A photo or video anywhere in the list: its folder's part and its place there. */
function findFile(path: string): { sec: Section; i: number } | undefined {
  const sec = sectionOf(parentOf(path))
  const i = sec?.index.get(path)
  return sec && i !== undefined ? { sec, i } : undefined
}

function fileOf(path: string | null): FileInfo | undefined {
  const at = path === null ? undefined : findFile(path)
  return at && at.sec.files[at.i]
}

const geo = (): Geo => ({ cols, rowH, hdr: HDR, pad: SEC_GAP, emptyH: EMPTY_H })
const partOf = (s: Section): Part => ({ path: s.path, dirs: s.dirs.length, files: s.files.length, ready: s.state === 'ready', groups: s.groups?.map((g) => g.n) })
/** Top of a tile in the list. */
const tileY = (s: Section, cell: number) => cellY(partOf(s), s.top, cell, geo())
const tops = () => sections.map((s) => s.top)
const tileKey = (s: Section, cell: number) => `${s.path}\n${cell}`

/** What is known of folders' contents while the app runs (the folders read on the
 * way to the next folder with photos, and those shown): a folder found to have no
 * photos is not read again. */
const known = new Map<string, { kids: string[]; photos: number }>()
/** their contents as read (to show a folder found without reading it again) */
const peeked = new Map<string, PeekOut>()
const knownK: Known = {
  kids: (p) => known.get(p)?.kids ?? tree.nodes.get(p)?.children ?? null,
  photos: (p) => (known.has(p) ? (peeked.get(p)?.files.filter(isShown).length ?? known.get(p)!.photos) : null),
}
/** Folders that could not be read (drive gone, ...): not taken as "no photos". The
 * list shows them under their heading and does not go on past them; they are read
 * again on ↻, on opening a folder, and when scrolled back to (see `loadVisible`). */
const unreadable = new Set<string>()
function remember(out: PeekOut) {
  known.set(out.path, { kids: out.dirs.map((d) => join(out.path, d)), photos: out.files.length })
  peeked.set(out.path, out)
}

/** Scroll positions set here (not by the user): see `pinned`. */
let progTop = 0
function setScroll(y: number) {
  scroller.scrollTop = y
  progTop = scroller.scrollTop
  switchAt = null
}
/** Scrolled by the user (not to a position set here)? Then the current folder
 * follows the screen again. */
function noticeScroll() {
  if (Math.abs(scroller.scrollTop - progTop) <= 1) return
  pinned = false
  switchAt = null
  progTop = scroller.scrollTop
}
/** The current folder was chosen (opened, clicked in the folder list, a photo of
 * it selected): it stays the current one until the user scrolls. */
let pinned = false
/** Extra room below the last folder, so that a folder near the end can still be
 * scrolled to the top (a folder opened is shown at the top). */
let tail = 0
/** The room needed below for the screen to be at `y`: counted for a screen as tall
 * as it can get, so a taller window later does not push the screen back up. */
const tailFor = (y: number) => Math.max(0, Math.ceil(y + scroller.clientHeight - contentH))

/** "Looking for the next folder" at either end while folders are read for it. */
const SEEK_H = 34
const seekMarks = new Map<number, HTMLDivElement>()
for (const d of [-1, 1]) {
  const el = document.createElement('div')
  el.className = 'sec-note seek'
  el.textContent = d > 0 ? '次のフォルダを探しています…' : '前のフォルダを探しています…'
  el.hidden = true
  scroller.append(el)
  seekMarks.set(d, el)
}

function layout() {
  const w = scroller.clientWidth - PAD * 2
  cols = Math.max(1, Math.floor((w + GAP) / (tileW + GAP)))
  cellW = Math.floor((w - GAP * (cols - 1)) / cols)
  rowH = cellW + LABEL + GAP
  const l = layoutParts(sections.map(partOf), geo())
  const above = seekMarks.get(-1)!
  const below = seekMarks.get(1)!
  const base = above.hidden ? 0 : SEEK_H
  sections.forEach((s, k) => {
    s.top = base + l.tops[k]
    s.height = l.heights[k]
  })
  contentH = base + l.total + (below.hidden ? 0 : SEEK_H)
  for (const [el, y] of [[above, 0], [below, base + l.total]] as const) {
    el.style.width = `${scroller.clientWidth - PAD * 2}px`
    el.style.height = `${SEEK_H}px`
    el.style.transform = `translate(${PAD}px, ${y}px)`
  }
  spacer.style.height = `${contentH + tail}px`
}
let contentH = 0

/** Where the screen is, and the photo there: if that photo gets another place (its
 * date was read, a photo above it went), the screen goes with it. */
type Kept = Anchor & { photo?: string; dy?: number }
/** dy: what is that far below the top of the screen. */
function keepAt(dy = 0): Kept | null {
  const a: Kept | null = anchorAt(sections.map(partOf), tops(), geo(), scroller.scrollTop + dy)
  if (a) a.dy = dy
  const s = a && a.cell !== null ? sectionOf(a.path) : undefined
  if (a && s) a.photo = s.files[a.cell! - s.dirs.length]?.path
  return a
}
function followPhoto(a: Kept) {
  const at = a.photo === undefined ? undefined : findFile(a.photo)
  if (!at || at.sec.path !== a.path) return
  const cell = at.i + at.sec.dirs.length
  if (a.head) {
    // It was the first under a heading. Not any more: it stays where it was on screen.
    const blocks = blocksOf(partOf(at.sec))
    if (blocks[blockOfCell(blocks, cell)].from !== cell) {
      a.head = false
      a.frac = (a.off - HDR) / rowH
    }
  }
  a.cell = cell
}

/** Puts a folder's photos under the headings chosen. By month or day, a folder is
 * shown in its own order, under one heading, until the dates of all its photos are
 * known, and then changes once: photos do not wander off one by one while someone
 * looks at them. Photos that come later wait under a heading of their own. */
function arrange(s: Section) {
  const list = rawShown ? s.list : s.list.filter(isShown)
  const wait = !s.grouped && !list.every((f) => settled(f, s.looked))
  if (groupMode === 'folder' || s.state !== 'ready' || wait) {
    s.files = list
    s.groups = null
  } else {
    const r = groupByDate(list, groupMode, s.looked)
    s.files = r.files
    s.groups = r.groups
    s.grouped = true
  }
  s.index = new Map(s.files.map((f, i) => [f.path, i]))
  if (s === curSec) {
    files = s.files
    index = s.index
  }
}

/** Dates of a folder's photos came in: under their headings now, if that was all. */
function datesCame(s: Section) {
  const list = s.list.filter(isShown)
  if (groupMode === 'folder' || s.state !== 'ready' || !list.every((f) => settled(f, s.looked))) return
  if (s.groups) {
    const r = groupByDate(list, groupMode, s.looked)
    if (r.files.every((f, i) => f === s.files[i]) && r.groups.map((g) => g.key + g.n).join() === s.groups.map((g) => g.key + g.n).join()) return
  }
  rearrange([s])
}

/** Where the screen was when the headings changed. Kept until the screen goes
 * elsewhere: taken anew at each change, the photo at the start of the top row would be
 * another one each time, and the screen would wander off a row at a time. */
let switchAt: Kept | null = null

/** The headings of these folders change; the photo selected, if on screen, else the
 * one at the top, stays where it is. */
function rearrange(list: Section[]) {
  noticeScroll()
  const at = sel === null ? undefined : findFile(sel)
  let fixed: { path: string; dy: number } | null = null
  if (at && at.sec.state === 'ready') {
    const dy = tileY(at.sec, at.i + at.sec.dirs.length) - scroller.scrollTop
    if (dy + rowH > HDR && dy < scroller.clientHeight) fixed = { path: sel!, dy }
  }
  if (fixed || (switchAt && !sectionOf(switchAt.path))) switchAt = null
  if (!fixed && !switchAt) {
    // At the start of a folder: that is what stays. Else the first row at least half in
    // view (the one above it is behind the heading).
    const a = keepAt()
    switchAt = a?.cell === null ? a : keepAt(HDR + GAP + (rowH - GAP) / 2)
  }
  // The photo there is about to be hidden (a RAW file): the one next to it stays instead.
  const was = switchAt?.photo === undefined ? undefined : findFile(switchAt.photo)
  if (switchAt && was && !isShown(was.sec.files[was.i])) {
    const { files: f, dirs: d } = was.sec
    const near = f.slice(was.i).find(isShown) ?? f.slice(0, was.i).reverse().find(isShown)
    switchAt.photo = near?.path
    if (near) switchAt.cell = f.indexOf(near) + d.length
  }
  relayout(() => {
    for (const s of list) {
      dropRendered(s)
      arrange(s)
    }
  }, switchAt)
  const now = fixed && findFile(fixed.path)
  if (!fixed || !now) return
  const y = Math.max(0, tileY(now.sec, now.i + now.sec.dirs.length) - fixed.dy)
  if (Math.abs(y - scroller.scrollTop) > 0.5) {
    if (pinned) {
      tail = tailFor(y)
      spacer.style.height = `${contentH + tail}px`
    }
    setScroll(y)
    render()
  }
}

/** Lays the list out again (sizes or contents changed, folders added) keeping what
 * is on screen where it is: a folder added or read above does not move the view,
 * nor does a change in the number of columns. `at`: what to keep, if not what is at
 * the top now. */
function relayout(change?: () => void, at: Kept | null = null) {
  noticeScroll()
  const kept = switchAt // (what is on screen stays: still good after this)
  const a = (colDragging && dragAnchor) || (at ? { ...at } : keepAt())
  if (colDragging && a) dragAnchor = a
  change?.()
  layout()
  if (a) {
    followPhoto(a)
    const at = scrollForAnchor(a, sections.map(partOf), tops(), geo())
    if (at !== null) {
      const y = Math.max(0, at - (a.dy ?? 0))
      // Room below for the screen to stay where it is (it shrinks as it can; once
      // the user has scrolled, it does not grow).
      const t = pinned ? tailFor(y) : Math.min(tail, tailFor(y))
      if (t !== tail) {
        tail = t
        spacer.style.height = `${contentH + tail}px`
      }
      if (Math.abs(y - scroller.scrollTop) > 0.5) setScroll(y)
    }
  }
  progTop = scroller.scrollTop // (also where a shorter list put the screen)
  switchAt = kept
  for (const r of rendered.values()) place(r)
  render()
}

/** A folder's contents became known (or changed): its tiles are made again. */
function fillSection(s: Section, dirNames: string[], list: FileInfo[]) {
  const all = dirNames.map((d) => join(s.path, d))
  if (unreadable.delete(s.path)) {
    ends.clear() // (the list goes on past it now)
    // At an end, without photos (passed over like any such folder), or at the top
    // with subfolders (they come between it and the folder below): taken out, and
    // the list goes on from the folder next to it, in the order.
    const first = s === sections[0]
    if (s !== curSec && sections.length > 1 && (first || s === sections[sections.length - 1]) && (!list.some(isShown) || (first && all.length))) {
      known.set(s.path, { kids: all, photos: list.length })
      peeked.set(s.path, { path: s.path, dirs: dirNames, files: list, read: false })
      relayout(() => {
        dropRendered(s)
        sections.splice(sections.indexOf(s), 1)
      })
      return
    }
  }
  relayout(() => {
    dropRendered(s)
    known.set(s.path, { kids: all, photos: list.length })
    peeked.set(s.path, { path: s.path, dirs: dirNames, files: list, read: false })
    s.dirs = s.opened ? all : [] // (the others' subfolders follow them in the list)
    s.list = list
    s.all = new Map(list.map((f) => [f.path, f]))
    s.state = 'ready'
    s.message = ''
    s.cached = true
    if (s === curSec) dirs = s.dirs
    arrange(s)
  })
}

function sectionError(s: Section, message: string) {
  if (s !== curSec) unreadable.add(s.path)
  s.triedAt = performance.now()
  relayout(() => {
    dropRendered(s)
    s.state = 'error'
    s.message = message
  })
}

function dropRendered(s: Section) {
  for (const [k, r] of rendered) {
    if (r.sec === s) {
      r.el.remove()
      rendered.delete(k)
    }
  }
}

type PeekOut = { path: string; dirs: string[]; files: FileInfo[]; read: boolean }

/** A folder next to the current one: from the cache, or (read) listed by names. */
async function peek(s: Section, read = false) {
  if (s.loading || s.state === 'ready') return
  s.loading = true
  let out: PeekOut | null
  try {
    out = await invoke<PeekOut | null>('peek_folder', { path: s.path, read })
  } catch (e) {
    s.loading = false
    if (sections.includes(s) && s !== curSec) sectionError(s, String(e))
    return
  }
  s.loading = false
  // The current folder gets its contents from open_folder.
  if (!sections.includes(s) || s === curSec || (s.state as string) === 'ready') return
  if (!out) {
    s.cached = false
    queueRender()
    return
  }
  fillSection(s, out.dirs, out.files)
}

/** Reads a folder of the list now, wherever it is (the large view going on into it). */
async function peekNow(s: Section) {
  if (s.state === 'ready') return
  await peek(s)
  if ((s.state as string) !== 'ready' && sections.includes(s)) await peek(s, true)
}

/** Nearing either end: the next folder with photos (one at a time). Below first. */
const ends = new Map<number, string>()
function nearEdge(d: number) {
  if (!sections.length) return false
  if (viewer.isOpen()) return true // (the large view goes on into it)
  const top = scroller.scrollTop
  const h = scroller.clientHeight
  if (d > 0) {
    const last = sections[sections.length - 1]
    return last.top + last.height < top + 2 * h
  }
  return sections[0].top > top - h
}
function growSections() {
  if (!curSec || !sections.length || viewer.isOpen()) return
  const first = sections[0]
  const last = sections[sections.length - 1]
  if (!seeking.has(1) && nearEdge(1) && last.state !== 'pending' && ends.get(1) !== last.path) {
    seek(1)
    return
  }
  if (seeking.has(1) && !pausing.has(1)) return // (above: while the search below pauses)
  if (!seeking.has(-1) && nearEdge(-1) && first.state !== 'pending' && ends.get(-1) !== first.path) seek(-1)
}

/** Folders read at a time while looking for the next folder with photos; then a
 * pause, and on only while the screen is still at that end. */
const SEEK_BATCH = 4
const seeking = new Map<number, Promise<Section | null>>()
/** searches pausing between their reads */
const pausing = new Set<number>()
/** The next folder with photos before / after the list (read as needed, see
 * `nextPhotoFolder`), added to the list. untilFound: the large view going on
 * into it (whatever the screen does). */
function seek(d: number, untilFound = false): Promise<Section | null> {
  const running = seeking.get(d)
  if (running) return running
  const p = doSeek(d, untilFound).finally(() => {
    if (seeking.get(d) === p) seeking.delete(d) // (a folder opened since starts its own)
    queueRender() // (e.g. nothing below: the folders above are looked for now)
  })
  seeking.set(d, p)
  return p
}
async function doSeek(d: number, untilFound: boolean): Promise<Section | null> {
  const list = sections
  const edgeOf = () => (d > 0 ? sections[sections.length - 1] : sections[0])
  const edge = edgeOf()
  const moved = () => list !== sections || edgeOf() !== edge
  let reads = 0
  // The mark shows if the search takes a moment.
  const markTimer = window.setTimeout(() => !moved() && setSeekMark(d, true), 300)
  try {
    for (;;) {
      if (moved()) return null
      // A folder that could not be read: not gone past (what follows it is not known).
      if (unreadable.has(edge.path)) {
        ends.set(d, edge.path)
        return null
      }
      const r = nextPhotoFolder(edge.path, d, tree.root, knownK)
      if (!r) {
        ends.set(d, edge.path)
        return null
      }
      if ('path' in r) return addSection(r.path, d)
      if (reads >= SEEK_BATCH) {
        setSeekMark(d, true)
        pausing.add(d)
        queueRender() // (the other end's turn)
        await new Promise((res) => setTimeout(res, 250))
        pausing.delete(d)
        if (moved() || (!untilFound && !nearEdge(d))) return null
        reads = 0
      }
      if (unreadable.has(r.need)) return addUnreadable(r.need, d, '')
      let out: PeekOut | null = null
      try {
        out = await invoke<PeekOut | null>('peek_folder', { path: r.need, read: true })
      } catch (e) {
        // Shown where it is, under its heading; the list stops there for now.
        if (moved()) return null
        unreadable.add(r.need)
        return addUnreadable(r.need, d, String(e))
      }
      if (out) {
        remember(out)
        if (tree.root && isUnder(r.need, tree.root)) tree.setChildren(r.need, out.dirs)
        if (out.read) reads++
      } else {
        known.set(r.need, { kids: [], photos: 0 }) // (gone: passed over)
        reads++
      }
    }
  } finally {
    pausing.delete(d)
    clearTimeout(markTimer)
    setSeekMark(d, false)
  }
}
function setSeekMark(d: number, on: boolean) {
  const el = seekMarks.get(d)!
  if (el.hidden === !on) return
  relayout(() => (el.hidden = !on))
}
/** A folder found: added at that end, with its contents as just read. */
function addSection(path: string, d: number): Section {
  const there = sectionOf(path)
  if (there) return there
  const s = newSection(path)
  relayout(() => (d > 0 ? sections.push(s) : sections.unshift(s)))
  const out = peeked.get(path)
  if (out) fillSection(s, out.dirs, out.files)
  else peek(s)
  return s
}

/** A folder that could not be read, added at that end as such. */
function addUnreadable(path: string, d: number, message: string): Section {
  const there = sectionOf(path)
  if (there) return there
  const s = newSection(path)
  relayout(() => (d > 0 ? sections.push(s) : sections.unshift(s)))
  sectionError(s, message)
  return s
}

/** Folders on screen that the cache does not know: listed now (names only). A
 * folder that could not be read is tried again when scrolled back to (once each
 * time, and not more often than every few seconds). */
const RETRY_MS = 2000
function loadVisible() {
  const top = scroller.scrollTop
  const bottom = top + scroller.clientHeight
  for (const s of sections) {
    if (s.state === 'error' && s !== curSec) {
      if (s.top > bottom || s.top + s.height < top) s.away = true
      else if (s.away && !s.loading && performance.now() - s.triedAt > RETRY_MS) {
        s.away = false
        peek(s, true)
      }
      continue
    }
    if (s === curSec || s.state !== 'pending' || s.loading || s.top > bottom || s.top + s.height < top) continue
    if (s.cached === null) peek(s)
    else if (s.cached === false) peek(s, true)
  }
}

/** The folder the backend works on follows the screen: the selected photo's
 * folder while that photo is on screen, else the folder at the top. Switched
 * once the screen has stayed there for a moment (passing quickly starts nothing). */
let followTimer = 0
/** the folder the timer waits for */
let followFor: Section | null = null
function followTarget(): Section | undefined {
  if (!sections.length) return undefined
  const top = scroller.scrollTop
  const at = sel === null ? undefined : findFile(sel)
  if (at && at.sec.state === 'ready') {
    const y = tileY(at.sec, at.i + at.sec.dirs.length)
    if (y + rowH > top + HDR && y < top + scroller.clientHeight) return at.sec
  }
  return sections[partAt(tops(), top + HDR)]
}
function followScroll() {
  if (viewer.isOpen() || pinned) return
  let t = followTarget() ?? null
  if (t?.state === 'error') t = curSec // (a folder that could not be read: see loadVisible)
  if (t === followFor) return // (still waiting for it: scrolling on within it does not restart the wait)
  clearTimeout(followTimer)
  followFor = t === curSec ? null : t
  if (!t || t === curSec) return
  followTimer = window.setTimeout(() => {
    followFor = null
    if (followTarget() === t && t !== curSec && !viewer.isOpen() && !pinned) switchCurrent(t)
  }, 250)
}

let renderQueued = 0
function queueRender() {
  if (!renderQueued) renderQueued = window.setTimeout(() => ((renderQueued = 0), render()), 0)
}

/** The heading of what is at the top stays on top. */
const sticky = $<HTMLDivElement>('sticky')
let stickyKey = ''
function updateSticky() {
  if (!sections.length) {
    sticky.hidden = true
    stickyKey = ''
    return
  }
  sticky.hidden = false
  const top = scroller.scrollTop
  const k = partAt(tops(), top)
  const s = sections[k]
  const bt = blockTops(partOf(s), geo())
  const j = partAt(bt, top - s.top)
  const key = `${s.path}\n${j}\n${s.files.length}${s.state}\n${s.groups?.[j]?.key}\n${groupMode}${s.groups?.length}`
  if (key !== stickyKey) {
    stickyKey = key
    sticky.replaceChildren(...headingParts(s, j))
    sticky.title = s.path
  }
  // The next heading pushes it up.
  const next = j + 1 < bt.length ? s.top + bt[j + 1] : sections[k + 1]?.top
  const push = next === undefined ? 0 : Math.min(0, next - top - HDR)
  sticky.style.transform = push ? `translateY(${push}px)` : ''
}

/** A heading: the folder and how many photos, or the month / day, how many, and
 * the folder they are in. */
function headingParts(s: Section, block: number): Node[] {
  const span = (cls: string, text: string) => {
    const e = document.createElement('span')
    e.className = cls
    e.textContent = text
    return e
  }
  // (By month or day the subfolder tiles, if any, come first, under the folder's name.)
  const g = s.groups?.[block - (s.dirs.length ? 1 : 0)]
  if (g) return [span('nm', g.title), span('n', `${g.n}枚`), span('in', baseName(s.path))]
  const out: Node[] = [csMark(s.path), span('nm', baseName(s.path))]
  const hidden = s.list.length - s.files.length
  if (s.state === 'ready' && s.files.length) {
    out.push(span('n', `${s.files.length}枚`))
    if (hidden) out.push(span('in', `RAW ${hidden}枚は非表示`))
    if (groupMode !== 'folder' && !s.groups) out.push(span('in', '日付を読んでいます…（終わると日付で分けます）'))
  }
  return out
}

/** A video without a picture (not made yet, or none to be had): plainly a video. */
function videoPlaceholder(f: FileInfo): HTMLDivElement {
  const el = document.createElement('div')
  el.className = 'ph vph'
  const play = document.createElement('span')
  play.className = 'play'
  play.textContent = '▶'
  const text = document.createElement('span')
  text.textContent = f.state === 0 ? '動画（絵を準備中）' : f.size === 0 ? '動画（中身が空）' : '動画（絵なし）'
  el.append(play, text)
  return el
}

function rawBadge(): HTMLDivElement {
  const b = document.createElement('div')
  b.className = 'rawbadge'
  b.textContent = 'RAW'
  return b
}

function fillBox(el: HTMLDivElement, box: HTMLDivElement, f: FileInfo) {
  fillPicture(el, box, f)
  if (f.raw) box.append(rawBadge())
}
function fillPicture(el: HTMLDivElement, box: HTMLDivElement, f: FileInfo) {
  box.textContent = ''
  el.classList.toggle('fail', f.state === 2 && !f.video)
  if (f.video) {
    // Frames come after all photos; until then (or without one) a plain video tile.
    if (f.state === 1) {
      const img = new Image()
      img.decoding = 'async'
      img.draggable = false
      img.src = thumbUrl(f)
      box.append(img)
    } else box.append(videoPlaceholder(f))
    const badge = document.createElement('div')
    badge.className = 'vbadge'
    badge.textContent = f.dur !== null ? `▶ ${formatDuration(f.dur)}` : '▶'
    box.append(badge)
    return
  }
  if (f.state === 1) {
    const img = new Image()
    img.decoding = 'async'
    img.draggable = false
    img.src = thumbUrl(f)
    box.append(img)
  } else if (f.state === 2) {
    const ph = document.createElement('div')
    ph.className = 'ph'
    ph.textContent = (f.name.split('.').pop() || '?').toUpperCase()
    box.append(ph)
  } else {
    const s = document.createElement('div')
    s.className = 'spin'
    box.append(s)
  }
}

/** capture times being read one by one (the selected photo; see readTaken) */
const takenReading = new Set<string>()

function dateOf(f: FileInfo): DateLabel {
  // Capture time not known yet: being read (datesPending), or in another folder,
  // whose turn comes (so "…", not "unknown").
  const dir = parentOf(f.path)
  const notYet = f.taken === null && (dir === cur ? datesPending : !sectionOf(dir)?.looked)
  return dateLabel(f.taken, f.mtime, f.state === 0 || notYet || takenReading.has(f.path))
}

/** the photo whose capture time is to be read or being read (only one: the latest) */
let takenWanted: string | null = null
let takenTicket = 0
/** the `gen` it was asked with: once another folder is open, that answer does not count */
let takenGen = 0
let takenTimer = 0

/** The capture time of one photo shown in the preview or large view, when it is
 * not known yet (thumbnail made before times were kept, or no thumbnail at all).
 * Only the photo the selection settles on is read: photos passed over quickly
 * are not, and a newer request replaces the older one (also in the backend, so a
 * read that never returns does not pile up). */
function readTaken(f: FileInfo) {
  if (f.taken !== null || f.state === 0 || (takenWanted === f.path && takenGen === gen)) return
  stopTaken()
  takenWanted = f.path
  takenReading.add(f.path)
  const t = ++takenTicket
  const g = (takenGen = gen)
  const done = (taken: string | null) => {
    if (t === takenTicket) {
      takenWanted = null
      takenReading.delete(f.path)
    }
    if (g !== gen) return
    if (taken !== null) f.taken = taken
    const s = sectionOf(parentOf(f.path))
    if (taken !== null && s) datesCame(s)
    refreshLabels()
    preview.refreshMeta()
    viewer.refreshMeta()
  }
  takenTimer = window.setTimeout(() => {
    invoke<string>('read_taken', { path: f.path }).then(done, () => done(null))
  }, 150)
}

/** No capture time read is wanted any more (replaced, or another folder). */
function stopTaken() {
  clearTimeout(takenTimer)
  takenTicket++
  if (takenWanted === null) return
  takenReading.delete(takenWanted)
  takenWanted = null
  refreshLabels()
}

function fillLabel(el: HTMLDivElement, lbl: HTMLDivElement, f: FileInfo) {
  lbl.classList.remove('wait')
  if (labelMode === 'name') {
    lbl.textContent = f.name
    el.title = f.name
    return
  }
  const d = dateOf(f)
  lbl.textContent = d.short
  if (d.kind === 'wait' || d.kind === 'unknown') lbl.classList.add('wait')
  el.title = `${f.name}\n${d.about}`
}

function makeTile(s: Section, cell: number): HTMLDivElement {
  const el = document.createElement('div')
  el.className = 'tile'
  el.dataset.k = tileKey(s, cell)
  el.dataset.i = String(cell)
  const box = document.createElement('div')
  box.className = 'box'
  const lbl = document.createElement('div')
  lbl.className = 'lbl'
  el.append(box, lbl)
  if (cell < s.dirs.length) {
    const d = s.dirs[cell]
    el.classList.add('dir')
    el.dataset.path = d
    box.textContent = '📁'
    lbl.append(csMark(d), baseName(d))
    el.title = baseName(d)
  } else {
    const f = s.files[cell - s.dirs.length]
    el.dataset.path = f.path
    fillLabel(el, lbl, f)
    fillBox(el, box, f)
    if (f.path === sel) el.classList.add('sel')
    const chk = document.createElement('div')
    chk.className = 'chk'
    chk.textContent = '✓'
    chk.setAttribute('role', 'checkbox')
    lbl.before(chk)
    markPicked(el)
  }
  return el
}

function makeHeading(s: Section, block: number): HTMLDivElement {
  const el = document.createElement('div')
  el.className = 'sec-head'
  el.dataset.k = `${s.path}\n#h${block}`
  el.dataset.folder = s.path
  el.title = s.path
  el.append(...headingParts(s, block))
  return el
}

function makeNote(s: Section): HTMLDivElement {
  const el = document.createElement('div')
  el.className = 'sec-note'
  el.dataset.k = `${s.path}\n#n`
  el.dataset.folder = s.path
  el.textContent =
    s.state === 'error' ? `フォルダを読めませんでした${s.message ? `（${s.message}）` : ''}` : s.state === 'pending' ? 'フォルダの中身を読んでいます…' : s.list.length ? `RAW ${s.list.length}枚を隠しています（上の「RAW」のボタンで表示します）` : '写真がありません'
  return el
}

function place(r: Shown) {
  const { el, sec, cell } = r
  if (cell < 0) {
    el.style.width = `${scroller.clientWidth - PAD * 2}px`
    el.style.height = `${cell === -1 ? HDR : sec.state === 'ready' ? EMPTY_H : rowH}px`
    const y = cell === -1 ? sec.top + (blockTops(partOf(sec), geo())[r.block] ?? 0) : sec.top + HDR
    el.style.transform = `translate(${PAD}px, ${y}px)`
    return
  }
  const c = colOf(partOf(sec), cell, geo())
  el.style.width = `${cellW}px`
  ;(el.firstChild as HTMLDivElement).style.height = `${cellW - 8}px`
  el.style.transform = `translate(${PAD + c * (cellW + GAP)}px, ${tileY(sec, cell)}px)`
}

let lastVisible = ''
let visTimer = 0
function render() {
  const top = scroller.scrollTop
  const h = scroller.clientHeight
  const lo = top - 2 * rowH
  const hi = top + h + 3 * rowH
  const want = new Set<string>()
  const frag = document.createDocumentFragment()
  const add = (key: string, sec: Section, cell: number, make: () => HTMLDivElement, block = 0) => {
    want.add(key)
    if (rendered.has(key)) return
    const r = { el: make(), sec, cell, block }
    place(r)
    rendered.set(key, r)
    frag.append(r.el)
  }
  for (const s of sections) {
    if (s.top + s.height < lo || s.top > hi) continue
    const part = partOf(s)
    blockTops(part, geo()).forEach((y, b) => {
      if (!b || (s.top + y + HDR >= lo && s.top + y <= hi)) add(`${s.path}\n#h${b}`, s, -1, () => makeHeading(s, b), b)
    })
    const n = s.dirs.length + s.files.length
    if (s.state !== 'ready' || !n) {
      add(`${s.path}\n#n`, s, -2, () => makeNote(s))
      continue
    }
    for (const [from, to] of cellsBetween(part, geo(), lo - s.top, hi - s.top)) {
      for (let c = from; c <= to; c++) add(tileKey(s, c), s, c, () => makeTile(s, c))
    }
  }
  for (const [k, r] of rendered) {
    if (!want.has(k)) {
      r.el.remove()
      rendered.delete(k)
    }
  }
  scroller.append(frag)
  updateSticky()
  tellVisible()
  if (!colDragging) {
    growSections()
    loadVisible()
    followScroll()
    fillNext()
  }
  updateEmpty()
}

/** The photos of a folder between two heights of the list. */
function filesBetween(s: Section, y0: number, y1: number): FileInfo[] {
  const d = s.dirs.length
  return cellsBetween(partOf(s), geo(), y0 - s.top, y1 - s.top).flatMap(([a, b]) => s.files.slice(Math.max(0, a - d), Math.max(0, b + 1 - d)))
}

/** Photos of the other folders on screen without a thumbnail: the backend makes
 * them with the visible ones (the latest screen replaces the last; photos scrolled
 * past are dropped). Sent once the screen rests a moment, or every so often while
 * it keeps moving. */
let lastShown = ''
let shownTimer = 0
let shownSince = 0
function tellShown() {
  if (!curSec || !gen || colDragging) return
  const top = scroller.scrollTop
  const bottom = top + scroller.clientHeight
  const parts: { dir: string; names: string[] }[] = []
  for (const s of sections) {
    if (s === curSec || s.state !== 'ready' || !s.files.length || s.top > bottom || s.top + s.height < top) continue
    const names = filesBetween(s, top, bottom).flatMap((f) => (f.state === 0 ? [f.name] : [])) // (videos too: their frame)
    if (names.length) parts.push({ dir: s.path, names })
  }
  const key = `${gen}|${JSON.stringify(parts)}`
  if (key === lastShown) {
    // Back to what was sent: a newer screen waiting to be sent is not wanted any more.
    clearTimeout(shownTimer)
    shownTimer = 0
    return
  }
  const now = performance.now()
  if (!shownTimer) shownSince = now
  clearTimeout(shownTimer)
  const send = () => {
    shownTimer = 0
    lastShown = key
    invoke<[string, number][]>('set_shown', { gen: g, parts }).then((done) => {
      // Made meanwhile (e.g. before the folder was listed again): shown now.
      for (const [path, state] of done) {
        const at = findFile(path)
        if (!at) continue
        const f = at.sec.files[at.i]
        f.state = state
        const el = rendered.get(tileKey(at.sec, at.i + at.sec.dirs.length))?.el
        if (el) fillBox(el, el.firstChild as HTMLDivElement, f)
      }
    }, () => {})
  }
  const g = gen
  if (now - shownSince > 600) send()
  else shownTimer = window.setTimeout(send, 150)
}

/** Tells the backend which photos of the current folder are on screen, so it reads those first. */
function tellVisible() {
  tellShown()
  const s = curSec
  if (!s || s.state !== 'ready' || !files.length || colDragging) return
  const top = scroller.scrollTop
  let shown = filesBetween(s, top, top + scroller.clientHeight)
  if (!shown.length) return // not on screen
  // The backend counts in the order of the folder. By month or day the photos on
  // screen may be far apart there: those still to be made are what matters.
  if (s.groups && shown.some((f) => f.state === 0)) shown = shown.filter((f) => f.state === 0)
  const want = new Set(shown)
  let vFirst = -1
  let vLast = -1
  s.list.forEach((f, i) => {
    if (!want.has(f)) return
    if (vFirst < 0) vFirst = i
    vLast = i
  })
  const key = `${gen}:${vFirst}:${vLast}`
  if (key === lastVisible) return
  lastVisible = key
  clearTimeout(visTimer)
  const g = gen
  visTimer = window.setTimeout(() => invoke('set_visible', { gen: g, first: vFirst, last: vLast }), 30)
}

function resetGrid() {
  for (const r of rendered.values()) r.el.remove()
  rendered.clear()
  lastVisible = ''
  lastShown = ''
  switchAt = null
  tail = 0
  ends.clear()
  for (const el of seekMarks.values()) el.hidden = true
  dragAnchor = null // (a folder opened while the column is dragged starts at its top)
}

let raf = 0
scroller.addEventListener('scroll', () => {
  noticeScroll()
  if (!raf) raf = requestAnimationFrame(() => ((raf = 0), render()))
})
/** the left column's width is being dragged (the backend hears where we are once, at the end) */
let colDragging = false
/** where the screen was when that drag started */
let dragAnchor: Kept | null = null
let resizeRaf = 0
new ResizeObserver(() => {
  cancelAnimationFrame(resizeRaf)
  resizeRaf = requestAnimationFrame(() => relayout())
}).observe(scroller)

function shownAt(e: Event): Shown | undefined {
  const el = (e.target as HTMLElement).closest('.tile') as HTMLDivElement | null
  return el ? rendered.get(el.dataset.k!) : undefined
}
/** The photo or video of a tile (undefined for a subfolder). */
const fileOfShown = (r: Shown) => (r.cell >= r.sec.dirs.length ? r.sec.files[r.cell - r.sec.dirs.length] : undefined)

// One click selects (and shows it in the preview); folders still open at once,
// as they have nothing to preview. Double click (or Enter) opens.
// A double click opens only if both its clicks hit the same photo: not after a
// click that opened a folder, nor after a click on another photo.
const clicks = new ClickPairs()
scroller.addEventListener('click', (e) => {
  const r = shownAt(e)
  const f = r && fileOfShown(r)
  if (f && (e.target as HTMLElement).closest('.chk')) {
    clicks.click(null) // (nor is it half of a double click)
    album.toggle(f)
    return
  }
  if (!f) clicks.click(null)
  if (!r) return
  if (!f) openFolder(r.sec.dirs[r.cell])
  else {
    clicks.click(f.path)
    select(f.path)
  }
})
scroller.addEventListener('dblclick', (e) => {
  const r = shownAt(e)
  const f = r && fileOfShown(r)
  if (f && clicks.opens(f.path)) openItem(f)
})
scroller.addEventListener('contextmenu', (e) => {
  const r = shownAt(e)
  e.preventDefault()
  const f = r && fileOfShown(r)
  if (!f) return
  select(f.path)
  showMenu(e.clientX, e.clientY, f)
})

function openInOs(f: FileInfo) {
  invoke('open_file', { path: f.path }).catch((err) => alertStatus(String(err)))
}

/** Photos: the large view in the app. Videos: the OS app (they are not played here). */
function openItem(f: FileInfo) {
  if (f.video) openInOs(f)
  else viewer.open(f.path)
}

/** gone: the photo selected before does not exist any more (its picture must not stay). */
function select(path: string | null, scroll = false, gone = false) {
  if (path === sel) {
    if (scroll && path) ensureVisible(path)
    return
  }
  sel = path
  if (path) pinned = true // (its folder is the current one, wherever the screen goes by itself)
  for (const r of rendered.values()) if (r.cell >= 0) r.el.classList.toggle('sel', !!sel && r.el.dataset.path === sel)
  const at = path === null ? undefined : findFile(path)
  if (!at) {
    preview.show(null)
    return
  }
  if (scroll) ensureVisible(path!)
  if (at.sec !== curSec) {
    // A photo of a folder before or after: the backend moves to that folder first
    // (pictures are only read from the current folder). The picture before stays
    // meanwhile, like within a folder.
    const moved = switchCurrent(at.sec, { pin: true })
    preview.show(at.sec.files[at.i], gone)
    moved.then(() => {
      if (sel === path && curSec === at.sec) preview.show(fileOf(path) ?? null)
    })
    return
  }
  preview.show(at.sec.files[at.i], gone)
}

/** Scrolls just enough for the selected tile to be fully on screen (below the heading on top). */
function ensureVisible(path: string) {
  const at = findFile(path)
  if (!at) return
  const y = tileY(at.sec, at.i + at.sec.dirs.length)
  if (y - HDR < scroller.scrollTop) setScroll(y - HDR)
  else if (y + rowH > scroller.scrollTop + scroller.clientHeight) setScroll(y + rowH - scroller.clientHeight + PAD)
}

/** Arrow keys over the list: photos and videos only (folders open with a click),
 * on into the folders before and after. */
function moveSelection(key: string) {
  const at = sel === null ? undefined : findFile(sel)
  if (!at) {
    // First press: the first photo on screen.
    const top = scroller.scrollTop
    for (let k = partAt(tops(), top + HDR); k < sections.length; k++) {
      const s = sections[k]
      if (s.state !== 'ready' || !s.files.length) continue
      const first = filesBetween(s, top + HDR, s.top + s.height)[0]
      if (!first) continue
      select(first.path, true)
      return
    }
    return
  }
  const to = moveAcross(sections.map(partOf), { part: sections.indexOf(at.sec), file: at.i }, key, cols)
  if (to) select(sections[to.part].files[to.file].path, true)
}

const labelBtn = $<HTMLButtonElement>('label')
function updateLabelButton() {
  labelBtn.textContent = labelMode === 'name' ? '表示: ファイル名' : '表示: 撮影日'
}
updateLabelButton()
labelBtn.addEventListener('click', () => {
  labelMode = labelMode === 'name' ? 'date' : 'name'
  save('label', labelMode)
  updateLabelButton()
  refreshLabels()
  maybeFillDates()
})

function refreshLabels() {
  for (const r of rendered.values()) {
    const f = r.cell >= 0 ? fileOfShown(r) : undefined
    if (f) fillLabel(r.el, r.el.lastChild as HTMLDivElement, f)
  }
}

/** Old thumbnails (from before capture times were kept) get theirs looked up, once
 * the current folder's thumbnails are done. Only when the times are shown. The other
 * folders on screen follow, one after another (a short last folder never becomes the
 * current one). */
function maybeFillDates() {
  if (curSec && !(filling?.gen === gen && filling.path === cur)) curSec.toLook = true
  fillNext()
}
/** the folder whose capture times are being looked up */
let filling: { gen: number; path: string } | null = null
function fillNext() {
  if ((labelMode !== 'date' && groupMode === 'folder') || !curSec || !gen) return
  if (filling) {
    if (filling.gen === gen) return
    // (Stopped when the current folder changed: its turn comes again.)
    const s = sectionOf(filling.path)
    if (s && s !== curSec) s.toLook = true
    filling = null
  }
  const top = scroller.scrollTop
  const bottom = top + scroller.clientHeight
  const wants = (s: Section) => s.toLook && s.state === 'ready' && s.files.some((f) => f.taken === null && f.state !== 0)
  const s = wants(curSec) ? curSec : sections.find((s) => s !== curSec && s.top <= bottom && s.top + s.height >= top && wants(s))
  if (!s) return
  s.toLook = false
  const mine = (filling = { gen, path: s.path })
  if (s === curSec) {
    datesPending = true
    refreshLabels()
  }
  invoke('fill_dates', mine).catch(() => {
    if (filling === mine) filling = null
  })
}

function handleDates(d: { gen: number; path: string; items: [string, string][]; done?: boolean }) {
  const s = sectionOf(d.path)
  for (const [path, taken] of d.items) {
    const f = s?.all.get(path)
    if (f && f.taken === null && f.state !== 0) f.taken = taken // (state 0: its thumbnail brings it)
  }
  if (d.done) {
    filling = null
    if (d.path === cur) datesPending = false
    if (s) s.looked = true
  }
  if (s) datesCame(s)
  if (d.done) fillNext()
  refreshLabels()
  preview.refreshMeta()
}

// What the headings stand for. Remembered.
const groupEl = $<HTMLDivElement>('group')
function updateGroupButtons() {
  for (const b of groupEl.querySelectorAll('button')) b.setAttribute('aria-pressed', String(b.dataset.g === groupMode))
}
updateGroupButtons()
groupEl.addEventListener('click', (e) => {
  const m = (e.target as HTMLElement).closest('button')?.dataset.g as GroupMode | undefined
  if (!m || m === groupMode) return
  groupMode = m
  save('group', m)
  updateGroupButtons()
  rearrange(sections)
  maybeFillDates()
})

// Camera RAW files: in the list, or left out of it. Remembered.
const rawBtn = $<HTMLButtonElement>('raw')
function updateRawButton() {
  rawBtn.textContent = rawShown ? 'RAW: 表示中' : 'RAW: 非表示'
  rawBtn.setAttribute('aria-pressed', String(rawShown))
}
updateRawButton()
rawBtn.addEventListener('click', (e) => {
  // (pressed with the mouse: Enter next is for the photos, not for this button again)
  if (e.detail) scroller.focus({ preventScroll: true })
  hideMenu()
  clicks.reset()
  // A RAW file selected goes out of the list: nothing that cannot be seen stays selected.
  if (rawShown && fileOf(sel)?.raw) select(null)
  rawShown = !rawShown
  save('raw', rawShown ? 'show' : 'hide')
  updateRawButton()
  invoke('set_raw', { show: rawShown }).then(() => {
    cs.newRound()
    for (const s of sections) cs.refresh(s.path)
  })
  ends.clear()
  if (rawShown && files.length !== curSec?.list.length) openedAt = performance.now() // (the time shown is that of what is made now)
  rearrange(sections)
  if (rawShown) fillGaps()
  updateStatus()
  maybeFillDates()
})
/** Folders passed over, between two shown, because they had only RAW files. */
function fillGaps() {
  for (let k = 0; k + 1 < sections.length; k++) {
    const r = nextPhotoFolder(sections[k].path, 1, tree.root, knownK)
    if (!r || !('path' in r) || sectionOf(r.path)) continue
    const s = newSection(r.path)
    relayout(() => sections.splice(k + 1, 0, s))
    const out = peeked.get(r.path)
    if (out) fillSection(s, out.dirs, out.files)
    else peek(s)
  }
}

const zoom = $<HTMLInputElement>('zoom')
zoom.value = String(tileW)
zoom.addEventListener('input', () => {
  save('zoom', zoom.value)
  resetGrid()
  // (the same photo stays at the top)
  relayout(() => (tileW = Number(zoom.value)))
})

// ------------------------------------------------------------------ status

function updateEmpty() {
  let msg = ''
  // (Being read, could not be read, no photos: said under each folder's heading.)
  if (!cur) msg = '左上の「フォルダを選ぶ」から写真のフォルダを選んでください'
  empty.textContent = msg
  empty.style.display = msg ? 'flex' : 'none'
}

const sec = (ms: number) => (ms / 1000).toFixed(ms < 1000 ? 2 : ms < 10000 ? 1 : 0) + '秒'

function updateStatus() {
  const parts: string[] = []
  if (listing === 'cached') parts.push('前回の一覧を表示中・確認しています…')
  else if (listing === 'fresh') parts.push(`一覧 ${sec(listMs)}`)
  if (files.length) {
    const done = files.reduce((a, f) => a + (f.state !== 0 ? 1 : 0), 0)
    if (done < files.length) {
      finishedMs = 0
      parts.push(`サムネイル ${done} / ${files.length}`)
    } else {
      if (!finishedMs && openedAt) finishedMs = performance.now() - openedAt
      parts.push(`${files.length}枚 ✓ ${finishedMs ? sec(finishedMs) : ''}`)
    }
  }
  statusEl.textContent = parts.join('  ·  ')
}

function alertStatus(msg: string) {
  statusEl.textContent = msg
}

// ------------------------------------------------------------------ folders

/** The current folder's contents (cached, or just read). */
function applyListing(l: ListingOut) {
  const s = curSec
  if (!s || s.path !== l.path) return
  // Results that happened after this listing was made (it was on its way meanwhile).
  const at = new Map(l.files.map((f, i) => [f.path, i]))
  for (const t of lateStates.values()) {
    const i = at.get(t[0])
    if (i !== undefined && t[2] > l.seq) applyResult(l.files[i], t)
  }
  fillSection(s, l.dirs, l.files)
  updateStatus()
  tree.setChildren(l.path, l.dirs)
  maybeShowHeicNotice(files)
  // The selection stays if the photo is still there (the preview follows its new
  // data); a selection in another folder is not touched.
  if (sel !== null && parentOf(sel) === l.path) {
    if (index.has(sel)) preview.show(fileOf(sel)!)
    else {
      sel = null
      // (Deleted or moved: the one after it is selected next, without an empty box between.)
      if (!nextComes) preview.show(null)
    }
  }
  maybeFillDates()
}

// ------------------------------------------------------------------ HEIC notice (Windows)

/** Shown at most once per launch, for the first folder with HEIC files. */
let heicNoticeDone = false
let heicSupport: Promise<HeicSupport> | null = null

async function maybeShowHeicNotice(list: FileInfo[]) {
  if (heicNoticeDone) return
  const path = cur
  heicSupport ??= invoke<HeicSupport>('heic_support').catch(() => ({ status: 'unsupported' as const, detail: '', code: '' }))
  const support = await heicSupport
  // The user may have moved to another folder while the check was running.
  if (path !== cur || heicNoticeDone) return
  const n = heicNotice(support, list.map((f) => f.name))
  if (!n) return
  heicNoticeDone = true
  $('notice-text').textContent = n.text
  const links = $('notice-links')
  links.textContent = ''
  for (const p of n.stores) {
    const b = document.createElement('button')
    b.textContent = `${storeLabel[p]}を開く`
    b.addEventListener('click', () =>
      invoke('open_store', { product: p }).catch(() => ($('notice-text').textContent = `${n.text} ${storeFailedText}`)),
    )
    links.append(b)
  }
  $('notice').hidden = false
}
$('notice-close').addEventListener('click', () => ($('notice').hidden = true))

function handleListing(l: ListingOut) {
  if (l.gen !== gen) return
  listing = 'fresh'
  listMs = l.list_ms
  applyListing(l)
  cs.refresh(l.path) // the listing was just stored in the cache
}

function applyResult(f: FileInfo, t: ThumbItem) {
  f.state = t[1]
  // The thumbnail URL changes with the real size/time, so the WebView never shows an
  // image it kept from an older version of the file.
  if (t[3] !== null) f.size = t[3]
  if (t[4] !== null) f.mtime = t[4]
  if (t[5] !== null) f.dur = t[5]
  if (t[6] !== null && t[6] !== undefined) f.taken = t[6]
}

function handleThumbs(t: ThumbsOut) {
  if (t.gen !== gen) return
  const touched = new Set<Section>()
  for (const item of t.items) {
    lateStates.set(item[0], item)
    album.thumb(item)
    // (also photos of other folders on screen, see tellShown)
    const at = findFile(item[0])
    if (!at) {
      // (a RAW file just hidden: kept for when it is shown again)
      const f = sectionOf(parentOf(item[0]))?.all.get(item[0])
      if (f) applyResult(f, item)
      continue
    }
    const f = at.sec.files[at.i]
    applyResult(f, item)
    touched.add(at.sec)
    const el = rendered.get(tileKey(at.sec, at.i + at.sec.dirs.length))?.el
    if (el) {
      fillBox(el, el.firstChild as HTMLDivElement, f)
      fillLabel(el, el.lastChild as HTMLDivElement, f)
    }
    if (at.sec !== curSec) {
      cs.refresh(at.sec.path)
      continue
    }
    if (item[0] === sel) preview.update(f)
    viewer.update(item[0])
  }
  touched.forEach(datesCame)
  updateStatus()
  csRefreshCurrent()
  if (t.done === t.total) maybeFillDates()
}

function dispatch(kind: 'listing' | 'thumbs' | 'confirmed' | 'error' | 'dates', payload: any) {
  if (payload.gen > gen) {
    early.push({ kind, payload }) // belongs to the folder we're just opening
    return
  }
  if (payload.gen !== gen) return
  if (kind === 'listing') handleListing(payload)
  else if (kind === 'thumbs') handleThumbs(payload)
  else if (kind === 'dates') handleDates(payload)
  else if (kind === 'confirmed') {
    listing = 'fresh'
    listMs = payload.list_ms
    updateStatus()
  } else if (kind === 'error') {
    if (listing === 'cached') {
      alertStatus(`フォルダに接続できません（前回の一覧を表示中）: ${payload.message}`)
    } else {
      listing = 'error'
      if (curSec) sectionError(curSec, payload.message)
      updateStatus()
    }
  }
}

/** The folders before and after come from the folder list: the folders above
 * this one there (up to the top of the list) get their subfolders, if not known
 * yet (from the cache when it has them), so the list can go on. */
async function knowSiblings(path: string) {
  const root = tree.root
  if (!root || path === root || !isUnder(path, root)) return
  const chain: string[] = []
  for (let p = parentOf(path); p && isUnder(p, root); p = parentOf(p)) {
    chain.unshift(p)
    if (p === root) break
  }
  for (const p of chain) {
    const n = tree.nodes.get(p)
    if (n && n.children !== null) continue
    try {
      tree.setChildren(p, await invoke<string[]>('list_subdirs', { path: p }))
    } catch {
      return
    }
  }
  tree.select(tree.selected ?? path)
  queueRender()
}

let opening = 0
/** Opens a folder (folder list, a subfolder tile, ↑, ↻, a dropped folder). One
 * already in the photo list (the folders before and after) is scrolled to. */
async function openFolder(path: string, opts: { reroot?: boolean; reload?: boolean } = {}) {
  const there = sectionOf(path)
  if (there && !opts.reload && !opts.reroot) {
    // (stays the current one even if the end of the list keeps it from the top)
    tail = tailFor(there.top)
    spacer.style.height = `${contentH + tail}px`
    setScroll(there.top)
    render()
    if (there !== curSec) switchCurrent(there, { pin: true })
    pinned = true
    return
  }
  viewer.close(false)
  sel = null
  preview.show(null)
  clicks.reset()
  // Folders that could not be read are tried again; ↻ reads every folder again.
  unreadable.clear()
  ends.clear()
  seeking.clear() // (a search still waiting for the drive does not hold up the new list)
  if (opts.reload) {
    known.clear()
    peeked.clear()
  }
  sections = [newSection(path, true)]
  curSec = sections[0] // (gets its contents from open_folder, not from peek)
  resetGrid()
  layout()
  setScroll(0)
  pinned = true
  render()
  statusEl.textContent = ''
  await switchCurrent(sections[0], opts)
}

/** The backend moves to another folder of the list (scrolled to, or a photo of it
 * selected): its thumbnails are made, the folder list and the bar follow. The
 * folder left stops being worked on (its thumbnails stay as far as they got). */
let switching: { s: Section; p: Promise<void> } | null = null
function switchCurrent(s: Section, opts: { reroot?: boolean; pin?: boolean } = {}): Promise<void> {
  if (opts.pin) pinned = true
  // Already on its way there (e.g. a click, then a double click opening the large view).
  if (switching && switching.s === s && curSec === s && !opts.reroot) return switching.p
  const p = doSwitch(s, opts)
  switching = { s, p }
  p.finally(() => switching?.p === p && (switching = null))
  return p
}
async function doSwitch(s: Section, opts: { reroot?: boolean } = {}) {
  const ticket = ++opening
  const path = s.path
  curSec = s
  cur = path
  dirs = s.dirs
  files = s.files
  index = s.index
  save('last', path)
  hideMenu()
  // (no clicks.reset: a double click whose first click selected a photo of this folder still opens it)
  stopTaken()
  datesPending = false
  pathEl.textContent = path
  pathEl.title = path
  // Marks may be out of date now (the last folder's final thumbnails, cache limit):
  // they keep showing and are refreshed as they are drawn again.
  cs.newRound()
  const bar = $<HTMLSpanElement>('cs')
  bar.dataset.cs = path
  csApply(bar, cs.get(path))
  $<HTMLButtonElement>('up').disabled = parentOf(path) === null
  if (opts.reroot || !tree.root || !isUnder(path, tree.root)) tree.setRoot(path)
  tree.select(path)
  knowSiblings(path)

  lateStates = new Map()
  listing = s.state === 'ready' ? 'cached' : 'loading'
  listMs = 0
  finishedMs = 0
  openedAt = performance.now()
  lastVisible = ''
  lastShown = ''
  updateStatus()

  let res: OpenResult
  try {
    res = await invoke<OpenResult>('open_folder', { path })
  } catch (e) {
    if (ticket !== opening) return
    listing = 'error'
    sectionError(s, String(e))
    return
  }
  if (ticket !== opening) return
  gen = res.gen
  if (res.cached) {
    listing = 'cached'
    applyListing(res.cached)
  }
  const pending = early.filter((e) => e.payload.gen === gen)
  early = early.filter((e) => e.payload.gen > gen)
  for (const e of pending) dispatch(e.kind, e.payload)
  render() // (the backend hears what is on screen)
}

listen<ListingOut>('listing', (e) => dispatch('listing', e.payload))
listen<ThumbsOut>('thumbs', (e) => dispatch('thumbs', e.payload))
listen<{ gen: number; list_ms: number }>('listing-confirmed', (e) => dispatch('confirmed', e.payload))
listen<{ gen: number; message: string }>('listing-error', (e) => dispatch('error', e.payload))
listen<{ gen: number; path: string; items: [string, string][]; done?: boolean }>('dates', (e) => dispatch('dates', e.payload))
listen<{ path: string; dirs: string[] }>('subdirs', (e) => tree.setChildren(e.payload.path, e.payload.dirs))

// ------------------------------------------------------------------ folder cache status

const CS_TEXT: Record<CacheStatus, string> = {
  full: 'サムネイル: 全部キャッシュ済み',
  partial: 'サムネイル: 一部だけキャッシュ済み',
  none: 'サムネイル: まだ',
  empty: '写真なし',
}

function csApply(el: HTMLElement, st: CacheStatus | undefined) {
  el.className = `cs cs-${st ?? 'unknown'}`
  el.title = st ? CS_TEXT[st] : ''
}

const cs = new CacheStatusStore(
  (paths) => invoke<CacheStatus[]>('folder_status', { paths }),
  (paths) => {
    const changed = new Set(paths)
    for (const el of document.querySelectorAll<HTMLElement>('[data-cs]')) {
      const p = el.dataset.cs!
      if (changed.has(p)) csApply(el, cs.get(p))
    }
  },
)

/** A small mark for a folder: its last known status, refreshed in the background. */
function csMark(path: string): HTMLSpanElement {
  const el = document.createElement('span')
  el.dataset.cs = path
  csApply(el, cs.get(path))
  return el
}

/** The current folder's status changes while thumbnails are made: ask again, at most once a second. */
let csCurTimer = 0
function csRefreshCurrent() {
  if (csCurTimer) return
  csCurTimer = window.setTimeout(() => {
    csCurTimer = 0
    if (cur) cs.refresh(cur)
  }, 1000)
}

// ------------------------------------------------------------------ tree

/** The backend knows the folder at the top of the tree. */
let rootSet: Promise<void> = Promise.resolve()

type TNode = { path: string; children: string[] | null; open: boolean }

const tree = new (class {
  root: string | null = null
  nodes = new Map<string, TNode>()
  selected: string | null = null
  el = $<HTMLDivElement>('tree')

  setRoot(path: string) {
    this.root = path
    save('root', path)
    // (photos can be moved and deleted only inside it)
    rootSet = invoke('set_root', { path }).then(() => {}, () => {})
    if (!this.nodes.has(path)) this.nodes.set(path, { path, children: null, open: true })
    this.nodes.get(path)!.open = true
    this.render()
  }
  select(path: string) {
    this.selected = path
    // open every ancestor so the selection is visible
    let p: string | null = parentOf(path)
    while (p && this.root && isUnder(p, this.root)) {
      const n = this.nodes.get(p)
      if (n) n.open = true
      p = parentOf(p)
    }
    const n = this.nodes.get(path)
    if (n) n.open = true
    this.render()
    this.el.querySelector('.node.sel')?.scrollIntoView({ block: 'nearest' })
  }
  setChildren(path: string, names: string[]) {
    cs.refresh(path) // its listing was just stored: e.g. "no photos" is known now
    let n = this.nodes.get(path)
    if (!n) {
      if (!this.root || !isUnder(path, this.root)) return
      n = { path, children: null, open: path === this.selected }
      this.nodes.set(path, n)
    }
    n.children = names.map((d) => join(path, d))
    for (const c of n.children) if (!this.nodes.has(c)) this.nodes.set(c, { path: c, children: null, open: false })
    this.render()
  }
  async toggle(path: string) {
    const n = this.nodes.get(path)
    if (!n) return
    n.open = !n.open
    this.render()
    if (n.open && n.children === null) {
      try {
        const names = await invoke<string[]>('list_subdirs', { path })
        this.setChildren(path, names)
      } catch {
        n.children = []
        this.render()
      }
    }
  }
  render() {
    const frag = document.createDocumentFragment()
    const walk = (p: string, depth: number) => {
      const n = this.nodes.get(p)
      if (!n) return
      const row = document.createElement('div')
      row.className = 'node' + (p === this.selected ? ' sel' : '') + (p === dropOn ? ' drop' : '')
      row.style.paddingLeft = `${4 + depth * 14}px`
      row.dataset.path = p
      const tw = document.createElement('span')
      tw.className = 'tw'
      tw.textContent = n.children && n.children.length === 0 ? '' : n.open ? '▼' : '▶'
      const nm = document.createElement('span')
      nm.className = 'nm'
      nm.textContent = baseName(p)
      row.title = p
      row.append(tw, csMark(p), nm)
      frag.append(row)
      if (n.open && n.children) for (const c of n.children) walk(c, depth + 1)
    }
    if (this.root) walk(this.root, 0)
    this.el.replaceChildren(frag)
    if (drag?.on) aim() // (another folder may be under the pointer now)
  }
})()

$('tree').addEventListener('click', (e) => {
  const row = (e.target as HTMLElement).closest('.node') as HTMLDivElement | null
  if (!row) return
  const path = row.dataset.path!
  if ((e.target as HTMLElement).classList.contains('tw')) tree.toggle(path)
  else openFolder(path)
})

// ------------------------------------------------------------------ toolbar

$('pick').addEventListener('click', async () => {
  const sel = await openDialog({ directory: true, multiple: false, defaultPath: cur ?? undefined })
  if (typeof sel === 'string') openFolder(sel, { reroot: true })
})
$('up').addEventListener('click', () => {
  if (!cur) return
  const p = parentOf(cur)
  if (p) openFolder(p, { reroot: !!tree.root && !isUnder(p, tree.root) })
})
$('reload').addEventListener('click', () => cur && openFolder(cur, { reload: true }))

document.addEventListener('keydown', (e) => {
  if (question) return question.key(e)
  if (drag?.on) {
    if (e.key === 'Escape') endDrag(false)
    e.preventDefault()
    return
  }
  if ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key === 'z') {
    e.preventDefault()
    if (canUndo) undoMove()
    return
  }
  if (!$('menu').hidden && e.key === 'Escape') {
    hideMenu()
    return
  }
  if (e.key.startsWith('Arrow')) hideMenu() // (it is about the photo it was opened for)
  if (viewer.isOpen()) {
    viewer.key(e)
    return
  }
  const plain = !e.metaKey && !e.ctrlKey && !e.altKey
  if (plain && ['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(e.key)) {
    e.preventDefault()
    moveSelection(e.key)
    return
  }
  if (plain && e.key === 'Enter' && sel !== null) {
    if (e.repeat) {
      e.preventDefault() // held down: open once, not once per repeat
      return
    }
    const f = fileOf(sel)
    if (f) {
      e.preventDefault()
      openItem(f)
    }
    return
  }
  if ((e.key === 'Backspace' || (e.key === 'ArrowUp' && (e.metaKey || e.altKey))) && cur) {
    e.preventDefault()
    $('up').click()
  }
  if (e.key === 'F5' || ((e.metaKey || e.ctrlKey) && e.key === 'r')) {
    e.preventDefault()
    $('reload').click()
  }
})

// Drop a folder on the window to open it.
getCurrentWebview().onDragDropEvent((e) => {
  if (e.payload.type !== 'drop' || !e.payload.paths.length) return
  const p = e.payload.paths[0]
  const looksLikeFile = looksLikeMediaFile(p)
  openFolder(looksLikeFile ? parentOf(p) ?? p : p, { reroot: true })
})

// ------------------------------------------------------------------ cache footer

async function refreshCacheInfo() {
  const info = await invoke<{ bytes: number; limit: number; location: string }>('cache_info')
  const mb = (b: number) => (b >= 1e9 ? (b / 1024 ** 3).toFixed(2) + ' GB' : Math.round(b / 1024 ** 2) + ' MB')
  const el = $('cache')
  el.replaceChildren()
  const s = document.createElement('span')
  s.textContent = `キャッシュ ${mb(info.bytes)} / ${mb(info.limit)}`
  s.title = info.location
  const b = document.createElement('button')
  b.textContent = '消す'
  b.title = 'サムネイルのキャッシュを消します（写真そのものは消えません）'
  b.onclick = async () => {
    if (await ask('サムネイルのキャッシュを消しますか？\n写真そのものは消えません。', { title: 'PonPonThumbs', kind: 'warning' })) {
      await invoke('clear_cache')
      refreshCacheInfo()
      if (cur) openFolder(cur, { reload: true }) // (thumbnails made again)
    }
  }
  el.append(s, b)
}
setInterval(refreshCacheInfo, 10000)
refreshCacheInfo()

// ------------------------------------------------------------------ preview (bottom left)

/** URL of a picture for viewing, made from the whole file (see view_response).
 * `ch`: "p" preview / "v" large view / "n" read ahead; a newer request on a channel
 * cancels the older. */
function viewUrl(f: FileInfo, max: number, ch: string) {
  return convertFileSrc(f.path, 'view') + `?max=${max}&ch=${ch}&g=${gen}&v=${f.size}-${f.mtime}`
}

/** Pixels needed for a box (device pixels, in steps so small changes reuse the image). */
function neededPx(w: number, h: number, limit: number) {
  const px = Math.max(w, h) * (window.devicePixelRatio || 1)
  return Math.min(limit, Math.max(256, Math.ceil(px / 256) * 256))
}

/** The date line of the preview and the large view: the date only (capture date,
 * else the file's); which one it is is said under the mouse. */
function dateText(f: FileInfo): { text: string; about: string } {
  const d = dateOf(f)
  return { text: d.long, about: d.about }
}

/** What both picture boxes need (see picture.ts). */
const pictureEnv = {
  url: viewUrl,
  thumb: thumbUrl,
  busy: () => switching?.p ?? null,
  stop: (ch: string) => void invoke('cancel_view', { ch }).catch(() => {}),
}
/** The photos next to this one in `list`, the likeliest first (the way last gone),
 * of the current folder: pictures are only read from there. */
function neighbours(list: FileInfo[], f: FileInfo, way: number): FileInfo[] {
  if (parentOf(f.path) !== cur) return []
  const i = list.findIndex((x) => x.path === f.path)
  if (i < 0) return []
  const near = [list[i + way], list[i - way]]
  // It may be deleted or moved now, with what has the same name: the one after these too.
  const stem = (x: FileInfo) => x.name.replace(/\.[^.]*$/, '')
  if (opBusy) near.unshift(list.slice(i + 1).find((x) => stem(x) !== stem(f))!)
  return [...new Set(near.filter((x) => !!x))]
}

const preview = new (class {
  box = $<HTMLDivElement>('pv-box')
  nameEl = $<HTMLDivElement>('pv-name')
  dateEl = $<HTMLDivElement>('pv-date')
  f: FileInfo | null = null
  /** the way the selection last went in its folder */
  way = 1
  pic = new PictureBox<FileInfo>(
    this.box,
    'p',
    {
      ...pictureEnv,
      need: () => neededPx(this.box.clientWidth, this.box.clientHeight, 2048),
      // (Only once the folder's thumbnails are done: they come first.)
      ahead: (f) => (viewer.isOpen() || (!opBusy && files.some((x) => x.state === 0)) ? [] : neighbours(files, f, this.way)),
      failed: (f) => (f.video ? '▶ この動画の絵は出せません' : 'この写真は表示できません'),
      mark: (f) => {
        if (f.raw) return rawBadge()
        if (!f.video) return null
        const badge = document.createElement('div')
        badge.className = 'vbadge'
        badge.textContent = f.dur !== null ? `▶ ${formatDuration(f.dur)}` : '▶'
        return badge
      },
    },
    true,
  )

  show(f: FileInfo | null, gone = false) {
    if (f && this.f && f.path !== this.f.path) {
      const [a, b] = [findFile(this.f.path), findFile(f.path)]
      if (a && b) this.way = (sections.indexOf(b.sec) - sections.indexOf(a.sec) || b.i - a.i) < 0 ? -1 : 1
    }
    this.f = f
    // Before the text: an unread capture time shows "reading", not "could not read".
    if (f) readTaken(f)
    this.refreshMeta()
    if (!f) {
      const e = document.createElement('div')
      e.id = 'pv-empty'
      e.textContent = '写真を選ぶとここに表示します'
      this.pic.clear(e)
    } else if (!viewer.isOpen()) this.pic.show(f, gone)
    else {
      this.pic.f = f // (read when the large view is closed)
      if (gone) this.pic.face()
    }
  }

  /** The selected file's data changed (thumbnail made, size learned). */
  update(f: FileInfo) {
    this.show(f)
  }

  /** The large view opens (it reads now) / was closed. */
  pause() {
    this.pic.cancel()
    this.pic.dropNear()
  }
  resume() {
    if (this.f) this.pic.show(this.f)
    this.pic.resume()
  }
  resized() {
    if (!viewer.isOpen()) this.pic.resized()
  }

  refreshMeta() {
    const f = this.f
    this.nameEl.textContent = f ? f.name : ''
    this.nameEl.title = f ? f.path : ''
    if (!f) {
      this.dateEl.textContent = ''
      return
    }
    const d = dateText(f)
    const dur = f.video && f.dur !== null ? `  ·  ▶ ${formatDuration(f.dur)}` : ''
    this.dateEl.textContent = d.text + dur
    this.dateEl.title = d.about
  }
})()

// The left column: its width (the line between it and the photos) and the
// preview's height (the line above the preview). Both remembered.
// - The preview's height follows the column's width (a ratio), so widening the
//   column makes landscape and portrait pictures bigger. The height line sets
//   the ratio. The tree keeps a minimum height; when the window is small the
//   preview gives way, and comes back when it grows (from the ratio).
// - Width: double click goes back to the first width (and the preview to its
//   height for it). CSS keeps the tree readable and the photo list usable.
// - While dragging only tiles move: the preview's sharper picture and the
//   backend's "on screen" list wait until the line is let go. Esc cancels.
{
  const side = $<HTMLElement>('side')
  const pv = $<HTMLDivElement>('preview')
  const sideW = () => side.getBoundingClientRect().width
  const setW = (w: number | null) => (w ? side.style.setProperty('--sidew', `${w}px`) : side.style.removeProperty('--sidew'))
  const setH = (h: number) => pv.style.setProperty('--pvh', `${h}px`)
  // As wanted: CSS fits it to the window (so it comes back when the window grows).
  const storedW = storedNumber(localStorage.getItem('sideW'))
  if (storedW) setW(storedW)
  // (Before the ratio, the height itself was kept: turned into a ratio once, and
  // kept as one at once, or a wider column would lose it at the next start.)
  let ratio = storedNumber(localStorage.getItem('previewR')) ?? PV_RATIO
  const oldH = storedNumber(localStorage.getItem('previewH'))
  if (oldH && !storedNumber(localStorage.getItem('previewR'))) {
    ratio = oldH / sideW()
    save('previewR', String(ratio))
  }
  const fit = () => setH(previewHeight(ratio, sideW(), side.clientHeight))
  fit()

  // A line dragged with the pointer (also synthetic ones, as in the UI check).
  function dragLine(handle: HTMLElement, opts: { start(): void; move(dx: number, dy: number): void; end(moved: boolean): void; cancel(): void; cursor: string }) {
    let x0 = 0
    let y0 = 0
    let id: number | null = null
    let moved = false
    const stop = (e: { pointerId: number } | null) => {
      id = null
      if (e && handle.hasPointerCapture(e.pointerId)) handle.releasePointerCapture(e.pointerId)
      handle.classList.remove('drag')
      document.body.classList.remove(opts.cursor)
      window.removeEventListener('keydown', onKey, true)
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || id === null) return
      e.preventDefault()
      e.stopPropagation()
      const p = id
      stop({ pointerId: p })
      opts.cancel()
    }
    handle.addEventListener('pointerdown', (e) => {
      if (e.button !== 0) return
      e.preventDefault()
      x0 = e.clientX
      y0 = e.clientY
      id = e.pointerId
      moved = false
      try {
        handle.setPointerCapture(e.pointerId)
      } catch {
        // (not a real pointer, e.g. the UI check: moves still reach the handle)
      }
      handle.classList.add('drag')
      document.body.classList.add(opts.cursor)
      window.addEventListener('keydown', onKey, true)
      opts.start()
    })
    handle.addEventListener('pointermove', (e) => {
      if (e.pointerId !== id) return
      if (e.clientX !== x0 || e.clientY !== y0) moved = true
      opts.move(e.clientX - x0, e.clientY - y0)
    })
    const end = (e: PointerEvent) => {
      if (e.pointerId !== id) return
      stop(e)
      opts.end(moved)
    }
    handle.addEventListener('pointerup', end)
    handle.addEventListener('pointercancel', end)
  }

  // Width.
  let startW = 0
  /** the wanted width before the drag (CSS may show it narrower in a small window) */
  let startWanted = ''
  const settled = () => {
    relayout()
    colDragging = false
    dragAnchor = null
    render() // now tells the backend what is on screen
    preview.resized()
  }
  const sideHandle = $<HTMLDivElement>('side-handle')
  dragLine(sideHandle, {
    cursor: 'col-drag',
    start() {
      startW = sideW()
      startWanted = side.style.getPropertyValue('--sidew')
      colDragging = true
      dragAnchor = null
    },
    move(dx) {
      setW(clampSide(startW + dx, window.innerWidth))
      fit()
    },
    // Only a real change is remembered (a click on the line in a small window
    // must not make the column narrow for good).
    end(moved) {
      if (moved) save('sideW', String(Math.round(sideW())))
      settled()
    },
    cancel() {
      if (startWanted) side.style.setProperty('--sidew', startWanted)
      else setW(null)
      fit()
      settled()
    },
  })
  sideHandle.addEventListener('dblclick', () => {
    setW(null)
    save('sideW', '')
    fit()
    settled()
  })

  // Height (sets the ratio).
  let startH = 0
  let startRatio = ratio
  dragLine($<HTMLDivElement>('pv-handle'), {
    cursor: 'row-drag',
    start() {
      startH = pv.getBoundingClientRect().height
      startRatio = ratio
    },
    move(_dx, dy) {
      setH(Math.round(Math.max(PV_MIN, Math.min(startH - dy, side.clientHeight - PV_ROOM))))
    },
    end(moved) {
      if (!moved) return
      ratio = pv.getBoundingClientRect().height / sideW()
      save('previewR', String(ratio))
      preview.resized()
    },
    cancel() {
      ratio = startRatio
      fit()
    },
  })

  // Window resized: the column and the room for the preview may have changed.
  let t = 0
  window.addEventListener('resize', () => {
    fit()
    clearTimeout(t)
    t = window.setTimeout(() => preview.resized(), 300)
  })
}
/** Something is done with the photo seen in the preview or the large view: on a slow
 * drive that may still be the one before. The one meant is put on screen first. */
async function withFace(pic: PictureBox<FileInfo>, run: (f: FileInfo) => void) {
  const f = pic.f
  if (!f) return
  await pic.face()
  if (pic.f?.path === f.path) run(pic.f)
}
$('preview').addEventListener('dblclick', () => {
  withFace(preview.pic, openItem)
})
$('preview').addEventListener('contextmenu', (e) => {
  e.preventDefault()
  withFace(preview.pic, (f) => showMenu(e.clientX, e.clientY, f))
})

// ------------------------------------------------------------------ large view

const viewer = new (class {
  el = $<HTMLDivElement>('viewer')
  stage = $<HTMLDivElement>('vw-stage')
  path: string | null = null
  /** the way last gone */
  way = 1
  pic = new PictureBox<FileInfo>(
    this.stage,
    'v',
    {
      ...pictureEnv,
      need: () => neededPx(this.stage.clientWidth, this.stage.clientHeight, 4096),
      // (While thumbnails are still made, only the one that comes next.)
      ahead: (f) => (this.isOpen() ? neighbours(files.filter((x) => !x.video), f, this.way).slice(0, opBusy || !files.some((x) => x.state === 0) ? 3 : 1) : []),
      name: (f) => f.name,
      failed: () => 'この写真は表示できません（「OSのアプリで開く」で開けることがあります）',
      shown: () => this.seen(),
    },
    false,
  )

  /** Its first picture is there: the large view takes the place of the list. */
  seen() {
    this.el.classList.remove('opening')
  }

  /** The data of a photo changed (thumbnail result): a read that waited for its size starts. */
  update(path: string) {
    const f = path === this.path ? fileOf(path) : undefined
    if (!f || !this.isOpen()) return
    this.refreshMeta()
    if (curSec === sectionOf(parentOf(path)) && !switching) this.pic.show(f)
  }

  refreshMeta() {
    const f = fileOf(this.path)
    if (!this.isOpen() || !f) return
    const d = dateText(f)
    $('vw-date').textContent = d.text
    $('vw-date').title = d.about
  }

  isOpen() {
    return !this.el.hidden
  }

  /** Photos in list order, across the folders shown (videos open in the OS app,
   * so they are skipped). */
  photos() {
    return sections.flatMap((s) => (s.state === 'ready' ? s.files.filter((f) => !f.video) : []))
  }

  /** Is there a folder before / after the ones shown that may have more photos? */
  more(d: number): boolean {
    const edge = d > 0 ? sections[sections.length - 1] : sections[0]
    if (!edge) return false
    return edge.state === 'pending' || nextPhotoFolder(edge.path, d, tree.root, knownK) !== null
  }

  /** That folder (listing the folders on the way if needed). */
  async moreFolder(d: number): Promise<Section | null> {
    const edge = d > 0 ? sections[sections.length - 1] : sections[0]
    if (!edge) return null
    if (edge.state === 'pending') return edge
    return seek(d, true)
  }

  /** Opened, but its first picture is not there yet: the list is still seen. */
  opening() {
    return this.isOpen() && this.el.classList.contains('opening')
  }

  open(path: string) {
    if (!findFile(path)) return
    hideMenu()
    preview.pause()
    // The list stays on screen until the picture is there, however long that takes (a
    // small note says so): never black first and then the photo.
    this.el.classList.add('opening')
    this.el.hidden = false
    this.go(path)
  }

  go(path: string, gone = false) {
    const at = findFile(path)
    if (!at) return
    const f = at.sec.files[at.i]
    this.path = path
    // Which photo it is, at once (its picture comes when it is ready).
    const list = this.photos()
    const k = list.findIndex((p) => p.path === path)
    // Counted in its folder (named when the list goes on into other folders).
    const own = at.sec.files.filter((p) => !p.video)
    const name = sections.length > 1 ? `${baseName(at.sec.path)}  ` : ''
    $('vw-count').textContent = `${name}${own.findIndex((p) => p.path === path) + 1} / ${own.length}`
    $<HTMLButtonElement>('vw-prev').disabled = k <= 0 && !this.more(-1)
    $<HTMLButtonElement>('vw-next').disabled = k < 0 || (k >= list.length - 1 && !this.more(1))
    $('vw-name').textContent = f.name
    $('vw-name').title = f.path
    this.refreshPick()
    this.refreshMeta()
    if (at.sec !== curSec || switching) {
      // On into the next folder: the backend moves there first (pictures are only
      // read from the current folder). Also for the next photo while it is moving:
      // asked for now, its picture would be refused.
      // (It waits for that by itself, see `busy`.)
      const moved = switchCurrent(at.sec, { pin: true })
      this.pic.show(f, gone)
      moved.then(() => this.isOpen() && this.path === path && curSec === at.sec && this.go(path))
      return
    }
    readTaken(f)
    this.refreshMeta()
    this.pic.show(f, gone)
  }

  step(d: number, again = true) {
    const list = this.photos()
    const k = list.findIndex((p) => p.path === this.path)
    if (k < 0) return
    const next = list[k + d]
    this.way = d
    if (next) {
      this.go(next.path)
      return
    }
    // Past the last photo shown: the next folder in the list (read now if needed).
    if (!again) return
    const from = this.path
    this.moreFolder(d).then((s) => {
      if (!s || !this.isOpen() || this.path !== from) return
      if (!sections.includes(s)) relayout(() => (d > 0 ? sections.push(s) : sections.unshift(s)))
      return peekNow(s).then(() => {
        if (this.isOpen() && this.path === from) this.step(d, s.state === 'ready' && !s.files.some((f) => !f.video))
      })
    })
  }

  /** The button that puts the photo into the album. */
  refreshPick() {
    if (!this.isOpen() || !this.path) return
    const on = album.has(this.path)
    $('vw-pick').textContent = on ? '✓ 一時アルバムに入っています' : '一時アルバムに入れる'
    $('vw-pick').setAttribute('aria-pressed', String(on))
  }

  /** reselect: the last photo seen becomes the selection (and is scrolled to). */
  close(reselect = true) {
    if (!this.isOpen()) return
    this.pic.clear()
    this.el.hidden = true
    if (reselect && this.path) select(this.path, true)
    preview.resume()
    scroller.focus({ preventScroll: true })
  }

  key(e: KeyboardEvent) {
    if (e.key === 'Escape') this.close()
    else if (e.key === 'ArrowLeft') this.step(-1)
    else if (e.key === 'ArrowRight') this.step(1)
    else return
    e.preventDefault()
  }
})()

$('vw-close').addEventListener('click', () => viewer.close())
$('vw-prev').addEventListener('click', () => viewer.step(-1))
$('vw-next').addEventListener('click', () => viewer.step(1))
$('vw-pick').addEventListener('click', () => {
  withFace(viewer.pic, (f) => album.toggle(f))
})
$('vw-os').addEventListener('click', () => {
  withFace(viewer.pic, openInOs)
})
$('vw-stage').addEventListener('contextmenu', (e) => {
  e.preventDefault()
  withFace(viewer.pic, (f) => showMenu(e.clientX, e.clientY, f, true))
})
// While it opens, the list is what is seen: pressing anything there is meant for the
// list, and the large view does not come up later over it.
window.addEventListener('pointerdown', (e) => {
  if (!viewer.opening()) return
  const tile = (e.target as HTMLElement).closest?.<HTMLElement>('.tile')
  if (e.button !== 0 || tile?.dataset.path !== viewer.path) viewer.close(false)
}, true)
// Resized window: a sharper picture if the stage grew past it.
let resizeViewTimer = 0
window.addEventListener('resize', () => {
  if (viewer.isOpen() && viewer.path) {
    clearTimeout(resizeViewTimer)
    resizeViewTimer = window.setTimeout(() => viewer.isOpen() && viewer.pic.resized(), 300)
  }
})

// ------------------------------------------------------------------ moving and deleting
//
// Always: ask the backend what it would do (plan), show that to the user with every
// file name, and only on their press do exactly that plan. The lists are then
// corrected from what really happened; what is on screen stays where it is.

/** Presses of the mouse, Enter and space, wherever they went: when and where the last
 *  one was, and whether a button is down now. */
const press = { t: -1e9, x: -1, y: -1, down: false }
for (const type of ['pointerdown', 'pointerup', 'pointercancel'] as const)
  window.addEventListener(type, (e) => Object.assign(press, { t: performance.now(), x: e.clientX, y: e.clientY, down: type === 'pointerdown' }), true)
for (const type of ['keydown', 'keyup'] as const)
  window.addEventListener(type, (e) => (e.key === 'Enter' || e.key === ' ') && (press.t = performance.now()), true)
window.addEventListener('blur', () => (press.down = false))
/** A question has to be on screen this long before it can be answered with yes / with
 *  no (Esc: at once), and nothing may have been pressed for a moment: whoever is still
 *  double-clicking, or holds a key down, has not read it. */
const YES_AFTER = 1000
const NO_AFTER = 400
const QUIET = 700

/** A question on top of everything. Resolves with something only by its button: what was
 *  ticked. `harmless` (nothing is moved or deleted): answered sooner, yes is chosen. */
let question: { key(e: KeyboardEvent): void } | null = null
function askUser(q: Question, f: FileInfo | null, forever = false, harmless = false): Promise<{ ticked: boolean } | null> {
  hideMenu()
  const el = $<HTMLDivElement>('ask')
  const ok = $<HTMLButtonElement>('ask-ok')
  const no = $<HTMLButtonElement>('ask-no')
  $('ask-title').textContent = q.title
  $('ask-pic').replaceChildren(...(f ? [faceOf(f)] : []))
  $('ask-lines').replaceChildren(
    ...q.lines.map((t) => {
      const p = document.createElement('p')
      p.textContent = t
      return p
    }),
  )
  $('ask-files').replaceChildren(
    ...q.files.map((t) => {
      const li = document.createElement('li')
      li.textContent = t
      return li
    }),
  )
  // Something to tick: never ticked beforehand. What it adds is then in the list.
  const tick = $<HTMLInputElement>('ask-tick')
  const choice = q.choice
  const about = $('ask-choice')
  about.hidden = !choice
  about.classList.toggle('off', !!choice?.off)
  $('ask-note').textContent = choice?.note ?? ''
  $('ask-tick-text').textContent = choice?.text ?? ''
  tick.checked = false
  tick.disabled = !choice || choice.off
  tick.onchange = () => {
    $('ask-files').replaceChildren(
      ...[...q.files, ...(tick.checked ? choice!.files : [])].map((t) => {
        const li = document.createElement('li')
        li.textContent = t
        return li
      }),
    )
  }
  ok.textContent = q.ok
  ok.hidden = !!q.only
  no.textContent = q.only ?? 'やめる'
  el.classList.toggle('danger', q.danger)
  el.classList.toggle('forever', forever)
  el.classList.add('wait')
  ok.setAttribute('aria-disabled', 'true')
  el.hidden = false
  // The button that does it is not where something was pressed just now. (For good:
  // on the other side than the button of the question before it.)
  const under = () => {
    const r = ok.getBoundingClientRect()
    return press.x > r.left - 12 && press.x < r.right + 12 && press.y > r.top - 12 && press.y < r.bottom + 12
  }
  el.classList.toggle('left', forever)
  if (under()) el.classList.toggle('left')
  // Enter does what the focused button says: "no", until another one is chosen.
  ;(harmless && !q.only ? ok : no).focus()
  return new Promise((resolve) => {
    let [yesOk, noOk] = [false, false]
    let shown = 0
    let last = performance.now()
    const timer = window.setInterval(() => {
      const now = performance.now()
      shown += Math.min(now - last, 100) // (time in which the screen stood still does not count)
      last = now
      if (press.down || now - press.t < QUIET) return
      noOk ||= shown >= NO_AFTER
      if (yesOk || shown < (harmless ? NO_AFTER : YES_AFTER)) return
      yesOk = true
      el.classList.remove('wait')
      ok.removeAttribute('aria-disabled')
    }, 40)
    const end = (yes: boolean) => {
      clearInterval(timer)
      question = null
      el.hidden = true
      ok.onclick = no.onclick = null
      if (!viewer.isOpen()) scroller.focus({ preventScroll: true })
      resolve(yes ? { ticked: tick.checked && !tick.disabled } : null)
    }
    ok.onclick = () => yesOk && end(true)
    no.onclick = () => noOk && end(false)
    question = {
      key(e) {
        if (e.key === 'Escape') {
          e.preventDefault()
          end(false)
        } else if (e.key === 'Tab' || e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
          e.preventDefault()
          const stops: HTMLElement[] = q.only ? [no] : tick.disabled ? [no, ok] : [no, ok, tick]
          const back = e.shiftKey || e.key === 'ArrowLeft'
          stops[(stops.indexOf(document.activeElement as HTMLElement) + (back ? stops.length - 1 : 1)) % stops.length].focus()
        } else if (e.key === ' ' && !e.repeat && document.activeElement === tick) {
          // (ticks it)
        } else if ((e.key !== 'Enter' && e.key !== ' ') || e.repeat || !(document.activeElement === ok ? yesOk : document.activeElement === no && noOk)) {
          e.preventDefault() // (nor does a held Enter press the next question's button)
        }
      },
    }
  })
}

// A click beside the buttons does not take the choice away from "no".
$('ask').addEventListener('mousedown', (e) => {
  if (!(e.target as HTMLElement).closest('#ask-files')) e.preventDefault()
})

let toastTimer = 0
function toast(text: string, opts: { bad?: boolean; button?: string; run?: () => void; stay?: boolean } = {}) {
  clearTimeout(toastTimer)
  const el = $('toast')
  const b = $<HTMLButtonElement>('toast-do')
  $('toast-text').textContent = text
  el.classList.toggle('bad', !!opts.bad)
  b.hidden = !opts.button
  b.textContent = opts.button ?? ''
  b.onclick = opts.run ?? null
  $('toast-close').hidden = !!opts.stay
  el.hidden = false
  // Trouble stays until it is closed.
  if (!opts.bad && !opts.stay) toastTimer = window.setTimeout(hideToast, 20000)
}
function hideToast() {
  clearTimeout(toastTimer)
  $('toast').hidden = true
}
$('toast-close').addEventListener('click', hideToast)

type OpDone = Outcome & { folders: ListingOut[]; touched: string[] }
/** the last move can be undone (the backend remembers it) */
let canUndo = false
/** from the question to the end: one at a time */
let opBusy = false

const asTrouble = (e: unknown): Trouble =>
  e && typeof e === 'object' && 'code' in e ? (e as Trouble) : { code: 'io', names: [], detail: String(e) }
const seen = (f: FileInfo) => ({ path: f.path, size: f.size, mtime: f.mtime })

async function oneOp(run: () => Promise<void>) {
  if (opBusy) return toast(troubleText({ code: 'busy', names: [], detail: '' }), { bad: true })
  opBusy = true
  hideToast() // (what was said about the last one)
  // The one that would be shown next is read while the question is on screen.
  ;(viewer.isOpen() ? viewer.pic : preview.pic).readAhead()
  try {
    await rootSet
    await run()
  } finally {
    opBusy = false
  }
}

/** Shows that it is running, should it take a moment (a copy to another drive). */
async function running(text: string, cmd: string, args: Record<string, unknown>): Promise<OpDone> {
  hideToast()
  const show = (t: string) => toast(t, { stay: true, button: cmd === 'undo_move' || text.includes('移動') ? 'やめる' : undefined, run: () => invoke('cancel_op') })
  const timer = window.setTimeout(() => show(`${text}…`), 400)
  progress = (p) => {
    clearTimeout(timer)
    show(`${text}…（コピーして中身を確かめています ${Math.floor((p.done / Math.max(1, p.total)) * 100)}%）`)
  }
  try {
    return await invoke<OpDone>(cmd, args)
  } finally {
    clearTimeout(timer)
    progress = null
    hideToast()
  }
}
let progress: ((p: { done: number; total: number }) => void) | null = null
listen<{ done: number; total: number }>('op-progress', (e) => progress?.(e.payload))
listen('op-closing', () => toast('写真の移動・削除・コピーが終わっていません。もう一度閉じると、途中でも終わります（元の写真は残ります）。', { bad: true }))

function movePhoto(f: FileInfo, dest: string) {
  if (!isShown(f)) return Promise.resolve()
  return oneOp(async () => {
    let plan: Plan
    try {
      plan = await invoke<Plan>('plan_move', { photo: seen(f), dest })
    } catch (e) {
      return refused('move', asTrouble(e), f, dest)
    }
    const yes = await askUser(moveQuestion(plan, baseName(dest), placeText(dest, tree.root)), f)
    if (!yes) return
    if (yes.ticked) plan = withRaws(plan)
    try {
      const done = await running('移動しています', 'run_plan', { id: plan.id, raws: yes.ticked })
      canUndo = done.undo || (canUndo && !done.moved.length && !done.both.length)
      finished(done)
      const text = outcomeText('move', done, plan, baseName(dest))
      if (done.trouble) {
        toast(text, { bad: true })
        await stale(done.trouble, f, dest)
      } else toast(text, { button: '元に戻す', run: undoMove })
    } catch (e) {
      refused('move', asTrouble(e), f, dest)
    }
  })
}

function deletePhoto(f: FileInfo) {
  if (!isShown(f)) return Promise.resolve()
  return oneOp(async () => {
    // (Twice at most: where the trash turns out not to work, the other question.
    // A video may be in the trash by then, and its photo not.)
    let trashed: string[] = []
    const say = (t: string, bad: boolean) => toast(halfText(trashed) + t, { bad: bad || trashed.length > 0 })
    for (let again = false; ; again = true) {
      let plan: Plan
      try {
        plan = await invoke<Plan>('plan_delete', { photo: seen(f), again })
      } catch (e) {
        say(notDone('delete', asTrouble(e)), true)
        return stale(asTrouble(e), f)
      }
      const yes = await askUser(deleteQuestion(plan, trashed), f, plan.forever)
      if (!yes) {
        if (trashed.length) say(stayText(plan), true)
        return
      }
      if (yes.ticked) plan = withRaws(plan)
      try {
        const done = await running('削除しています', 'run_plan', { id: plan.id, raws: yes.ticked })
        finished(done)
        // (The photo itself is still there. A RAW file refused by itself stays, and is named.)
        if (done.trouble?.code === 'no-bin' && !again && done.kept.some((p) => baseName(p) === f.name)) {
          trashed = done.removed.map(baseName)
          continue
        }
        say(outcomeText('delete', done, plan, ''), !!done.trouble)
        if (done.trouble) await stale(done.trouble, f)
      } catch (e) {
        say(notDone('delete', asTrouble(e)), true)
        await stale(asTrouble(e), f)
      }
      return
    }
  })
}

function undoMove() {
  return oneOp(async () => {
    try {
      const done = await running('移動を元に戻しています', 'undo_move', {})
      canUndo = done.undo
      finished(done)
      toast(outcomeText('undo', done, null, ''), { bad: !!done.trouble, ...(done.trouble && canUndo ? { button: 'もう一度', run: undoMove } : {}) })
      const back = done.moved.map((m) => m[1]).find((p) => findFile(p))
      if (back && !done.trouble && !viewer.isOpen()) select(back)
    } catch (e) {
      const t = asTrouble(e)
      canUndo = t.code !== 'nothing' // (the backend still has it: once the drive or the folder is there again)
      toast(notDone('undo', t), { bad: true })
    }
  })
}

function refused(what: 'move' | 'delete', t: Trouble, f: FileInfo, dest?: string) {
  toast(notDone(what, t), { bad: true })
  return stale(t, f, dest)
}

/** The list was out of date: the folder is read again (the view stays). */
async function stale(t: Trouble, f: FileInfo, dest?: string) {
  const from = parentOf(f.path)
  if ((t.code === 'gone' || t.code === 'changed') && from) await refreshFolder(from, f.path)
  else if (t.code === 'exists' && dest) await refreshFolder(dest)
}
async function refreshFolder(path: string, photo?: string) {
  try {
    folderNow(await invoke<ListingOut>('refresh_folder', { path, photo }))
  } catch {
    // (not reachable: the list stays as it is)
  }
}

/** A photo that went is being replaced by the next one (see `finished`). */
let nextComes = false
/** The lists after something was moved or deleted. */
function finished(done: OpDone) {
  const gone = new Set([...done.moved.map((m) => m[0]), ...done.removed])
  // What is shown next, if the photo shown went: the one after it, else before.
  const next = (list: FileInfo[], path: string | null) => {
    const i = list.findIndex((f) => f.path === path)
    if (i < 0 || !gone.has(path!)) return undefined
    return (list.slice(i + 1).find((f) => !gone.has(f.path)) ?? list.slice(0, i).reverse().find((f) => !gone.has(f.path)))?.path ?? null
  }
  const inView = viewer.isOpen() ? next(viewer.photos(), viewer.path) : undefined
  const selected = next(sectionOf(sel === null ? null : parentOf(sel))?.files ?? [], sel)
  album.follow(done)
  nextComes = !!selected && inView === undefined
  for (const l of done.folders) folderNow(l)
  nextComes = false
  // Folders the cache does not know: read now.
  for (const p of done.touched) if (!done.folders.some((l) => l.path === p)) refreshFolder(p)
  if (selected !== undefined && inView === undefined) {
    select(selected, false, true)
    if (sel === null) preview.show(null) // (the next one is not in the list after all)
  }
  if (inView) viewer.go(inView, true)
  else if (inView === null) viewer.close(false)
}

/** A folder's contents changed: wherever it is shown, without moving the view. */
function folderNow(l: ListingOut) {
  const s = sectionOf(l.path)
  if (s && s === curSec && l.gen === gen) applyListing(l)
  else if (s && s.state === 'ready') {
    fillSection(s, l.dirs, l.files)
    if (sel !== null && parentOf(sel) === l.path && !s.index.has(sel)) nextComes ? (sel = null) : select(null)
  } else if (!s) {
    remember({ path: l.path, dirs: l.dirs, files: l.files, read: false })
    ends.clear()
    // It had no photos and was passed over, between two folders shown: there now.
    const k = l.files.some(isShown) ? sections.findIndex((x, i) => {
      const r = i + 1 < sections.length ? nextPhotoFolder(x.path, 1, tree.root, knownK) : null
      return !!r && 'path' in r && r.path === l.path
    }) : -1
    if (k >= 0) {
      const added = newSection(l.path)
      relayout(() => sections.splice(k + 1, 0, added))
      fillSection(added, l.dirs, l.files)
    }
  }
  cs.refresh(l.path)
  queueRender()
}

// Dragging a photo to a folder of the tree. (Pointer events, not the browser's own
// drag: that one is taken by the window, for folders dropped on it from outside.)
let drag: { f: FileInfo; el: HTMLElement; x: number; y: number; id: number; on: boolean } | null = null
/** the folder it would go to now */
let dropOn: string | null = null
let ghost: HTMLDivElement | null = null
let openTimer = 0
let edgeTimer = 0
const DRAG_FROM = 6

scroller.addEventListener('pointerdown', (e) => {
  if (e.button !== 0 || e.ctrlKey || question || drag || (e.target as HTMLElement).closest('.chk')) return
  const r = shownAt(e)
  const f = r && fileOfShown(r)
  if (f) drag = { f, el: r.el, x: e.clientX, y: e.clientY, id: e.pointerId, on: false }
})
window.addEventListener('pointermove', (e) => {
  if (!drag || e.pointerId !== drag.id) return
  if (!(e.buttons & 1)) return endDrag(false) // (let go outside the window)
  if (!drag.on) {
    if (Math.hypot(e.clientX - drag.x, e.clientY - drag.y) < DRAG_FROM) return
    startDrag()
  }
  drag.x = e.clientX
  drag.y = e.clientY
  aim()
})
window.addEventListener('pointerup', (e) => {
  if (!drag || e.pointerId !== drag.id) return
  drag.x = e.clientX
  drag.y = e.clientY
  endDrag(true)
})
// The folders move under the pointer (the wheel).
tree.el.addEventListener('scroll', () => drag?.on && aim())
window.addEventListener('pointercancel', (e) => drag && e.pointerId === drag.id && endDrag(false))
window.addEventListener('blur', () => endDrag(false))
/** The click that ends a drag is not a click. */
let dragged = false
window.addEventListener(
  'click',
  (e) => {
    if (!dragged) return
    dragged = false
    e.stopPropagation()
    e.preventDefault()
  },
  true,
)

function startDrag() {
  const d = drag!
  d.on = true
  hideMenu()
  ghost = document.createElement('div')
  ghost.id = 'ghost'
  if (d.f.state === 1) {
    const img = new Image()
    img.src = thumbUrl(d.f)
    ghost.append(img)
  }
  ghost.append(document.createElement('span'))
  document.body.append(ghost)
  document.body.classList.add('dragging')
  d.el.classList.add('lifted')
  // The tree scrolls while the photo is held at its upper or lower edge.
  edgeTimer = window.setInterval(() => {
    const r = tree.el.getBoundingClientRect()
    if (!drag || drag.x > r.right || drag.x < r.left) return
    const by = drag.y < r.top + 24 && drag.y > r.top - 40 ? -10 : drag.y > r.bottom - 24 && drag.y < r.bottom + 40 ? 10 : 0
    if (by) {
      tree.el.scrollTop += by
      aim()
    }
  }, 30)
}

/** The folder under the pointer lights up; held over a closed one, it opens. */
function aim() {
  const d = drag!
  ghost!.style.left = `${d.x + 14}px`
  ghost!.style.top = `${d.y + 10}px`
  const row = (document.elementFromPoint(d.x, d.y) as HTMLElement | null)?.closest<HTMLElement>('#tree .node')
  const over = row?.dataset.path ?? null
  const own = over !== null && over === parentOf(d.f.path)
  const to = own ? null : over
  if (to !== dropOn) {
    dropOn = to
    clearTimeout(openTimer)
    const n = over === null ? undefined : tree.nodes.get(over)
    if (to !== null && n && !n.open) openTimer = window.setTimeout(() => dropOn === to && !n.open && tree.toggle(to), 700)
    for (const el of tree.el.querySelectorAll<HTMLElement>('.node')) el.classList.toggle('drop', el.dataset.path === to)
  }
  ghost!.classList.toggle('on', to !== null)
  ghost!.querySelector('span')!.textContent = to !== null ? `「${baseName(to)}」へ移動` : own ? 'いまのフォルダです' : d.f.name
}

function endDrag(drop: boolean) {
  const d = drag
  // Let go: on what is under the pointer now, if that is also what was lit.
  const lit = dropOn
  if (drop && d?.on) aim()
  const to = dropOn === lit ? lit : null
  drag = null
  dropOn = null
  clearTimeout(openTimer)
  clearInterval(edgeTimer)
  if (!d?.on) return
  ghost?.remove()
  ghost = null
  document.body.classList.remove('dragging')
  for (const el of document.querySelectorAll('.lifted, .node.drop')) el.classList.remove('lifted', 'drop')
  clicks.reset()
  dragged = drop
  setTimeout(() => (dragged = false), 0)
  if (drop && to !== null) movePhoto(d.f, to)
}

// ------------------------------------------------------------------ the album
//
// Photos ticked in any folders wait at the bottom of the window, to be copied together
// to a folder the user chooses (backend: ops/album.rs). A tick is not the selection:
// it does not select, open or drag, and the originals are only ever read.

type AlbumItem = {
  /** the photo as shown when it was ticked (a copy: its folder may be gone from the list) */
  f: FileInfo
  /** what belongs to it (a Live Photo: both files). Until the backend has looked: itself */
  files: { path: string; name: string; size: number }[]
  /** the backend's number for it; null: not looked at yet */
  id: number | null
  el: HTMLDivElement
}
type Looked = { id: number; files: { path: string; name: string; role: string; size: number }[]; left: string[] }

const album = new (class {
  items: AlbumItem[] = []
  /** looked at one after another (it reads a little from the drive) */
  private queue: Promise<unknown> = Promise.resolve()
  private strip = $('al-strip')
  private busy = false

  private find(path: string) {
    return this.items.find((x) => x.files.some((f) => f.path === path))
  }
  has(path: string) {
    return !!this.find(path)
  }

  toggle(f: FileInfo) {
    const x = this.find(f.path)
    if (x) this.remove(x)
    else this.add(f)
  }

  private add(f: FileInfo) {
    const x: AlbumItem = { f: { ...f }, files: [{ path: f.path, name: f.name, size: f.size ?? 0 }], id: null, el: document.createElement('div') }
    this.items.push(x)
    this.draw(x)
    this.strip.append(x.el)
    this.strip.scrollLeft = this.strip.scrollWidth
    this.changed()
    this.queue = this.queue.then(() => this.look(x))
  }

  private async look(x: AlbumItem) {
    if (!this.items.includes(x)) return // (taken out again)
    try {
      await rootSet
      const r = await invoke<Looked>('album_look', { path: x.f.path })
      if (!this.items.includes(x)) return
      // Its other half is in already (both ticked quickly): once is enough.
      if (this.items.some((y) => y !== x && y.id !== null && r.files.some((f) => y.files.some((g) => g.path === f.path)))) return this.remove(x)
      x.id = r.id
      x.files = r.files
      // Of a Live Photo, the photo is shown.
      const main = r.files[0].path === x.f.path ? undefined : fileOf(r.files[0].path)
      if (main) x.f = { ...main }
      this.draw(x)
    } catch (e) {
      if (!this.items.includes(x)) return
      this.remove(x)
      const t = asTrouble(e)
      toast(notPicked(x.f.name, t), { bad: true })
      stale(t, x.f)
    }
    this.changed()
  }

  private remove(x: AlbumItem) {
    this.items = this.items.filter((y) => y !== x)
    x.el.remove()
    this.changed()
  }

  /** Empty, by the user only. The one thing that takes many out at once: can be taken back. */
  clear() {
    const was = this.items
    this.items = []
    this.strip.replaceChildren()
    this.changed()
    toast(`一時アルバムを空にしました（${was.length}枚。写真のファイルはそのままです）。`, {
      button: '元に戻す',
      run: () => {
        hideToast()
        this.items = [...was.filter((x) => !x.files.some((f) => this.has(f.path))), ...this.items]
        this.strip.replaceChildren(...this.items.map((x) => x.el))
        this.changed()
        for (const x of this.items) if (x.id === null) this.queue = this.queue.then(() => this.look(x))
      },
    })
  }

  private draw(x: AlbumItem) {
    const { f, el } = x
    el.className = 'al-item'
    el.dataset.path = f.path
    el.title = `${f.path}\n${x.files.map((g) => g.name).join('、')}\nクリックで一覧に出す`
    const kind = document.createElement('span')
    kind.textContent = f.video ? '動画' : (f.name.split('.').pop() || '?').toUpperCase()
    el.replaceChildren(kind)
    if (f.state === 1) {
      const img = new Image()
      img.draggable = false
      img.decoding = 'async'
      img.onerror = () => img.replaceWith(kind)
      img.src = thumbUrl(f)
      kind.replaceWith(img)
    }
    if (f.raw) el.append(rawBadge())
    const live = !f.video && x.files.some((g) => g.path !== f.path && looksLikeVideo(g.name))
    if (f.video || live) {
      const b = document.createElement('div')
      b.className = 'vbadge'
      b.textContent = live ? 'LIVE' : '▶'
      el.append(b)
    }
    const out = document.createElement('button')
    out.className = 'x'
    out.textContent = '×'
    out.title = '一時アルバムから外す（写真のファイルはそのまま）'
    out.setAttribute('aria-label', `${f.name}を外す`)
    out.addEventListener('click', (e) => {
      e.stopPropagation()
      this.remove(x)
    })
    el.append(out)
    el.onclick = () => showInList(x.f)
  }

  /** What depends on the album, everywhere on screen. */
  changed() {
    const n = this.items.length
    const box = $('album')
    const was = box.classList.contains('none')
    box.classList.toggle('none', !n && !this.busy)
    if (was !== box.classList.contains('none')) queueRender()
    scroller.classList.toggle('picking', n > 0)
    const bytes = this.items.reduce((a, x) => a + x.files.reduce((b, f) => b + f.size, 0), 0)
    $('al-count').textContent = n ? `${n}枚・${sizeText(bytes)}${this.items.some((x) => x.id === null) ? '…' : ''}` : ''
    $<HTMLButtonElement>('al-save').disabled = $<HTMLButtonElement>('al-clear').disabled = !n
    for (const r of rendered.values()) if (r.cell >= 0) markPicked(r.el)
    viewer.refreshPick()
  }

  /** A thumbnail was made. */
  thumb(item: ThumbItem) {
    const x = this.items.find((y) => y.f.path === item[0])
    if (!x) return
    applyResult(x.f, item)
    this.draw(x)
  }

  /** Photos were moved (still in the album) or deleted here (not any more). */
  follow(done: OpDone) {
    const to = new Map(done.moved)
    const gone = new Set(done.removed)
    for (const x of [...this.items]) {
      if (gone.has(x.f.path)) {
        this.remove(x)
        continue
      }
      x.files = x.files.filter((f) => !gone.has(f.path)).map((f) => (to.has(f.path) ? { ...f, path: to.get(f.path)! } : f))
      const now = to.get(x.f.path)
      if (now) {
        x.f = { ...x.f, path: now }
        this.draw(x)
      }
    }
    if (this.items.length) this.changed()
  }

  /** "Download": asks where to, what is to be done, and does it. The album stays. */
  save() {
    return oneOp(async () => {
      const last = localStorage.getItem('copyTo')
      const dest = await openDialog({ directory: true, multiple: false, title: 'コピー先のフォルダを選ぶ', defaultPath: last ?? undefined })
      if (typeof dest === 'string') await this.copyTo(dest)
    })
  }

  async copyTo(dest: string) {
    if (!(await this.looked())) return
    const ids = this.items.flatMap((x) => (x.id === null ? [] : [x.id]))
    if (!ids.length) return
    const place = baseName(dest) || dest
    for (const x of this.items) x.el.classList.remove('bad')
    let done: CopyDone
    try {
      const plan = await invoke<CopyPlan>('plan_copy', { ids, dest })
      save('copyTo', dest)
      const full = tooFull(plan, place)
      if (full) return toast(full, { bad: true })
      const yes = await askUser(copyQuestion(plan, dest, place), null, false, true)
      if (!yes) return
      done = await this.run(plan.id, yes.ticked, place, plan.files || yes.ticked ? 'コピー中' : '確かめています')
    } catch (e) {
      return toast(notCopied(asTrouble(e)), { bad: true })
    }
    for (const i of done.items) if (i.state === 'failed') this.items.find((x) => x.id === i.id)?.el.classList.add('bad')
    // Copied into a folder of the list: it shows them.
    if (tree.root && isUnder(dest, tree.root) && done.files) await refreshFolder(dest)
    const r = copyResult(done, place)
    if (!r.files.length) return toast(r.text, { bad: r.bad })
    await askUser({ title: r.title, lines: [r.text], files: r.files, ok: '', danger: false, only: '閉じる' }, null, false, true)
  }

  /** The last ones ticked are still being looked at: waited for, but not without end (a
   *  drive that does not answer). False: the user gave up. */
  private async looked(): Promise<boolean> {
    const queue = this.queue.then(() => true)
    let timer = 0
    const given = new Promise<boolean>((r) => {
      timer = window.setTimeout(() => toast('アルバムに入れた写真を確かめています…', { stay: true, button: 'やめる', run: () => r(false) }), 400)
    })
    const ok = await Promise.race([queue, given])
    clearTimeout(timer)
    hideToast()
    return ok
  }

  private async run(id: number, raws: boolean, place: string, doing: string) {
    this.busy = true
    $('album').classList.add('busy')
    $('al-run').hidden = false
    const stop = $<HTMLButtonElement>('al-stop')
    stop.disabled = false
    const bar = $('al-bar').firstElementChild as HTMLElement
    copying = (p) => {
      const part = Math.floor((p.done / Math.max(1, p.total)) * 100)
      $('al-text').textContent = stop.disabled ? 'やめています…' : `${doing} ${p.n} / ${p.of}枚・${part}%`
      $('al-text').title = `「${place}」へコピーして、中身を確かめています`
      bar.style.width = `${part}%`
    }
    copying({ done: 0, total: 1, n: 1, of: this.items.length })
    stop.onclick = () => {
      stop.disabled = true
      $('al-text').textContent = 'やめています…'
      invoke('cancel_op')
    }
    try {
      return await invoke<CopyDone>('run_copy', { id, raws })
    } finally {
      copying = null
      this.busy = false
      $('al-run').hidden = true
      $('album').classList.remove('busy')
      this.changed()
    }
  }
})()
let copying: ((p: { done: number; total: number; n: number; of: number }) => void) | null = null
listen<{ done: number; total: number; n: number; of: number }>('copy-progress', (e) => copying?.(e.payload))
const looksLikeVideo = (name: string) => /\.(mov|mp4|m4v)$/i.test(name)

function markPicked(el: HTMLElement) {
  const c = el.querySelector<HTMLElement>('.chk')
  if (!c) return
  const on = album.has(el.dataset.path!)
  el.classList.toggle('picked', on)
  c.setAttribute('aria-checked', String(on))
  c.title = on ? '一時アルバムから外す' : '一時アルバムに入れる'
}

$('al-save').addEventListener('click', () => album.save())
$('al-clear').addEventListener('click', () => album.clear())
// (The web page's own menu has "reload", which would empty the album.)
document.addEventListener('contextmenu', (e) => e.preventDefault())
$('al-strip').addEventListener(
  'wheel',
  (e) => {
    if (Math.abs(e.deltaY) <= Math.abs(e.deltaX)) return
    e.preventDefault()
    $('al-strip').scrollLeft += e.deltaY
  },
  { passive: false },
)

/** A photo of the album in the list: its folder, and there the photo, selected. */
async function showInList(f: FileInfo) {
  const dir = parentOf(f.path)
  if (!dir || !tree.root || !isUnder(dir, tree.root)) return toast('この写真のフォルダは、いま開いているフォルダの外にあります。')
  if (!isShown(f)) return toast('RAWを隠しています。上の「RAW」のボタンで表示すると、一覧に出ます。')
  if (!findFile(f.path)) {
    await openFolder(dir)
    for (const t = performance.now(); !findFile(f.path) && cur === dir && performance.now() - t < 5000; ) await new Promise((r) => setTimeout(r, 50))
    if (cur !== dir) return
  }
  if (findFile(f.path)) select(f.path, true)
}

// ------------------------------------------------------------------ right-click menu

/** A photo's small picture, for the menu and the questions (or its kind of file). */
function faceOf(f: FileInfo): HTMLElement {
  const i = document.createElement('i')
  if (f.state === 1) i.style.backgroundImage = `url("${thumbUrl(f)}")`
  else i.textContent = (f.name.split('.').pop() || '?').toUpperCase()
  return i
}

function showMenu(x: number, y: number, f: FileInfo, inViewer = false) {
  const m = $<HTMLDivElement>('menu')
  // Which photo it is about: always said, with its picture.
  const head = document.createElement('div')
  head.className = 'menu-head'
  const name = document.createElement('span')
  name.className = 'nm'
  name.textContent = f.name
  head.append(faceOf(f), name)
  m.replaceChildren(head)
  const item = (text: string, run: () => void) => {
    const b = document.createElement('button')
    b.textContent = text
    b.addEventListener('click', () => {
      hideMenu()
      run()
    })
    m.append(b)
  }
  if (!f.video && !inViewer) item('大きく表示', () => viewer.open(f.path))
  item(f.video ? 'OSのアプリで再生' : 'OSのアプリで開く', () => openInOs(f))
  item(album.has(f.path) ? '一時アルバムから外す' : '一時アルバムに入れる', () => album.toggle(f))
  if (canUndo) item('直前の移動を元に戻す', () => undoMove())
  item('削除…', () => deletePhoto(f))
  m.lastElementChild!.classList.add('danger')
  m.hidden = false
  const r = m.getBoundingClientRect()
  m.style.left = `${Math.min(x, window.innerWidth - r.width - 4)}px`
  m.style.top = `${Math.min(y, window.innerHeight - r.height - 4)}px`
}
function hideMenu() {
  $('menu').hidden = true
}
document.addEventListener('pointerdown', (e) => {
  if (!$('menu').contains(e.target as Node)) hideMenu()
})
window.addEventListener('blur', hideMenu)
scroller.addEventListener('scroll', hideMenu)

// ------------------------------------------------------------------ start

;(async () => {
  if (!rawShown) await invoke('set_raw', { show: false }).catch(() => {})
  const fromArgs = await invoke<string | null>('initial_folder').catch(() => null)
  const savedRoot = localStorage.getItem('root')
  const last = localStorage.getItem('last')
  if (fromArgs) openFolder(fromArgs, { reroot: true })
  else {
    if (savedRoot) tree.setRoot(savedRoot)
    if (last) openFolder(last)
    else updateEmpty()
  }
})()

// ------------------------------------------------------------------ self test (development only)

async function selftest() {
  if (!(await invoke<boolean>('selftest_enabled').catch(() => false))) return
  const log = (m: string) => invoke('ui_log', { msg: m })
  window.addEventListener('error', (e) => log(`JS error: ${e.message}`))
  window.addEventListener('unhandledrejection', (e) => log(`JS rejection: ${e.reason}`))
  log('selftest started')
  // (The folder may still be on its way.)
  for (let k = 0; k < 250 && !tree.root; k++) await new Promise((r) => setTimeout(r, 20))
  if (tree.root && baseName(tree.root).startsWith('ponponthumbs-selftest')) return filesTest(tree.root, log)
  const report = (label: string) => {
    const imgs = [...scroller.querySelectorAll('img')] as HTMLImageElement[]
    const ok = imgs.filter((i) => i.complete && i.naturalWidth > 0).length
    const bad = imgs.filter((i) => i.complete && i.naturalWidth === 0).length
    const spin = scroller.querySelectorAll('.spin').length
    const sample = imgs.find((i) => i.naturalWidth > 0)
    const spinNames = [...scroller.querySelectorAll('.spin')].map((e) => (e.closest('.tile') as HTMLElement).title).join(',')
    if (spinNames) log(`spinning: ${spinNames}`)
    log(
      `${label}: tiles=${rendered.size} cols=${cols} imgs=${imgs.length} loaded=${ok} broken=${bad} spinners=${spin} ` +
        `status="${statusEl.textContent}" empty="${empty.textContent}" tree=${tree.el.children.length} ` +
        `cs=${$('cs').className.replace('cs cs-', '')} marks=${[...document.querySelectorAll('#tree .cs, .tile.dir .cs')].map((e) => e.className.replace('cs cs-', '')).join(',')} ` +
        `sample=${sample ? sample.naturalWidth + 'x' + sample.naturalHeight : '-'} scrollH=${scroller.scrollHeight}`,
    )
  }
  const wait = (ms: number) => new Promise((r) => setTimeout(r, ms))
  const t0 = performance.now()
  const viewportSpinners = () => {
    const top = scroller.scrollTop, bottom = top + scroller.clientHeight
    return [...rendered.values()].filter((r) => {
      if (r.cell < 0) return false
      const y = tileY(r.sec, r.cell)
      return y + rowH > top && y < bottom && r.el.querySelector('.spin')
    }).length
  }
  const firstScreen = async (label: string) => {
    const s0 = performance.now()
    while (viewportSpinners() > 0 && performance.now() - s0 < 60000) await wait(20)
    log(`${label}: screen complete after ${Math.round(performance.now() - s0)} ms`)
  }
  while (!files.length && !dirs.length && performance.now() - t0 < 20000) await wait(10)
  await firstScreen('first screen')
  report('t300')
  await wait(1200)
  report('start')
  scroller.scrollTop = scroller.scrollHeight / 2
  await wait(50)
  await firstScreen('jump to middle')
  report('middle')
  scroller.scrollTop = scroller.scrollHeight
  await wait(50)
  await firstScreen('jump to bottom')
  report('bottom')
  if (bad()) log('broken images present')
  // (the jumps may have gone on into the folders after it: back to the folder opened)
  const opened = sections[0]?.path ?? null
  scroller.scrollTop = 0
  for (let k = 0; k < 100 && cur !== opened; k++) await wait(20)
  if (dirs.length) {
    scroller.scrollTop = 0
    await wait(100)
    ;(scroller.querySelector('.tile.dir') as HTMLElement | null)?.click()
    const t1 = performance.now()
    while (!files.length && performance.now() - t1 < 20000) await wait(10)
    await firstScreen(`opened subfolder ${cur}`)
    report('subfolder')
    // Folders one after another: scrolling down goes on into the next one.
    const from = cur
    for (let k = 0; k < 60 && cur === from; k++) {
      scroller.scrollTop += Math.round(scroller.clientHeight * 0.8)
      await wait(120)
    }
    await wait(800)
    const head = document.querySelector(`.sec-head[data-folder="${CSS.escape(cur ?? '')}"]`)
    log(
      `chain: ${from ? baseName(from) : '-'} -> ${cur ? baseName(cur) : '-'} sticky="${sticky.querySelector('.nm')?.textContent}" tree="${tree.selected ? baseName(tree.selected) : '-'}" ` +
        `parts=${sections.map((s) => baseName(s.path) + ':' + s.state + ':' + s.files.length).join(',')} tiles=${rendered.size} headingTop=${head ? Math.round(head.getBoundingClientRect().top - scroller.getBoundingClientRect().top) : '-'} ` +
        `scroll=${Math.round(scroller.scrollTop)}/${scroller.scrollHeight - scroller.clientHeight} tops=${sections.map((s) => s.top).join(',')}`,
    )
    await firstScreen(`next folder ${cur}`)
    $('up').click()
    await wait(500)
    report(`after up: ${cur}`)
  }
  await selectionTest(log, wait)
  function bad() {
    return [...scroller.querySelectorAll('img')].some((i) => (i as HTMLImageElement).complete && (i as HTMLImageElement).naturalWidth === 0)
  }
}
selftest()

/** Selection, preview, large view and labels, driven like a user would (never
 * opens anything in another app). Logged as "[ui] ..." lines. */
/** Moves and deletes for real, through the real questions. Only in a folder made for
 * it (named "ponponthumbs-selftest..."), with the subfolders a (photos) and b. */
async function filesTest(root: string, log: (m: string) => Promise<unknown>) {
  const wait = (ms: number) => new Promise((r) => setTimeout(r, ms))
  const until = async (ok: () => boolean, ms = 15000) => {
    for (const t = performance.now(); !ok() && performance.now() - t < ms; ) await wait(20)
    return ok()
  }
  const [a, b] = [join(root, 'a'), join(root, 'b')]
  const names = async (p: string) => ((await invoke<PeekOut>('refresh_folder', { path: p })).files.map((f) => f.name).join(','))
  await openFolder(a, { reroot: false })
  await until(() => files.length > 0 && files.every((f) => f.state !== 0))
  await wait(500)
  log(`before: a=${await names(a)} b=${await names(b)}`)
  /** Runs it and presses the button (or not) of every question. */
  const answer = async (what: string, run: Promise<unknown>, yes: boolean, tick = false) => {
    let done = false
    run.finally(() => (done = true))
    while (!done) {
      if (question && !$('ask').classList.contains('wait')) {
        log(`${what}: asked "${$('ask-title').textContent}" / ${$('ask-lines').textContent} / ${[...document.querySelectorAll('#ask-files li')].map((e) => e.textContent).join(', ')} / [${$('ask-ok').textContent}] focus=${document.activeElement?.id}${$('ask-choice').hidden ? '' : ` choice="${$('ask-tick-text').textContent}" ${$<HTMLInputElement>('ask-tick').checked}`}`)
        if (tick) $('ask-tick').click()
        $(yes && !$('ask-ok').hidden ? 'ask-ok' : 'ask-no').click()
      }
      await wait(30)
    }
    await wait(300)
    log(`${what}: said "${$('toast').hidden ? '' : $('toast-text').textContent}" a=${await names(a)} b=${await names(b)} shown=${sections.map((s) => `${baseName(s.path)}:${s.files.length}(${s.files.filter((f) => f.state === 0).length} waiting)`).join(' ')} sel=${sel ? baseName(sel) : '-'}`)
  }
  const pick = (n: string) => files.find((f) => f.name === n)!
  if (await names(join(root, 'pictures')).then(() => true, () => false)) await picturesTest(log, wait, until, answer)
  log(`folders: ${sections.map((s) => `${baseName(s.path)}:${s.files.length}`).join(' ')}`)
  await answer('move, no', movePhoto(files[0], b), false)
  await answer('move', movePhoto(files[0], b), true)
  await answer('undo', undoMove(), true)
  const live = files.find((f) => f.video)
  if (live) await answer('move live', movePhoto(live, b), true)
  if (live) await answer('undo live', undoMove(), true)
  // A photo with a RAW file of the same name beside it (raw*.jpg, raw*.CR3)
  const beside = files.find((f) => f.name.startsWith('raw') && !f.raw)
  if (beside) {
    await answer('move, RAW beside', movePhoto(beside, b), true)
    await answer('undo', undoMove(), true)
    rawBtn.click()
    await wait(300)
    log(`RAW hidden: button="${rawBtn.textContent}" shown=${files.map((f) => f.name).join(',')}`)
    await answer('move, RAW beside, ticked', movePhoto(pick(beside.name), b), true, true)
    await answer('undo', undoMove(), true)
    rawBtn.click()
    await wait(300)
    log(`RAW shown: shown=${files.map((f) => `${f.name}:${f.state}:${f.taken}`).join(',')}`)
  }
  const taken = files.find((f) => f.name.startsWith('taken'))
  if (taken) await answer('name taken', movePhoto(pick(taken.name), b), true)
  const f = files.find((x) => x.name.startsWith('delete'))
  if (f) {
    select(f.path)
    await answer('delete, no', deletePhoto(f), false)
    await answer('delete', deletePhoto(pick(f.name)), true)
  }
  // The album: all photos of a, copied to the folder "copies" (if there is one), twice.
  const copies = join(root, 'copies')
  if (await names(copies).then(() => true, () => false)) {
    await openFolder(a, { reroot: false })
    await until(() => files.length > 0 && files.every((f) => f.state !== 0))
    files.forEach((f) => album.has(f.path) || album.toggle(f))
    await openFolder(b, { reroot: false })
    await until(() => album.items.every((x) => x.id !== null))
    log(`album: ${$('al-count').textContent} / ${album.items.map((x) => x.files.map((f) => f.name).join('+')).join(', ')}`)
    for (const what of ['copy', 'copy again']) {
      const t = performance.now()
      await answer(what, oneOp(() => album.copyTo(copies)), true)
      log(`${what}: ${Math.round(performance.now() - t)} ms, copies=${await names(copies).catch(String)} album=${album.items.length}`)
    }
  }
  log('files done')
}

/** What the preview and the large view show, one after another, each with its time:
 * nothing empty or coarse may come between two photos. In the folder open now. */
async function picturesTest(
  log: (m: string) => Promise<unknown>,
  wait: (ms: number) => Promise<unknown>,
  until: (ok: () => boolean, ms?: number) => Promise<boolean>,
  answer: (what: string, run: Promise<unknown>, yes: boolean) => Promise<void>,
) {
  let seen: string[] = []
  let [last, t0] = ['', 0]
  const look = (box: HTMLElement) => {
    const i = [...box.querySelectorAll('img')].at(-1)
    if (!i) return box.querySelector('.pic-text')?.textContent ?? 'EMPTY'
    const src = decodeURIComponent(i.src)
    return `${src.includes('view') ? '' : 'small '}${src.split('?')[0].split('/').pop()}${i.complete && i.naturalWidth ? '' : ' NOT READY'}`
  }
  const note = () => {
    const now = `${look(preview.box)} [${preview.nameEl.textContent}]${viewer.isOpen() ? ` | ${viewer.opening() ? 'list' : look(viewer.stage)}` : ''}`
    if (now !== last) seen.push(`${Math.round(performance.now() - t0)}ms ${now}`)
    last = now
  }
  const watch = new MutationObserver(note)
  for (const e of [$('preview'), $('viewer')]) watch.observe(e, { subtree: true, childList: true, attributes: true, characterData: true })
  const step = async (what: string, run: () => unknown, settled: () => boolean) => {
    ;[seen, last, t0] = [[], '', performance.now()]
    note()
    run()
    const ok = await until(settled, 15000)
    await wait(300)
    log(`pictures, ${what}: ${ok ? '' : 'DID NOT SETTLE '}${seen.join(' -> ')}`)
  }
  const shown = () => preview.pic.settled && preview.f?.path === sel
  const list = files.filter((f) => !f.video)
  await step('first', () => select(list[0].path), shown)
  await step('next', () => moveSelection('ArrowRight'), shown)
  await step('large view', () => viewer.open(list[2].path), () => viewer.pic.settled)
  await step('large view, next', () => viewer.step(1), () => viewer.pic.settled)
  viewer.close()
  await until(shown)
  await until(() => sections.length > 1)
  await step('last of the folder', () => select(files[files.length - 1].path), shown)
  await step('into the next folder', () => moveSelection('ArrowRight'), shown)
  await step('back', () => moveSelection('ArrowLeft'), shown)
  const broken = list.find((f) => f.name.startsWith('unread'))
  if (broken) {
    await step('one that cannot be opened', () => select(broken.path), shown)
    log(`pictures, not opened: state=${broken.state} size=${broken.size}`)
  }
  const doomed = files.find((f) => f.name.startsWith('gone'))
  if (doomed) {
    await step('to be deleted', () => select(doomed.path), shown)
    ;[seen, last, t0] = [[], '', performance.now()]
    await answer('delete, looked at', deletePhoto(doomed), true)
    log(`pictures, deleted: ${seen.join(' -> ')}`)
  }
  watch.disconnect()
}

async function selectionTest(log: (m: string) => Promise<unknown>, wait: (ms: number) => Promise<unknown>) {
  if (!curSec?.files.length) return
  scroller.scrollTop = 0
  await wait(300)
  // (the folder of the list tested: the current one may change with the screen)
  const files = [...(curSec?.files ?? [])]
  if (!files.length) return
  const until = async (ok: () => boolean, ms: number) => {
    const t = performance.now()
    while (!ok() && performance.now() - t < ms) await wait(20)
    return Math.round(performance.now() - t)
  }
  const pvImg = () => preview.box.querySelector('img') as HTMLImageElement | null
  const sharp = () => {
    const i = pvImg()
    return !!i && i.src.startsWith(convertFileSrc('', 'view').replace(/\/$/, '')) && i.complete && i.naturalWidth > 0
  }
  const tile = (k: number) => scroller.querySelector(`.tile[data-path="${CSS.escape(files[k].path)}"]`) as HTMLElement | null
  // 1. One click: selected, preview shows it, nothing opens. (A failed file shows a
  //    message instead; checked once, then a photo.)
  const failed = files.findIndex((f) => f.state === 2 && !f.video)
  if (failed >= 0) {
    tile(failed)?.click()
    await wait(1500)
    log(`select failed file: sel=${sel === files[failed].path} text="${preview.box.textContent}" name="${preview.nameEl.textContent}"`)
  }
  const first = Math.max(0, files.findIndex((f) => f.state === 1 && !f.video))
  tile(first)?.click()
  const tSharp = await until(sharp, 10000)
  const img = pvImg()
  log(
    `select: sel=${sel === files[first].path} tileSel=${!!tile(first)?.classList.contains('sel')} viewer=${viewer.isOpen()} ` +
      `preview=${img ? img.naturalWidth + 'x' + img.naturalHeight : '-'} sharp=${sharp()} in ${tSharp} ms ` +
      `box=${preview.box.clientWidth}x${preview.box.clientHeight} date="${preview.dateEl.textContent}" about="${preview.dateEl.title}"`,
  )
  // 2. Arrow keys, fast: only the last one is loaded, no stale picture afterwards.
  const key = (k: string) => document.dispatchEvent(new KeyboardEvent('keydown', { key: k, bubbles: true }))
  for (let k = 0; k < 4; k++) key('ArrowRight')
  key('ArrowDown')
  await wait(30)
  const target = sel
  await until(sharp, 10000)
  await wait(500) // anything stale would have arrived by now
  const shown = pvImg()?.src ?? ''
  const want = convertFileSrc(target ?? '', 'view')
  log(`arrows: sel=${target ? baseName(target) : '-'} (index ${target ? index.get(target) : '-'}, cols ${cols}) previewMatches=${shown.startsWith(want)} name="${preview.nameEl.textContent}"`)
  // 3. Double click: the large view, upright and sharp; ← → move; Esc returns.
  const k0 = target ? index.get(target)! : 0
  // A double click as the browser sends it: two clicks, then dblclick.
  tile(k0)?.click()
  tile(k0)?.click()
  tile(k0)?.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))
  const vImg = () => viewer.stage.querySelector('img') as HTMLImageElement | null
  const tView = await until(() => !!vImg()?.complete && (vImg()?.naturalWidth ?? 0) > 0 && vImg()!.src.includes('ch='), 15000)
  log(`viewer: open=${viewer.isOpen()} img=${vImg() ? vImg()!.naturalWidth + 'x' + vImg()!.naturalHeight : '-'} in ${tView} ms (shown after ${viewer.pic.tookMs} ms) count="${$('vw-count').textContent}" date="${$('vw-date').textContent}" msg="${viewer.stage.querySelector('.pic-text')?.textContent ?? ''}"`)
  key('ArrowRight')
  key('ArrowRight')
  await until(() => !!vImg()?.complete && (vImg()?.naturalWidth ?? 0) > 0, 15000)
  const last = viewer.path
  log(`viewer next: shown after ${viewer.pic.tookMs} ms count="${$('vw-count').textContent}" name="${$('vw-name').textContent}" img=${vImg() ? vImg()!.naturalWidth + 'x' + vImg()!.naturalHeight : '-'}`)
  key('Escape')
  await wait(100)
  log(`viewer closed: open=${viewer.isOpen()} selIsLastSeen=${sel === last} tileSel=${!!(sel && scroller.querySelector(`.tile.sel[data-path="${CSS.escape(sel)}"]`))}`)
  // 4. Labels: capture time / file name.
  const labels = () =>
    [...scroller.querySelectorAll('.tile:not(.dir) .lbl')]
      .slice(0, 8)
      .map((e) => e.textContent + (e.classList.contains('wait') ? '[wait]' : ''))
      .join(' | ')
  const before = labelMode
  if (labelMode === 'name') labelBtn.click()
  await until(() => !datesPending, 20000)
  await wait(200)
  log(`labels date: button="${labelBtn.textContent}" ${labels()}`)
  labelBtn.click()
  await wait(100)
  log(`labels name: button="${labelBtn.textContent}" ${labels()}`)
  if (before !== labelMode) labelBtn.click()
  // 5. Headings by month and day, then back (not remembered during a self test).
  const mode = groupMode
  for (const g of ['month', 'day', mode] as GroupMode[]) {
    ;(groupEl.querySelector(`button[data-g="${g}"]`) as HTMLElement).click()
    await until(() => !datesPending, 20000)
    await wait(200)
    const heads = [...scroller.querySelectorAll('.sec-head')].map((e) => `"${e.querySelector('.nm')?.textContent}"`)
    log(`headings ${g}: groups=${curSec?.groups?.length ?? '-'} shown=${heads.join(',')} scroll=${Math.round(scroller.scrollTop)}`)
  }
  // 6. Side panel: the tree keeps room.
  log(`side: tree=${$('tree').clientHeight}px preview=${$('preview').clientHeight}px window=${window.innerHeight}px`)
}
