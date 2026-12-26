// UI check with real mouse input (mouse.mjs opens /?review=<case> with this
// instead of mock.js and drives the page through the DevTools protocol: wheel,
// clicks, double clicks). Stands in for the backend, including the thumbnail
// work: the current folder's photos (visible ones first) and, when asked
// (set_shown), photos of other folders on screen. Nothing is polyfilled: the
// browser scrolls and draws by itself.
;(function () {
  const q = new URLSearchParams(location.search)
  const which = q.get('review')
  const LIB = '/lib'
  const taken = '2024-06-01 10:00:00'
  // case -> { folders: { path: count }, start, uncached: [paths], made: 'all' | [paths], readMs }
  const cases = {
    // 1: a folder with one photo after a long one, more small ones after it
    few: { folders: { '2023/day-a': 30, '2023/day-b': 30, '2023/day-c': 1, '2023/day-d': 2, '2023/day-e': 1, '2023/day-f': 2 }, start: '2023/day-c', made: 'all' },
    // 2: short folders at the very end, without thumbnails yet
    end: { folders: { '2023/day-g': 30, '2023/day-h': 20, '2023/day-i': 3, '2023/day-j': 3 }, start: '2023/day-g', made: ['2023/day-g', '2023/day-h'] },
    // 3, 4: the next folder below on screen, without thumbnails yet
    edge: { folders: { '2023/day-a': 12, '2023/day-b': 30 }, start: '2023/day-a', made: ['2023/day-a'] },
    // 5: going up into folders the cache does not know (listed slowly)
    up: { folders: { '2023/a': 100, '2023/b': 100, '2023/c': 100, '2023/d': 30 }, start: '2023/d', made: 'all', uncached: ['2023/a', '2023/b', '2023/c'], readMs: 400 },
    // 6: the end of a year goes on into the next year (and back)
    year: { folders: { '2023/12-30': 20, '2023/12-31': 20, '2024/01-01': 20, '2024/01-02': 20, '2025/01-01': 5 }, start: '2023/12-30', made: 'all' },
    yearup: { folders: { '2023/12-30': 20, '2023/12-31': 20, '2024/01-01': 20, '2024/01-02': 20 }, start: '2024/01-01', made: 'all' },
    // re-review 1: the very last folder, not in the cache, opened: the folder before still comes
    lastnew: { folders: { '2023/day-a': 30, '2023/day-b': 3 }, start: '2023/day-b', made: 'all', uncached: ['2023/day-a', '2023/day-b'], readMs: 60 },
    // re-review 2: the order of the folder list opened: photos right in a year, a photo
    // folder next to the years, 100 folders without photos, folders at different depths
    order: {
      folders: {
        '2023/day-a': 10,
        '2023-trip': 15,
        '2024': 5,
        '2024/day-b': 10,
        '2024/day-c': 10,
        'deep/a/b/c': 6,
        ...Object.fromEntries(Array.from({ length: 100 }, (_, i) => [`empty-${String(i).padStart(3, '0')}`, 0])),
        'zz-last': 8,
      },
      start: '2023/day-a',
      made: 'all',
      uncached: 'all',
      readMs: 20,
    },
    // ...and the reading stops when the screen leaves the end
    away: {
      folders: { 'a-first': 60, ...Object.fromEntries(Array.from({ length: 300 }, (_, i) => [`empty-${String(i).padStart(3, '0')}`, 0])) },
      start: 'a-first',
      made: 'all',
      uncached: 'all',
      readMs: 100,
    },
    // re-review 3: a little down and back at once: the folder below is still asked for
    wiggle: { folders: { '2023/day-a': 12, '2023/day-b': 60 }, start: '2023/day-a', made: ['2023/day-a'], thumbMs: 1500 },
    // re-review 4: the room below the last folder
    tail: { folders: { '2023/day-g': 30, '2023/day-h': 20, '2023/day-i': 3, '2023/day-j': 3 }, start: '2023/day-g', made: 'all' },
    // re-review 5: videos of the folder below on screen
    video: { folders: { '2023/day-a': 12, '2023/day-b': 6 }, start: '2023/day-a', made: ['2023/day-a'], videos: ['2023/day-b'] },
    // 3rd review: folders that could not be read (drive gone), then back
    lost1: { folders: { '2023/day-a': 12, '2023/day-b': 10, '2023/day-c': 10, '2024/day-d': 10 }, start: '2023/day-a', made: 'all', uncached: 'all', offline: ['2023/day-b'], readMs: 30 },
    lostyear: { folders: { '2023/day-a': 12, '2023/day-b': 10, '2023/day-c': 10, '2024/day-d': 10, '2024/day-e': 10 }, start: '2023/day-a', made: 'all', uncached: 'all', offline: ['2024'], readMs: 30 },
    lostup: { folders: { '2023/day-a': 10, '2023/day-b': 10, '2024/day-c': 30, '2024/day-d': 30 }, start: '2024/day-d', made: 'all', uncached: 'all', offline: ['2023'], readMs: 30 },
    lostall: { folders: { '2023/day-a': 10, '2023/day-b': 12, '2023/day-c': 10, '2024/day-d': 10 }, start: '2023/day-b', made: 'all', uncached: ['2023/day-a', '2023/day-c', '2024', '2024/day-d'], offline: 'all', readMs: 30 },
    // ...going up while a long search below goes on
    lastup: {
      folders: { '2023/day-a': 30, '2023/day-b': 12, ...Object.fromEntries(Array.from({ length: 100 }, (_, i) => [`empty-${String(i).padStart(3, '0')}`, 0])) },
      start: '2023/day-b',
      made: 'all',
      uncached: 'all',
      readMs: 60,
    },
    // ...a folder whose listing never comes back, then another folder opened
    hang: { folders: { 'a/day-1': 10, 'a/day-2': 10, b: 4, 'c/day-3': 10, 'c/day-4': 10 }, start: 'a/day-2', made: 'all', uncached: 'all', hang: ['b'], readMs: 30 },
  }
  const c = cases[which]
  const file = (dir, name, made) => ({ path: `${dir}/${name}`, name, size: 1000, mtime: Date.UTC(2025, 0, 15), state: made ? 1 : 0, video: name.endsWith('.mov'), dur: null, taken: made ? taken : null })
  const listings = {}
  const madeSet = new Set()
  const addDir = (parent, name) => {
    listings[parent] ||= { dirs: [], files: [] }
    if (!listings[parent].dirs.includes(name)) listings[parent].dirs.push(name)
  }
  for (const [rel, n] of Object.entries(c.folders)) {
    const dir = `${LIB}/${rel}`
    const parts = rel.split('/')
    let p = LIB
    for (const part of parts) {
      addDir(p, part)
      p = `${p}/${part}`
    }
    const made = c.made === 'all' || c.made.includes(rel)
    const short = parts[parts.length - 1]
    const ext = (c.videos || []).includes(rel) ? 'mov' : 'jpg'
    listings[dir] = { dirs: listings[dir]?.dirs || [], files: Array.from({ length: n }, (_, i) => file(dir, `${short}-p${String(i).padStart(3, '0')}.${ext}`, made)) }
    if (made) for (const f of listings[dir].files) madeSet.add(f.path)
  }
  for (const l of Object.values(listings)) l.dirs.sort()
  const uncached = new Set(c.uncached === 'all' ? Object.keys(listings).filter((p) => p !== LIB) : (c.uncached || []).map((r) => `${LIB}/${r}`))
  /** folders listed from the drive (not in the cache) */
  const diskReads = []
  /** the drive gone: 'all' or folders (with what is inside them); reads of them fail */
  let offline = c.offline === 'all' ? 'all' : (c.offline || []).map((r) => `${LIB}/${r}`)
  const isOff = (path) => offline === 'all' || offline.some((o) => path === o || path.startsWith(o + '/'))
  const failedReads = []
  const copy = (dir) => {
    const l = listings[dir] || { dirs: [], files: [] }
    return { dirs: [...l.dirs], files: l.files.map((f) => ({ ...f, state: madeSet.has(f.path) ? 1 : 0, taken: madeSet.has(f.path) ? taken : null })) }
  }

  const calls = []
  const cbs = {}
  const handlers = {}
  let nextId = 1
  let gen = 0
  let seq = 0
  // the backend's work: the current folder (visible first) and other folders on screen
  let session = null // { gen, dir, vis: [first, last] }
  let extra = []
  const made = [] // [path, gen] in the order made
  const emit = (event, payload) => (handlers[event] || []).forEach((h) => cbs[h]({ event, payload, id: 0 }))
  setInterval(() => {
    if (!session) return
    const out = []
    // (slow thumbnails: one at a time, every thumbMs)
    if (c.thumbMs && performance.now() - (window.__lastMade || 0) < c.thumbMs) return
    window.__lastMade = performance.now()
    for (let k = 0; k < (c.thumbMs ? 1 : 3); k++) {
      let p = extra.find((x) => !madeSet.has(x))
      if (!p) {
        const fs = listings[session.dir]?.files || []
        const order = [...fs.slice(session.vis[0]), ...fs.slice(0, session.vis[0])]
        p = order.find((f) => !madeSet.has(f.path))?.path
      }
      if (!p) break
      madeSet.add(p)
      made.push([p, session.gen])
      out.push([p, 1, ++seq, 1000, Date.UTC(2025, 0, 15), null, taken])
    }
    if (out.length) emit('thumbs', { gen: session.gen, items: out, done: 0, total: 1, elapsed_ms: 1 })
  }, 40)

  localStorage.clear()
  localStorage.setItem('root', LIB)
  localStorage.setItem('last', `${LIB}/${c.start}`)
  localStorage.setItem('label', 'name')
  const wait = (ms) => new Promise((r) => setTimeout(r, ms))
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main', windowLabel: 'main' } },
    transformCallback(cb) {
      const id = nextId++
      cbs[id] = cb
      return id
    },
    convertFileSrc(path, proto) {
      return `/img/${proto}/${encodeURIComponent(path)}`
    },
    async invoke(cmd, args) {
      calls.push([cmd, args, performance.now()])
      switch (cmd) {
        case 'selftest_enabled':
          return false
        case 'initial_folder':
          return null
        case 'open_folder': {
          gen++
          session = { gen, dir: args.path, vis: [0, 40] }
          extra = []
          const known = !uncached.has(args.path)
          const g = gen
          if (!known && isOff(args.path)) {
            setTimeout(() => emit('listing-error', { gen: g, path: args.path, message: 'disconnected' }), 10)
            return { gen, cached: null }
          }
          if (!known) {
            setTimeout(() => {
              uncached.delete(args.path)
              emit('listing', { gen: g, path: args.path, ...copy(args.path), cached: false, list_ms: 1, seq })
            }, c.readMs || 50)
            return { gen, cached: null }
          }
          return { gen, cached: { gen, path: args.path, ...copy(args.path), cached: true, list_ms: 0, seq } }
        }
        case 'set_visible':
          if (session && args.gen === session.gen) session.vis = [args.first, args.last]
          return null
        case 'set_shown': {
          if (!session || args.gen !== session.gen) return []
          const asked = args.parts.flatMap((p) => p.names.map((n) => `${p.dir}/${n}`))
          extra = asked.filter((x) => !madeSet.has(x))
          return asked.filter((x) => madeSet.has(x)).map((x) => [x, 1])
        }
        case 'list_subdirs':
          if (isOff(args.path)) throw 'disconnected'
          return (listings[args.path] || { dirs: [] }).dirs
        case 'peek_folder': {
          if (!listings[args.path] || (uncached.has(args.path) && !args.read)) return null
          const read = uncached.has(args.path)
          if ((c.hang || []).some((r) => args.path === `${LIB}/${r}`)) return new Promise(() => {})
          if (read && isOff(args.path)) {
            failedReads.push(args.path.slice(LIB.length + 1))
            await wait(c.readMs || 50)
            throw 'disconnected'
          }
          if (read) {
            diskReads.push(args.path.slice(LIB.length + 1))
            await wait(c.readMs || 50)
          }
          return { path: args.path, ...copy(args.path), read }
        }
        case 'folder_status':
          return args.paths.map(() => 'full')
        case 'cache_info':
          return { bytes: 0, limit: 1, location: '' }
        case 'heic_support':
          return { status: 'ok', detail: '', code: '' }
        case 'read_taken':
          return taken
        case 'plugin:event|listen':
          ;(handlers[args.event] ||= []).push(args.handler)
          return nextId++
        default:
          return null
      }
    },
  }

  // For the driver (mouse.mjs): what is where on screen.
  const sc = () => document.getElementById('scroller')
  window.__rv = {
    calls,
    made,
    diskReads,
    failedReads,
    extra: () => extra,
    /** the drive back (null) or gone */
    setOffline(v) {
      offline = v === 'all' ? 'all' : (v || []).map((r) => `${LIB}/${r}`)
    },
    btnAt(id) {
      const r = document.getElementById(id).getBoundingClientRect()
      return { x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2) }
    },
    /** folders shown as "could not be read" */
    unreadable: () => [...document.querySelectorAll('.sec-note')].filter((e) => e.textContent.includes('読めませんでした')).map((e) => e.dataset.folder.slice(LIB.length + 1)),
    ready: () => !!document.querySelector('.tile'),
    /** a tile's centre in the window, by file name */
    at(name) {
      const t = [...document.querySelectorAll('.tile')].find((e) => e.dataset.path?.endsWith('/' + name))
      if (!t) return null
      const r = t.getBoundingClientRect()
      return { x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2 - 10) }
    },
    scrollerAt() {
      const r = sc().getBoundingClientRect()
      return { x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2) }
    },
    treeAt(rel) {
      const n = [...document.querySelectorAll('#tree .node')].find((e) => e.title === `${LIB}/${rel}`)
      if (!n) return null
      n.scrollIntoView({ block: 'nearest' })
      const r = n.querySelector('.nm').getBoundingClientRect()
      return { x: Math.round(r.left + 10), y: Math.round(r.top + r.height / 2) }
    },
    state() {
      const r = sc().getBoundingClientRect()
      const vis = [...document.querySelectorAll('.tile:not(.dir)')].filter((e) => {
        const b = e.getBoundingClientRect()
        return b.bottom > r.top + 31 && b.top < r.bottom
      })
      vis.sort((a, b) => a.getBoundingClientRect().top - b.getBoundingClientRect().top || a.getBoundingClientRect().left - b.getBoundingClientRect().left)
      const spinning = {}
      for (const e of vis) {
        const d = e.dataset.path.split('/').slice(-2, -1)[0]
        spinning[d] ||= [0, 0]
        spinning[d][1]++
        if (e.querySelector('.spin')) spinning[d][0]++
      }
      return {
        top: vis[0]?.dataset.path.slice(LIB.length + 1) ?? null,
        scrollTop: sc().scrollTop,
        sticky: document.querySelector('#sticky .nm')?.textContent ?? null,
        tree: document.querySelector('#tree .node.sel')?.title.slice(LIB.length + 1) ?? null,
        path: document.getElementById('path').textContent.slice(LIB.length + 1),
        heads: [...document.querySelectorAll('.sec-head')].sort((a, b) => a.getBoundingClientRect().top - b.getBoundingClientRect().top).map((e) => e.dataset.folder.slice(LIB.length + 1)),
        seekMark: [...document.querySelectorAll('.seek')].some((e) => !e.hidden && e.getBoundingClientRect().bottom > r.top && e.getBoundingClientRect().top < r.bottom),
        scrollHeight: sc().scrollHeight,
        clientHeight: sc().clientHeight,
        lastBottom: Math.max(0, ...[...document.querySelectorAll('.tile, .sec-head')].map((e) => e.getBoundingClientRect().bottom - r.top + sc().scrollTop)),
        visibleNames: vis.map((e) => e.dataset.path.slice(LIB.length + 1)),
        spinningNames: vis.filter((e) => e.querySelector('.spin')).map((e) => e.dataset.path),
        disk: diskReads.length,
        headTop: Object.fromEntries([...document.querySelectorAll('.sec-head')].map((e) => [e.dataset.folder.slice(LIB.length + 1), Math.round(e.getBoundingClientRect().top - r.top)])),
        spinning,
        sel: document.querySelector('.tile.sel')?.dataset.path.slice(LIB.length + 1) ?? null,
        viewer: !document.getElementById('viewer').hidden,
        vwName: document.getElementById('vw-name').textContent,
        opens: calls.filter((x) => x[0] === 'open_folder').map((x) => x[1].path.slice(LIB.length + 1)),
        listed: calls.filter((x) => x[0] === 'list_subdirs').map((x) => x[1].path.slice(LIB.length + 1)),
        peeks: calls.filter((x) => x[0] === 'peek_folder').map((x) => x[1].path.slice(LIB.length + 1) + (x[1].read ? '(read)' : '')),
      }
    },
  }
})()
