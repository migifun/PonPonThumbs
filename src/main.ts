// PonPonThumbs UI: folder tree (left) + virtualized thumbnail grid (right).
// Only the tiles on screen exist in the DOM, so 1000+ photos scroll smoothly.

import { invoke, convertFileSrc } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open as openDialog, ask } from '@tauri-apps/plugin-dialog'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { formatDuration } from './format.ts'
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
/** items: [path, state, seq, size, mtime, dur] (size/mtime as seen when the file was opened) */
type ThumbItem = [string, number, number, number | null, number | null, number | null]
type ThumbsOut = { gen: number; items: ThumbItem[]; done: number; total: number; elapsed_ms: number }

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T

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
let early: { kind: 'listing' | 'thumbs' | 'confirmed' | 'error'; payload: any }[] = []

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
    lbl.textContent = f.name
    el.title = f.name
    fillBox(el, box, f)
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
    layout()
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
  if (files.length && vLast >= 0 && key !== lastVisible) {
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
}

let raf = 0
scroller.addEventListener('scroll', () => {
  if (!raf) raf = requestAnimationFrame(() => ((raf = 0), render()))
})
let resizeRaf = 0
new ResizeObserver(() => {
  cancelAnimationFrame(resizeRaf)
  resizeRaf = requestAnimationFrame(() => render(true))
}).observe(scroller)

scroller.addEventListener('click', (e) => {
  const el = (e.target as HTMLElement).closest('.tile') as HTMLDivElement | null
  if (!el) return
  const i = Number(el.dataset.i)
  if (i < dirs.length) openFolder(dirs[i])
  else invoke('open_file', { path: files[i - dirs.length].path }).catch((err) => alertStatus(String(err)))
})

const zoom = $<HTMLInputElement>('zoom')
zoom.value = String(tileW)
zoom.addEventListener('input', () => {
  const anchor = scroller.scrollTop / Math.max(1, scroller.scrollHeight)
  tileW = Number(zoom.value)
  localStorage.setItem('zoom', zoom.value)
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
}

function handleThumbs(t: ThumbsOut) {
  if (t.gen !== gen) return
  for (const item of t.items) {
    lateStates.set(item[0], item)
    const i = index.get(item[0])
    if (i === undefined) continue
    applyResult(files[i], item)
    const el = rendered.get(i + dirs.length)
    if (el) fillBox(el, el.firstChild as HTMLDivElement, files[i])
  }
  updateStatus()
  csRefreshCurrent()
}

function dispatch(kind: 'listing' | 'thumbs' | 'confirmed' | 'error', payload: any) {
  if (payload.gen > gen) {
    early.push({ kind, payload }) // belongs to the folder we're just opening
    return
  }
  if (payload.gen !== gen) return
  if (kind === 'listing') handleListing(payload)
  else if (kind === 'thumbs') handleThumbs(payload)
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
  localStorage.setItem('last', path)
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
    localStorage.setItem('root', path)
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
  function bad() {
    return [...scroller.querySelectorAll('img')].some((i) => (i as HTMLImageElement).complete && (i as HTMLImageElement).naturalWidth === 0)
  }
}
selftest()
