// PonPonThumbs UI: folder tree (left) + virtualized thumbnail grid (right).
// Only the tiles on screen exist in the DOM, so 1000+ photos scroll smoothly.

import { invoke, convertFileSrc } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open as openDialog, ask } from '@tauri-apps/plugin-dialog'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { dateLabel, formatDuration, type DateLabel } from './format.ts'
import { ClickPairs } from './clicks.ts'
import { clampSide, previewHeight, PV_MIN, PV_RATIO, PV_ROOM, scrollForAnchor, storedNumber } from './layout.ts'
import { CacheStatusStore, type CacheStatus } from './cachestatus.ts'
import { baseName, isUnder, join, looksLikeMediaFile, parentOf } from './paths.ts'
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
let errorMsg = ''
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
const rendered = new Map<number, HTMLDivElement>()

function thumbUrl(f: FileInfo) {
  return convertFileSrc(f.path, 'thumb') + `?v=${f.size}-${f.mtime}`
}

function layout() {
  const w = scroller.clientWidth - PAD * 2
  cols = Math.max(1, Math.floor((w + GAP) / (tileW + GAP)))
  cellW = Math.floor((w - GAP * (cols - 1)) / cols)
  rowH = cellW + LABEL + GAP
  const n = dirs.length + files.length
  spacer.style.height = `${Math.ceil(n / cols) * rowH + PAD * 2}px`
}

function fillBox(el: HTMLDivElement, box: HTMLDivElement, f: FileInfo) {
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
    } else {
      const ph = document.createElement('div')
      ph.className = 'ph vph'
      ph.textContent = '▶'
      box.append(ph)
    }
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
  return dateLabel(f.taken, f.mtime, f.state === 0 || datesPending || takenReading.has(f.path))
}

/** the photo whose capture time is to be read or being read (only one: the latest) */
let takenWanted: string | null = null
let takenTicket = 0
let takenTimer = 0

/** The capture time of one photo shown in the preview or large view, when it is
 * not known yet (thumbnail made before times were kept, or no thumbnail at all).
 * Only the photo the selection settles on is read: photos passed over quickly
 * are not, and a newer request replaces the older one (also in the backend, so a
 * read that never returns does not pile up). */
function readTaken(f: FileInfo) {
  if (f.taken !== null || f.state === 0 || takenWanted === f.path) return
  stopTaken()
  takenWanted = f.path
  takenReading.add(f.path)
  const t = ++takenTicket
  const g = gen
  const done = (taken: string | null) => {
    if (g !== gen) return
    if (taken !== null) f.taken = taken
    if (t === takenTicket) {
      takenWanted = null
      takenReading.delete(f.path)
    }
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
  lbl.classList.remove('file-date', 'wait')
  if (labelMode === 'name') {
    lbl.textContent = f.name
    el.title = f.name
    return
  }
  const d = dateOf(f)
  lbl.textContent = d.short
  if (d.kind === 'file') lbl.classList.add('file-date')
  if (d.kind === 'wait' || d.kind === 'unknown') lbl.classList.add('wait')
  el.title = `${f.name}\n${d.kind === 'taken' ? '撮影 ' + d.long : d.kind === 'file' ? '撮影日の記録なし（ファイルの日付 ' + d.long + '）' : d.long}`
}

function makeTile(i: number): HTMLDivElement {
  const el = document.createElement('div')
  el.className = 'tile'
  el.dataset.i = String(i)
  const box = document.createElement('div')
  box.className = 'box'
  const lbl = document.createElement('div')
  lbl.className = 'lbl'
  el.append(box, lbl)
  if (i < dirs.length) {
    el.classList.add('dir')
    box.textContent = '📁'
    lbl.append(csMark(dirs[i]), baseName(dirs[i]))
    el.title = baseName(dirs[i])
  } else {
    const f = files[i - dirs.length]
    fillLabel(el, lbl, f)
    fillBox(el, box, f)
    if (f.path === sel) el.classList.add('sel')
  }
  return el
}

function placeTile(el: HTMLDivElement, i: number) {
  const r = Math.floor(i / cols)
  const c = i % cols
  el.style.width = `${cellW}px`
  ;(el.firstChild as HTMLDivElement).style.height = `${cellW - 8}px`
  el.style.transform = `translate(${PAD + c * (cellW + GAP)}px, ${PAD + r * rowH}px)`
}

let lastVisible = ''
let visTimer = 0
function render(relayout = false) {
  if (relayout) {
    // Keep the photo at the top of the screen where it is when the number of
    // columns changes (window or left column resized).
    // During a drag of the left column the photo of where it started is kept, so
    // many changes back and forth do not creep.
    const oldCols = cols
    const oldRowH = rowH
    const pos = Math.max(0, scroller.scrollTop - PAD) / oldRowH
    const anchor = (colDragging && dragAnchor) || { item: Math.floor(pos) * oldCols, frac: pos % 1 }
    if (colDragging) dragAnchor = anchor
    layout()
    if ((cols !== oldCols || rowH !== oldRowH) && (pos > 0 || anchor.item > 0)) {
      scroller.scrollTop = scrollForAnchor(anchor.item, anchor.frac, cols, rowH, PAD)
    }
    for (const [i, el] of rendered) placeTile(el, i)
  }
  const n = dirs.length + files.length
  const top = scroller.scrollTop
  const h = scroller.clientHeight
  const firstRow = Math.max(0, Math.floor((top - PAD) / rowH))
  const lastRow = Math.floor((top + h - PAD) / rowH)
  const from = Math.max(0, (firstRow - 2) * cols)
  const to = Math.min(n - 1, (lastRow + 3) * cols - 1)
  for (const [i, el] of rendered) {
    if (i < from || i > to) {
      el.remove()
      rendered.delete(i)
    }
  }
  const frag = document.createDocumentFragment()
  for (let i = from; i <= to; i++) {
    if (rendered.has(i)) continue
    const el = makeTile(i)
    placeTile(el, i)
    rendered.set(i, el)
    frag.append(el)
  }
  scroller.append(frag)

  // Tell the backend which photos are on screen, so it reads those first.
  const vFirst = Math.max(0, firstRow * cols - dirs.length)
  const vLast = Math.min(files.length - 1, (lastRow + 1) * cols - 1 - dirs.length)
  const key = `${gen}:${vFirst}:${vLast}`
  if (files.length && vLast >= 0 && key !== lastVisible && !colDragging) {
    lastVisible = key
    clearTimeout(visTimer)
    const g = gen
    visTimer = window.setTimeout(() => invoke('set_visible', { gen: g, first: vFirst, last: Math.max(vFirst, vLast) }), 30)
  }
  updateEmpty()
}

function resetGrid() {
  for (const el of rendered.values()) el.remove()
  rendered.clear()
  lastVisible = ''
  dragAnchor = null // (a folder opened while the column is dragged starts at its top)
}

let raf = 0
scroller.addEventListener('scroll', () => {
  if (!raf) raf = requestAnimationFrame(() => ((raf = 0), render()))
})
/** the left column's width is being dragged (the backend hears where we are once, at the end) */
let colDragging = false
/** the photo at the top when that drag started */
let dragAnchor: { item: number; frac: number } | null = null
let resizeRaf = 0
new ResizeObserver(() => {
  cancelAnimationFrame(resizeRaf)
  resizeRaf = requestAnimationFrame(() => render(true))
}).observe(scroller)

function tileAt(e: Event): number | null {
  const el = (e.target as HTMLElement).closest('.tile') as HTMLDivElement | null
  return el ? Number(el.dataset.i) : null
}

// One click selects (and shows it in the preview); folders still open at once,
// as they have nothing to preview. Double click (or Enter) opens.
// A double click opens only if both its clicks hit the same photo: not after a
// click that opened a folder, nor after a click on another photo.
const clicks = new ClickPairs()
scroller.addEventListener('click', (e) => {
  const i = tileAt(e)
  if (i === null || i < dirs.length) clicks.click(null)
  if (i === null) return
  if (i < dirs.length) openFolder(dirs[i])
  else {
    clicks.click(files[i - dirs.length].path)
    select(files[i - dirs.length].path)
  }
})
scroller.addEventListener('dblclick', (e) => {
  const i = tileAt(e)
  if (i === null || i < dirs.length) return
  const f = files[i - dirs.length]
  if (clicks.opens(f.path)) openItem(f)
})
scroller.addEventListener('contextmenu', (e) => {
  const i = tileAt(e)
  e.preventDefault()
  if (i === null || i < dirs.length) return
  const f = files[i - dirs.length]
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

function select(path: string | null, scroll = false) {
  if (path === sel) {
    if (scroll && path) ensureVisible(path)
    return
  }
  const old = sel === null ? undefined : index.get(sel)
  if (old !== undefined) rendered.get(old + dirs.length)?.classList.remove('sel')
  sel = path
  const i = path === null ? undefined : index.get(path)
  if (i !== undefined) {
    rendered.get(i + dirs.length)?.classList.add('sel')
    if (scroll) ensureVisible(path!)
  }
  preview.show(i === undefined ? null : files[i])
}

/** Scrolls just enough for the selected tile to be fully on screen. */
function ensureVisible(path: string) {
  const i = index.get(path)
  if (i === undefined) return
  const y = PAD + Math.floor((i + dirs.length) / cols) * rowH
  if (y < scroller.scrollTop) scroller.scrollTop = y - PAD
  else if (y + rowH > scroller.scrollTop + scroller.clientHeight) scroller.scrollTop = y + rowH - scroller.clientHeight + PAD
}

/** Arrow keys over the grid: photos and videos only (folders open with a click). */
function moveSelection(key: string) {
  if (!files.length) return
  const cur = sel === null ? undefined : index.get(sel)
  if (cur === undefined) {
    // First press: the first photo on screen.
    const firstRow = Math.max(0, Math.floor((scroller.scrollTop - PAD) / rowH))
    const first = Math.min(files.length - 1, Math.max(0, firstRow * cols - dirs.length))
    select(files[first].path, true)
    return
  }
  const step = key === 'ArrowLeft' ? -1 : key === 'ArrowRight' ? 1 : key === 'ArrowUp' ? -cols : cols
  const next = cur + step
  if (next < 0 || next >= files.length) {
    // Down on the last row with a gap below: go to the very last photo.
    if (key === 'ArrowDown' && Math.floor((cur + dirs.length) / cols) < Math.floor((files.length - 1 + dirs.length) / cols)) {
      select(files[files.length - 1].path, true)
    }
    return
  }
  select(files[next].path, true)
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
  for (const [i, el] of rendered) {
    if (i >= dirs.length) fillLabel(el, el.lastChild as HTMLDivElement, files[i - dirs.length])
  }
}

/** Old thumbnails (from before capture times were kept) get theirs looked up, once
 * the folder's thumbnails are done. Only when the times are shown. */
function maybeFillDates() {
  if (labelMode !== 'date' || !cur || !gen) return
  if (!files.some((f) => f.taken === null && f.state !== 0)) return
  datesPending = true
  refreshLabels()
  invoke('fill_dates', { gen, path: cur }).catch(() => {})
}

function handleDates(d: { gen: number; items: [string, string][]; done?: boolean }) {
  for (const [path, taken] of d.items) {
    const i = index.get(path)
    if (i !== undefined) files[i].taken = taken
  }
  if (d.done) datesPending = false
  refreshLabels()
  preview.refreshMeta()
}

const zoom = $<HTMLInputElement>('zoom')
zoom.value = String(tileW)
zoom.addEventListener('input', () => {
  const anchor = scroller.scrollTop / Math.max(1, scroller.scrollHeight)
  tileW = Number(zoom.value)
  save('zoom', zoom.value)
  resetGrid()
  layout()
  scroller.scrollTop = anchor * scroller.scrollHeight
  render()
})

// ------------------------------------------------------------------ status

function updateEmpty() {
  let msg = ''
  if (!cur) msg = '左上の「フォルダを選ぶ」から写真のフォルダを選んでください'
  else if (listing === 'error') msg = `フォルダを読めませんでした（${errorMsg}）`
  else if (listing === 'loading') msg = 'フォルダの中身を読んでいます…'
  else if (!dirs.length && !files.length) msg = '写真がありません'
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

function applyListing(l: ListingOut, keepScroll: boolean) {
  const top = scroller.scrollTop
  dirs = l.dirs.map((d) => join(l.path, d))
  files = l.files
  index = new Map(files.map((f, i) => [f.path, i]))
  // Results that happened after this listing was made (it was on its way meanwhile).
  for (const t of lateStates.values()) {
    const i = index.get(t[0])
    if (i !== undefined && t[2] > l.seq) applyResult(files[i], t)
  }
  resetGrid()
  layout()
  scroller.scrollTop = keepScroll ? top : 0
  render()
  updateStatus()
  tree.setChildren(l.path, l.dirs)
  maybeShowHeicNotice(files)
  // The selection stays if the photo is still there (the preview follows its new data).
  const s = sel
  sel = null
  if (s !== null && index.has(s)) select(s)
  else preview.show(null)
  maybeFillDates()
}

// ------------------------------------------------------------------ HEIC notice (Windows)

/** Shown at most once per launch, for the first folder with HEIC files. */
let heicNoticeDone = false
let heicSupport: Promise<HeicSupport> | null = null

async function maybeShowHeicNotice(list: FileInfo[]) {
  if (heicNoticeDone) return
  heicSupport ??= invoke<HeicSupport>('heic_support').catch(() => ({ status: 'unsupported' as const, detail: '', code: '' }))
  const support = await heicSupport
  // The user may have moved to another folder while the check was running.
  if (list !== files || heicNoticeDone) return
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
  applyListing(l, true)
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
  for (const item of t.items) {
    lateStates.set(item[0], item)
    const i = index.get(item[0])
    if (i === undefined) continue
    applyResult(files[i], item)
    const el = rendered.get(i + dirs.length)
    if (el) {
      fillBox(el, el.firstChild as HTMLDivElement, files[i])
      fillLabel(el, el.lastChild as HTMLDivElement, files[i])
    }
    if (item[0] === sel) preview.update(files[i])
    viewer.update(item[0])
  }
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
      errorMsg = payload.message
      updateEmpty()
      updateStatus()
    }
  }
}

let opening = 0
async function openFolder(path: string, opts: { reroot?: boolean } = {}) {
  const ticket = ++opening
  cur = path
  save('last', path)
  viewer.close(false)
  hideMenu()
  clicks.reset() // (open_folder stops the old folder's picture reads)
  stopTaken()
  sel = null
  datesPending = false
  preview.show(null)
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

  dirs = []
  files = []
  index = new Map()
  lateStates = new Map()
  listing = 'loading'
  listMs = 0
  finishedMs = 0
  openedAt = performance.now()
  resetGrid()
  layout()
  scroller.scrollTop = 0
  render()
  statusEl.textContent = ''

  let res: OpenResult
  try {
    res = await invoke<OpenResult>('open_folder', { path })
  } catch (e) {
    if (ticket !== opening) return
    listing = 'error'
    errorMsg = String(e)
    updateEmpty()
    return
  }
  if (ticket !== opening) return
  gen = res.gen
  if (res.cached) {
    listing = 'cached'
    applyListing(res.cached, false)
  }
  const pending = early.filter((e) => e.payload.gen === gen)
  early = early.filter((e) => e.payload.gen > gen)
  for (const e of pending) dispatch(e.kind, e.payload)
}

listen<ListingOut>('listing', (e) => dispatch('listing', e.payload))
listen<ThumbsOut>('thumbs', (e) => dispatch('thumbs', e.payload))
listen<{ gen: number; list_ms: number }>('listing-confirmed', (e) => dispatch('confirmed', e.payload))
listen<{ gen: number; message: string }>('listing-error', (e) => dispatch('error', e.payload))
listen<{ gen: number; items: [string, string][]; done?: boolean }>('dates', (e) => dispatch('dates', e.payload))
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

type TNode = { path: string; children: string[] | null; open: boolean }

const tree = new (class {
  root: string | null = null
  nodes = new Map<string, TNode>()
  selected: string | null = null
  el = $<HTMLDivElement>('tree')

  setRoot(path: string) {
    this.root = path
    save('root', path)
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
      row.className = 'node' + (p === this.selected ? ' sel' : '')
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
$('reload').addEventListener('click', () => cur && openFolder(cur))

document.addEventListener('keydown', (e) => {
  if (!$('menu').hidden && e.key === 'Escape') {
    hideMenu()
    return
  }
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
    const i = index.get(sel)
    if (i !== undefined) {
      e.preventDefault()
      openItem(files[i])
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
      if (cur) openFolder(cur)
    }
  }
  el.append(s, b)
}
setInterval(refreshCacheInfo, 10000)
refreshCacheInfo()

// ------------------------------------------------------------------ preview (bottom left)

/** URL of a picture for viewing, made from the whole file (see view_response).
 * `ch`: "p" preview / "v" large view; a newer request on a channel cancels the older. */
function viewUrl(f: FileInfo, max: number, ch: 'p' | 'v') {
  return convertFileSrc(f.path, 'view') + `?max=${max}&ch=${ch}&g=${gen}&v=${f.size}-${f.mtime}`
}

/** Pixels needed for a box (device pixels, in steps so small changes reuse the image). */
function neededPx(w: number, h: number, limit: number) {
  const px = Math.max(w, h) * (window.devicePixelRatio || 1)
  return Math.min(limit, Math.max(256, Math.ceil(px / 256) * 256))
}

function placeholderFor(f: FileInfo): HTMLElement {
  if (f.state === 0) {
    const s = document.createElement('div')
    s.className = 'spin'
    return s
  }
  const ph = document.createElement('div')
  ph.className = 'ph'
  ph.textContent = f.video ? '▶' : (f.name.split('.').pop() || '?').toUpperCase()
  return ph
}

function dateText(f: FileInfo): { text: string; file: boolean } {
  const d = dateOf(f)
  if (d.kind === 'taken') return { text: `撮影 ${d.long}`, file: false }
  if (d.kind === 'wait' || d.kind === 'unknown') return { text: d.long, file: false }
  return { text: d.long === '日付なし' ? '撮影日の記録なし' : `撮影日の記録なし（ファイルの日付 ${d.long}）`, file: true }
}

const preview = new (class {
  box = $<HTMLDivElement>('pv-box')
  nameEl = $<HTMLDivElement>('pv-name')
  dateEl = $<HTMLDivElement>('pv-date')
  f: FileInfo | null = null
  /** what is on screen: path + version + thumbnail state */
  key = ''
  token = 0
  timer = 0
  loading: HTMLImageElement | null = null
  /** size of the whole-file picture shown (0 = none yet) */
  shownMax = 0
  /** size of the one being read */
  loadingMax = 0

  show(f: FileInfo | null) {
    const key = f ? `${f.path}|${f.size}|${f.mtime}|${f.state}` : ''
    const sameFile = !!f && !!this.f && f.path === this.f.path && f.size === this.f.size && f.mtime === this.f.mtime
    this.f = f
    if (key === this.key || sameFile) {
      // Same picture, e.g. its thumbnail just arrived: the sharp one keeps loading
      // (or stays); the thumbnail only replaces a placeholder.
      this.key = key
      if (f && !this.shownMax && !this.box.querySelector('img')) {
        // The thumbnail arrived, or the file turned out unreadable: no more spinner.
        this.box.querySelectorAll('.ph, .spin').forEach((e) => e.remove())
        if (f.state === 1) {
          const img = new Image()
          img.draggable = false
          img.src = thumbUrl(f)
          this.box.prepend(img)
        } else {
          this.box.prepend(placeholderFor(f))
        }
      }
      if (f) readTaken(f)
      this.refreshMeta()
      return
    }
    this.key = key
    this.cancel()
    this.shownMax = 0
    this.box.replaceChildren()
    // Before the text: an unread capture time shows "reading", not "could not read".
    if (f) readTaken(f)
    this.refreshMeta()
    if (!f) {
      invoke('cancel_view', { ch: 'p' }).catch(() => {})
      const e = document.createElement('div')
      e.id = 'pv-empty'
      e.textContent = '写真を選ぶとここに表示します'
      this.box.append(e)
      return
    }
    // The thumbnail at once (already on this computer)...
    if (f.state === 1) {
      const img = new Image()
      img.draggable = false
      img.src = thumbUrl(f)
      this.box.append(img)
    } else {
      this.box.append(placeholderFor(f))
    }
    if (f.video) {
      const badge = document.createElement('div')
      badge.className = 'vbadge'
      badge.textContent = f.dur !== null ? `▶ ${formatDuration(f.dur)}` : '▶'
      this.box.append(badge)
    }
    // ...then the sharp one from the file, once the selection has settled (holding
    // an arrow key must not start a read for every photo passed).
    this.timer = window.setTimeout(() => this.load(), 150)
  }

  /** The selected file's data changed (thumbnail made, size learned). */
  update(f: FileInfo) {
    this.show(f)
  }

  cancel() {
    this.token++
    clearTimeout(this.timer)
    if (this.loading) {
      this.loading.onload = this.loading.onerror = null
      this.loading.src = ''
      this.loading = null
      // Dropping the image does not stop the read behind it: say so.
      invoke('cancel_view', { ch: 'p' }).catch(() => {})
    }
  }

  /** After the large view (which stops the preview's read): finish the picture. */
  resume() {
    if (this.f && !this.shownMax && !this.loading) {
      clearTimeout(this.timer)
      this.timer = window.setTimeout(() => this.load(), 150)
    }
  }

  load() {
    const f = this.f
    if (!f || f.size === null) return // names only: wait for the size (comes with the thumbnail)
    const t = ++this.token
    const max = neededPx(this.box.clientWidth, this.box.clientHeight, 2048)
    const img = new Image()
    img.draggable = false
    img.decoding = 'async'
    this.loading = img
    this.loadingMax = max
    img.onload = () => {
      if (t !== this.token) return
      this.loading = null
      this.shownMax = max
      // On top of the thumbnail (the badge stays above both).
      const badge = this.box.querySelector('.vbadge')
      this.box.querySelectorAll('img, .ph, .spin').forEach((e) => e.remove())
      this.box.prepend(img)
      if (badge) this.box.append(badge)
    }
    img.onerror = () => {
      if (t !== this.token) return
      this.loading = null
      // Keep the thumbnail if there is one; otherwise say so.
      if (!this.box.querySelector('img')) {
        this.box.querySelectorAll('.ph, .spin').forEach((e) => e.remove())
        const ph = document.createElement('div')
        ph.className = 'ph'
        ph.textContent = f.video ? '▶ この動画の絵は出せません' : 'この写真は表示できません'
        this.box.prepend(ph)
      }
    }
    img.src = viewUrl(f, max, 'p')
  }

  /** Bigger box after resizing: fetch a sharper picture if needed. */
  resized() {
    // Also while a picture is still coming: one made for the smaller box is not enough.
    const have = this.loading ? this.loadingMax : this.shownMax
    if (this.f && have && neededPx(this.box.clientWidth, this.box.clientHeight, 2048) > have) {
      this.cancel()
      this.timer = window.setTimeout(() => this.load(), 150)
    }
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
    this.dateEl.title = d.text
    this.dateEl.classList.toggle('file-date', d.file)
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
    render(true)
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
$('preview').addEventListener('dblclick', () => {
  const f = preview.f
  if (f) openItem(f)
})
$('preview').addEventListener('contextmenu', (e) => {
  e.preventDefault()
  if (preview.f) showMenu(e.clientX, e.clientY, preview.f)
})

// ------------------------------------------------------------------ large view

const viewer = new (class {
  el = $<HTMLDivElement>('viewer')
  stage = $<HTMLDivElement>('vw-stage')
  msg = $<HTMLDivElement>('vw-msg')
  path: string | null = null
  token = 0
  loading: HTMLImageElement | null = null
  /** ms from asking to showing the last picture (self test) */
  loadMs = 0
  /** the photo's size is not known yet: `update` starts the load */
  waiting = false

  /** The data of a photo changed (thumbnail result): start a load that waited. */
  update(path: string) {
    if (this.isOpen() && this.waiting && path === this.path) this.go(path)
    else if (this.isOpen() && path === this.path) this.refreshMeta()
  }

  refreshMeta() {
    const i = this.path === null ? undefined : index.get(this.path)
    if (!this.isOpen() || i === undefined) return
    const d = dateText(files[i])
    $('vw-date').textContent = d.text
    $('vw-date').classList.toggle('file-date', d.file)
  }

  isOpen() {
    return !this.el.hidden
  }

  /** Photos in folder order (videos open in the OS app, so they are skipped). */
  photos() {
    return files.filter((f) => !f.video)
  }

  open(path: string) {
    hideMenu()
    this.el.hidden = false
    this.go(path)
  }

  go(path: string) {
    const i = index.get(path)
    if (i === undefined) return
    const f = files[i]
    this.path = path
    this.cancel()
    const t = this.token
    // Only the picture on screen is kept: big ones are tens of MB decoded.
    this.stage.querySelectorAll('img').forEach((e) => e.remove())
    this.msg.textContent = ''
    const list = this.photos()
    const k = list.findIndex((p) => p.path === path)
    $('vw-count').textContent = `${k + 1} / ${list.length}`
    $<HTMLButtonElement>('vw-prev').disabled = k <= 0
    $<HTMLButtonElement>('vw-next').disabled = k < 0 || k >= list.length - 1
    $('vw-name').textContent = f.name
    $('vw-name').title = f.path
    this.waiting = false
    readTaken(f)
    this.refreshMeta()
    // The thumbnail, enlarged, until the real picture is ready.
    if (f.state === 1) {
      const th = new Image()
      th.draggable = false
      th.className = 'vw-thumb'
      th.src = thumbUrl(f)
      this.stage.prepend(th)
    }
    if (f.size === null) {
      // Not opened yet (new folder): started again when its thumbnail result comes.
      this.msg.textContent = '読み込み待ち…'
      this.waiting = true
      return
    }
    const max = neededPx(this.stage.clientWidth, this.stage.clientHeight, 4096)
    const img = new Image()
    img.draggable = false
    img.decoding = 'async'
    this.loading = img
    const slow = window.setTimeout(() => t === this.token && (this.msg.textContent = '読み込み中…'), 400)
    const t0 = performance.now()
    img.onload = () => {
      clearTimeout(slow)
      if (t !== this.token) return
      this.loadMs = Math.round(performance.now() - t0)
      this.loading = null
      this.msg.textContent = ''
      this.stage.querySelectorAll('img').forEach((e) => e.remove())
      this.stage.prepend(img)
    }
    img.onerror = () => {
      clearTimeout(slow)
      if (t !== this.token) return
      this.loading = null
      this.msg.textContent = 'この写真は表示できません（「OSのアプリで開く」で開けることがあります）'
    }
    img.src = viewUrl(f, max, 'v')
  }

  /** stopRead: nothing replaces it (closing), so tell the backend to stop the
   * read; a newer request does that by itself (and a late cancel could hit it). */
  cancel(stopRead = false) {
    this.token++
    this.waiting = false
    if (this.loading) {
      this.loading.onload = this.loading.onerror = null
      this.loading.src = ''
      this.loading = null
      if (stopRead) invoke('cancel_view', { ch: 'v' }).catch(() => {})
    }
  }

  step(d: number) {
    const list = this.photos()
    const k = list.findIndex((p) => p.path === this.path)
    const next = list[k + d]
    if (k >= 0 && next) this.go(next.path)
  }

  /** reselect: the last photo seen becomes the selection (and is scrolled to). */
  close(reselect = true) {
    if (!this.isOpen()) return
    this.cancel(true)
    this.el.hidden = true
    this.stage.querySelectorAll('img').forEach((e) => e.remove())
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
$('vw-os').addEventListener('click', () => {
  const i = viewer.path === null ? undefined : index.get(viewer.path)
  if (i !== undefined) openInOs(files[i])
})
$('vw-stage').addEventListener('contextmenu', (e) => {
  e.preventDefault()
  const i = viewer.path === null ? undefined : index.get(viewer.path)
  if (i !== undefined) showMenu(e.clientX, e.clientY, files[i], true)
})
// Resized window: a sharper picture if the stage grew past it.
let resizeViewTimer = 0
window.addEventListener('resize', () => {
  if (viewer.isOpen() && viewer.path) {
    clearTimeout(resizeViewTimer)
    resizeViewTimer = window.setTimeout(() => viewer.isOpen() && viewer.path && viewer.go(viewer.path), 300)
  }
})

// ------------------------------------------------------------------ right-click menu

function showMenu(x: number, y: number, f: FileInfo, inViewer = false) {
  const m = $<HTMLDivElement>('menu')
  m.replaceChildren()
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
    return [...rendered.entries()].filter(([i, el]) => {
      const y = PAD + Math.floor(i / cols) * rowH
      return y + rowH > top && y < bottom && el.querySelector('.spin')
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
  if (dirs.length) {
    scroller.scrollTop = 0
    await wait(100)
    ;(scroller.querySelector('.tile.dir') as HTMLElement | null)?.click()
    const t1 = performance.now()
    while (!files.length && performance.now() - t1 < 20000) await wait(10)
    await firstScreen(`opened subfolder ${cur}`)
    report('subfolder')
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
async function selectionTest(log: (m: string) => Promise<unknown>, wait: (ms: number) => Promise<unknown>) {
  if (!files.length) return
  scroller.scrollTop = 0
  await wait(300)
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
  const tile = (k: number) => scroller.querySelector(`.tile[data-i="${k + dirs.length}"]`) as HTMLElement | null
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
      `box=${preview.box.clientWidth}x${preview.box.clientHeight} date="${preview.dateEl.textContent}" fileDate=${preview.dateEl.classList.contains('file-date')}`,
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
  const vImg = () => viewer.stage.querySelector('img:not(.vw-thumb)') as HTMLImageElement | null
  const tView = await until(() => !!vImg()?.complete && (vImg()?.naturalWidth ?? 0) > 0 && vImg()!.src.includes('ch=v'), 15000)
  log(`viewer: open=${viewer.isOpen()} img=${vImg() ? vImg()!.naturalWidth + 'x' + vImg()!.naturalHeight : '-'} in ${tView} ms (load ${viewer.loadMs} ms) count="${$('vw-count').textContent}" date="${$('vw-date').textContent}" msg="${viewer.msg.textContent}"`)
  key('ArrowRight')
  key('ArrowRight')
  await until(() => !!vImg()?.complete && (vImg()?.naturalWidth ?? 0) > 0, 15000)
  const last = viewer.path
  log(`viewer next: load ${viewer.loadMs} ms count="${$('vw-count').textContent}" name="${$('vw-name').textContent}" img=${vImg() ? vImg()!.naturalWidth + 'x' + vImg()!.naturalHeight : '-'}`)
  key('Escape')
  await wait(100)
  log(`viewer closed: open=${viewer.isOpen()} selIsLastSeen=${sel === last} tileSel=${!!(sel && rendered.get(index.get(sel)! + dirs.length)?.classList.contains('sel'))}`)
  // 4. Labels: capture time / file name.
  const labels = () =>
    [...scroller.querySelectorAll('.tile:not(.dir) .lbl')]
      .slice(0, 8)
      .map((e) => e.textContent + (e.classList.contains('file-date') ? '[file]' : e.classList.contains('wait') ? '[wait]' : ''))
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
  // 5. Side panel: the tree keeps room.
  log(`side: tree=${$('tree').clientHeight}px preview=${$('preview').clientHeight}px window=${window.innerHeight}px`)
}
