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
    // on into the next folder quickly: pictures only with the new folder's session
    quick: { folders: { a: 12, b: 12, c: 12 }, start: 'a', made: 'all', openMs: 400 },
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
  // Headings by month / day (dates.mjs). dates: (folder, i) -> capture time of its i-th photo.
  const day = (mo, d) => `2024-${String(mo).padStart(2, '0')}-${String(d).padStart(2, '0')} 10:00:00`
  Object.assign(cases, {
    // photos of four days (two months) mixed in the order of names; the next folder starts with the last of those days
    daymix: { folders: { trip: 60, 'trip-2': 30, 'trip-3': 40 }, start: 'trip', made: 'all', dates: (f, i) => (f === 'trip' ? [day(7, 30), day(8, 1), day(7, 31), day(8, 2)][(i * 7) % 4] : f === 'trip-2' ? day(8, 2) : day(8, 3 + (i % 5))) },
    // nothing made yet: dates come with the thumbnails, a few at a time
    daylate: { hold: true, folders: { a: 40, big: 240, c: 30 }, start: 'big', made: ['a', 'c'], group: 'day', dates: (f, i) => day(8, 1 + ((i * 5) % 9)) },
    // thumbnails from before capture times were kept: looked up when needed
    dayold: { folders: { old: 50 }, start: 'old', made: 'all', group: 'month', noTaken: true, dates: (f, i) => day(1 + (i % 3), 5) },
    // scrolling through many folders, each of several days
    daychain: { folders: Object.fromEntries(Array.from({ length: 8 }, (_, k) => [`f${k}`, 70])), start: 'f0', made: 'all', group: 'day', dates: (f, i) => day(1 + Number(f[1]), 1 + ((i * 3) % 6)) },
    // (its photos under one or two headings: under three it would be tall enough to become the current one)
    // a short last folder (never the current one), its dates not in the cache; or one photo that cannot be read
    dayshort: { folders: { a: 40, b: 4 }, start: 'a', made: 'all', group: 'day', oldIn: 'b', dates: (f, i) => day(1, f === 'b' ? 3 : 1 + (i % 3)) },
    daybroken: { folders: { a: 40, b: 4 }, start: 'a', made: 'all', group: 'day', broken: 'b/b-p001.jpg', dates: (f, i) => day(1, f === 'b' ? 3 : 1 + (i % 3)) },
    // a long folder, nothing selected: headings to and fro
    dayback: { folders: { a: 60, b: 400 }, start: 'b', made: 'all', dates: (f, i) => (f === 'a' ? day(1, 1) : day(2 + Math.floor(i / 23 / 28), 1 + (Math.floor(i / 23) % 28))) },
    // opened by day, dates still to come, the first photos by name are not of the first day; and the same with all known
    dayopen: { hold: true, folders: { a: 30, big: 200, c: 10 }, start: 'big', made: ['a', 'c'], group: 'day', dates: (f, i) => day(8, i < 100 ? 5 + (i % 3) : 1 + (i % 3)) },
    daypress: { folders: { a: 30, big: 200, c: 10 }, start: 'big', made: 'all', dates: (f, i) => day(8, i < 100 ? 5 + (i % 3) : 1 + (i % 3)) },
    // the photos of each day far apart in the order of names
    dayvis: { folders: { big: 300 }, start: 'big', made: 'all', dates: (f, i) => day(8, 1 + ((i * 7) % 10)) },
    // videos: waiting, without a picture, empty
    vids: { folders: { v: 4 }, start: 'v', made: 'all', videos: ['v'], states: [0, 2, 2, 1], sizes: [1000, 1000, 0, 1000] },
  })
  // Moving and deleting (files.mjs). pairs: every 5th photo of the folder is a Live
  // Photo (p000.jpg and p000.mov). bin: is there a trash: 'yes', 'no', or 'refuses' (known only by trying).
  Object.assign(cases, {
    files: { folders: { a: 12, 'b-empty': 0, c: 60, d: 30, e: 30 }, start: 'c', made: 'all', pairs: ['c'], bin: 'yes' },
    filesday: { folders: { a: 40, c: 60, d: 30 }, start: 'c', made: 'all', bin: 'yes', group: 'day', dates: (f, i) => day(8, 1 + ((i * 5) % 6)) },
    filesbin: { folders: { c: 40, d: 30 }, start: 'c', made: 'all', pairs: ['c'], bin: 'refuses' },
    filesnobin: { folders: { c: 40, d: 30 }, start: 'c', made: 'all', bin: 'no' },
    // the video goes to the trash, the photo is refused
    fileshalf: { folders: { c: 40, d: 30 }, start: 'c', made: 'all', pairs: ['c'], bin: 'half' },
    filesmenu: { folders: { c: 40, d: 30 }, start: 'c', made: 'all', bin: 'no' },
    filestwice: { folders: { c: 40, d: 30 }, start: 'c', made: 'all', bin: 'refuses' },
    fileskeys: { folders: { c: 40, d: 30 }, start: 'c', made: 'all', bin: 'no' },
    fileswheel: { folders: Object.fromEntries(Array.from({ length: 70 }, (_, i) => [`f${String(i).padStart(2, '0')}`, 12])), start: 'f00', made: 'all', bin: 'yes' },
    filesnames: { folders: { '2023/trip': 12, '2024/trip': 1 }, start: '2023/trip', made: 'all', bin: 'yes' },
    filesslow: { folders: { c: 40, d: 30 }, start: 'c', made: 'all', bin: 'yes', copyMs: 1500 },
  })
  // The preview and the large view (pictures.mjs). pic<ms>: how long a picture takes to be read.
  Object.assign(cases, {
    pics: { folders: { pic120: 40 }, start: 'pic120', made: 'all' },
    picslow: { folders: { pic1200: 40 }, start: 'pic1200', made: 'all' },
    // one after the good ones that was never opened (no size known, and none will come)
    picunread: { folders: { pic50: 3 }, start: 'pic50', made: 'all', states: [1, 2, 1], sizes: [1000, null, 1000], bin: 'yes' },
    picwho: { folders: { pic1500: 20 }, start: 'pic1500', made: 'all', bin: 'yes' },
    picopen: { folders: { pic700: 20 }, start: 'pic700', made: 'all' },
    piccross: { folders: { pic300: 6, pic301: 30 }, start: 'pic300', made: 'all', openMs: 200 },
    piclocked: { folders: { pic50: 3, pic51: 3 }, start: 'pic50', made: 'all', openMs: 50, broken: 'pic51/pic51-p000.jpg' },
    picdel: { folders: { pic400: 30 }, start: 'pic400', made: 'all', pairs: ['pic400'], bin: 'yes' },
    picsize: { folders: { pic400: 20 }, start: 'pic400', made: 'all' },
    picbad: { folders: { picbad: 2 }, start: 'picbad', made: 'all', states: [2, 1] },
  })
  // Camera RAW files (raw.mjs). raws: every 3rd photo of the folder has a RAW file of the
  // same name beside it; onlyRaw: folders with nothing else.
  Object.assign(cases, {
    raw: { folders: { a: 30, 'b-raw': 6, c: 60, d: 12, 'z-raw': 4 }, start: 'c', made: 'all', raws: ['a', 'c'], onlyRaw: ['b-raw', 'z-raw'], unusable: 'c/c-p006.CR3', bin: 'yes' },
    rawday: { folders: { c: 60, d: 12 }, start: 'c', made: 'all', raws: ['c'], group: 'day', dates: (f, i) => day(8, 1 + (Math.floor(i / 7) % 5)) },
    rawoff: { folders: { a: 30, 'b-raw': 6, c: 60 }, start: 'c', made: ['a'], raws: ['a', 'c'], onlyRaw: ['b-raw'], hideRaw: true },
    rawbin: { folders: { c: 40, d: 30 }, start: 'c', made: 'all', raws: ['c'], bin: 'refuses' },
    rawbinraw: { folders: { c: 40, d: 30 }, start: 'c', made: 'all', raws: ['c'], bin: 'notraw' },
  })
  // The album at the bottom (album.mjs): photos ticked, copied together.
  Object.assign(cases, {
    album: { folders: { a: 12, c: 60, d: 30 }, start: 'c', made: 'all', pairs: ['c'], bin: 'yes' },
    albumcopy: { folders: { a: 12, c: 60, d: 30 }, start: 'c', made: 'all', raws: ['c'], bin: 'yes', copyMs: 1500 },
    albumview: { folders: { pic20: 30 }, start: 'pic20', made: 'all' },
  })
  const c = cases[which]
  const file = (dir, name, made) => ({ path: `${dir}/${name}`, name, size: 1000, mtime: Date.UTC(2025, 0, 15), state: made ? 1 : 0, video: name.endsWith('.mov'), raw: name.endsWith('.CR3'), dur: null, taken: made ? taken : null })
  /** capture time of a photo by its path */
  const takenBy = new Map()
  const takenOf = (p) => takenBy.get(p) ?? taken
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
    if ((c.pairs || []).includes(rel)) listings[dir].files = listings[dir].files.flatMap((f, i) => (i % 5 ? [f] : [f, file(dir, f.name.replace('.jpg', '.mov'), made)]))
    if ((c.raws || []).includes(rel)) listings[dir].files = listings[dir].files.flatMap((f, i) => (i % 3 ? [f] : [file(dir, f.name.replace('.jpg', '.CR3'), made), f]))
    if ((c.onlyRaw || []).includes(rel)) listings[dir].files = listings[dir].files.map((f) => file(dir, f.name.replace('.jpg', '.CR3'), made))
    if (made) for (const f of listings[dir].files) madeSet.add(f.path)
    if (c.dates) listings[dir].files.forEach((f, i) => takenBy.set(f.path, c.dates(rel, i)))
  }
  for (const l of Object.values(listings)) l.dirs.sort()
  const uncached = new Set(c.uncached === 'all' ? Object.keys(listings).filter((p) => p !== LIB) : (c.uncached || []).map((r) => `${LIB}/${r}`))
  /** folders listed from the drive (not in the cache) */
  const diskReads = []
  /** the drive gone: 'all' or folders (with what is inside them); reads of them fail */
  let offline = c.offline === 'all' ? 'all' : (c.offline || []).map((r) => `${LIB}/${r}`)
  const isOff = (path) => offline === 'all' || offline.some((o) => path === o || path.startsWith(o + '/'))
  const failedReads = []
  /** old photos whose dates were looked up since (the cache keeps them) */
  const filled = new Set()
  const isBroken = (path) => !!c.broken && path === `${LIB}/${c.broken}`
  const copy = (dir) => {
    const l = listings[dir] || { dirs: [], files: [] }
    return { dirs: [...l.dirs], files: l.files.map((f, i) => ({ ...f, state: isBroken(f.path) || f.path === `${LIB}/${c.unusable}` ? 2 : c.states ? c.states[i] : madeSet.has(f.path) ? 1 : 0, size: c.sizes ? c.sizes[i] : f.size, taken: madeSet.has(f.path) && !c.noTaken && !(c.oldIn && !filled.has(f.path) && f.path.startsWith(`${LIB}/${c.oldIn}/`)) && !isBroken(f.path) ? takenOf(f.path) : null })) }
  }

  // The drive as the backend sees it when files are moved or deleted (ops.rs): it
  // plans, then does what was planned if that is still so.
  const parent = (p) => p.slice(0, p.lastIndexOf('/'))
  const name = (p) => p.slice(p.lastIndexOf('/') + 1)
  const fail = (code, ...names) => ({ code, names, detail: '' })
  const has = (p) => !!listings[parent(p)]?.files.some((f) => f.path === p)
  /** files gone from the drive that the lists still show */
  const lost = new Set()
  /** names taken on the drive that the lists do not show */
  const taken2 = new Set()
  let plan = null
  let last = null
  let planId = 0
  let refusedOnce = false
  let cancelled = false
  const ran = []
  const unitOf = (p) => {
    if (p.endsWith('.CR3')) return [p]
    const stem = p.replace(/\.\w+$/, '')
    return [`${stem}.jpg`, `${stem}.mov`].filter(has)
  }
  const makePlan = (path, what, dest) => {
    if (lost.has(path) || !has(path)) throw fail('gone', name(path))
    const files = unitOf(path)
    const hit = dest ? files.map((p) => `${dest}/${name(p)}`).filter((p) => has(p) || taken2.has(p)) : []
    if (hit.length) throw fail('exists', ...hit.map(name))
    const raws = path.endsWith('.CR3') ? [] : [path.replace(/\.\w+$/, '.CR3')].filter(has)
    const rawsTaken = dest ? raws.filter((p) => has(`${dest}/${name(p)}`) || taken2.has(`${dest}/${name(p)}`)).map(name) : []
    plan = { id: ++planId, files, raws, what, dest }
    return { id: planId, files: files.map((p) => ({ name: name(p), role: p.endsWith('.mov') ? 'video' : p.endsWith('.CR3') ? 'raw' : 'photo' })), left: [], raws: raws.map(name), raws_taken: rawsTaken, forever: what === 'forever', refused: what === 'forever' && c.bin !== 'no' ? [name(files[0])] : [] }
  }
  const shift = (pairs) => {
    for (const [from, to] of pairs) {
      const l = listings[parent(from)].files
      const f = l.splice(l.findIndex((x) => x.path === from), 1)[0]
      listings[parent(to)].files.push({ ...f, path: to, name: name(to) })
      listings[parent(to)].files.sort((x, y) => (x.name < y.name ? -1 : 1))
      takenBy.set(to, takenOf(from))
      if (madeSet.has(from)) madeSet.add(to)
    }
  }
  const folderOut = (dir) => ({ gen: session?.dir === dir ? session.gen : 0, path: dir, ...copy(dir), cached: false, list_ms: 0, seq: ++seq })
  const outcome = (o) => {
    const touched = [...new Set([...(o.moved || []).flat(), ...(o.removed || [])].map(parent))]
    // (a folder without photos was never stored in the cache)
    const knows = touched.filter((d) => d !== `${LIB}/b-empty`)
    return { trouble: null, moved: [], both: [], removed: [], trashed: [], kept: [], undo: false, ...o, touched, folders: knows.map(folderOut) }
  }

  // The album: what was looked at, and copies made (names, by folder copied to).
  const looked = new Map()
  const copies = {}
  let copyTo = '/copies/trip'
  let free = 1e12
  /** `album_look` waits until it is let go */
  let hold = null
  /** these are at the destination already, by size and date; the number that is not the same */
  let allThere = null
  let copyPlan = null
  const copied = []
  const numbered = (n, k) => (k < 2 ? n : n.replace(/(\.\w+)$/, ` (${k})$1`))

  const pressed = []
  for (const t of ['pointerdown', 'keydown']) addEventListener(t, () => pressed.push(performance.now()), true)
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
  // (hold: nothing is made until the driver says so)
  let held = !!c.hold
  /** RAW files are shown (else nothing is made for them) */
  let rawOn = true
  setInterval(() => {
    if (!session || held) return
    const out = []
    // (slow thumbnails: one at a time, every thumbMs)
    if (c.thumbMs && performance.now() - (window.__lastMade || 0) < c.thumbMs) return
    window.__lastMade = performance.now()
    for (let k = 0; k < (c.thumbMs ? 1 : 3); k++) {
      let p = extra.find((x) => !madeSet.has(x))
      if (!p) {
        const fs = listings[session.dir]?.files || []
        const order = [...fs.slice(session.vis[0]), ...fs.slice(0, session.vis[0])]
        p = order.find((f) => !madeSet.has(f.path) && (rawOn || !f.raw))?.path
      }
      if (!p) break
      madeSet.add(p)
      made.push([p, session.gen])
      out.push([p, 1, ++seq, 1000, Date.UTC(2025, 0, 15), null, takenOf(p)])
    }
    if (out.length) emit('thumbs', { gen: session.gen, items: out, done: 0, total: 1, elapsed_ms: 1 })
  }, 40)

  localStorage.clear()
  localStorage.setItem('root', LIB)
  localStorage.setItem('last', `${LIB}/${c.start}`)
  localStorage.setItem('label', 'name')
  if (c.hideRaw) localStorage.setItem('raw', 'hide')
  if (c.group) localStorage.setItem('group', c.group)
  const wait = (ms) => new Promise((r) => setTimeout(r, ms))
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main', windowLabel: 'main' } },
    transformCallback(cb) {
      const id = nextId++
      cbs[id] = cb
      return id
    },
    convertFileSrc(path, proto) {
      return `/img/${proto}/${proto === 'view' ? `s${gen}/` : ''}${encodeURIComponent(path)}`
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
          const res = { gen, cached: { gen, path: args.path, ...copy(args.path), cached: true, list_ms: 0, seq } }
          if (c.openMs && gen > 1) await wait(c.openMs) // (the answer takes a moment: the page still has the old number)
          return res
        }
        case 'set_raw':
          rawOn = args.show
          return null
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
          // (as the backend: only of the folder it is in by now)
          if (args.path.slice(0, args.path.lastIndexOf('/')) !== session?.dir) throw 'not in the current folder'
          return isBroken(args.path) ? null : takenOf(args.path)
        case 'fill_dates': {
          const g = args.gen
          const items = (listings[args.path]?.files || []).filter((f) => madeSet.has(f.path) && !isBroken(f.path)).map((f) => [f.path, takenOf(f.path)])
          setTimeout(() => items.forEach((x) => filled.add(x[0])), 300)
          setTimeout(() => emit('dates', { gen: g, path: args.path, items: items.slice(0, 20) }), 300)
          setTimeout(() => emit('dates', { gen: g, path: args.path, items: items.slice(20), done: true }), 600)
          return null
        }
        case 'plan_move':
          return makePlan(args.photo.path, 'move', args.dest)
        case 'plan_delete':
          return makePlan(args.photo.path, c.bin === 'no' || (args.again && refusedOnce) ? 'forever' : 'trash')
        case 'run_plan': {
          const pl = plan
          plan = null
          if (!pl || pl.id !== args.id) throw fail('expired')
          if (args.raws) pl.files = [...pl.files, ...pl.raws]
          ran.push(pl)
          if (pl.what === 'move') {
            const pairs = pl.files.map((p) => [p, `${pl.dest}/${name(p)}`])
            if (c.copyMs) {
              cancelled = false
              for (let k = 1; k <= 10; k++) {
                await wait(c.copyMs / 10)
                if (cancelled) return outcome({ trouble: fail('cancelled'), kept: pl.files })
                emit('op-progress', { done: k, total: 10 })
              }
            }
            const hit = pairs.map((x) => x[1]).filter((p) => taken2.has(p))
            if (hit.length) return outcome({ trouble: fail('exists', name(hit[0])), kept: pl.files })
            shift(pairs)
            last = pairs.map(([x, y]) => [y, x])
            return outcome({ moved: pairs, undo: true })
          }
          if (pl.what === 'trash' && c.bin === 'refuses') {
            refusedOnce = true
            return outcome({ trouble: fail('no-bin', name(pl.files[0])), kept: pl.files })
          }
          const drop = (list) => {
            for (const p of list) {
              const l = listings[parent(p)].files
              l.splice(l.findIndex((x) => x.path === p), 1)
            }
          }
          if (pl.what === 'trash' && c.bin === 'half') {
            refusedOnce = true
            const [video, rest] = [pl.files.filter((p) => p.endsWith('.mov')), pl.files.filter((p) => !p.endsWith('.mov'))]
            drop(video)
            return outcome({ trouble: fail('no-bin', name(rest[0])), removed: video, trashed: video, kept: rest })
          }
          // (Only the RAW file is refused.)
          if (pl.what === 'trash' && c.bin === 'notraw') {
            const [raw, rest] = [pl.files.filter((p) => /\.cr3$/i.test(p)), pl.files.filter((p) => !/\.cr3$/i.test(p))]
            if (raw.length) {
              refusedOnce = true
              drop(rest)
              return outcome({ trouble: fail('no-bin', name(raw[0])), removed: rest, trashed: rest, kept: raw })
            }
          }
          drop(pl.files)
          return outcome({ removed: pl.files, trashed: pl.what === 'trash' ? pl.files : [] })
        }
        case 'undo_move': {
          if (!last) throw fail('nothing')
          const pairs = last
          last = null
          shift(pairs)
          return outcome({ moved: pairs })
        }
        case 'plugin:dialog|open':
          return copyTo
        case 'album_look': {
          await wait(5)
          while (hold) await hold.p
          if (lost.has(args.path) || !has(args.path)) throw fail('gone', name(args.path))
          const id = ++planId
          looked.set(id, unitOf(args.path))
          return { id, files: unitOf(args.path).map((p) => ({ path: p, name: name(p), role: 'photo', size: 1024 * 1024 })), left: [] }
        }
        case 'plan_copy': {
          const there = (copies[args.dest] ||= [])
          const items = args.ids.map((id) => ({ id, files: looked.get(id), k: 1 }))
          for (const i of items) while (i.files.some((p) => there.includes(numbered(name(p), i.k)))) i.k++
          const all = items.flatMap((i) => i.files)
          const raws = all.filter((p) => p.endsWith('.jpg')).map((p) => p.replace('.jpg', '.CR3')).filter((p) => has(p) && !all.includes(p))
          copyPlan = { id: ++planId, items, raws, dest: args.dest, allThere }
          if (allThere) return { id: planId, photos: 0, files: 0, bytes: 0, renamed: [], already: items.length, raws: [], raw_bytes: 0, free }
          return { id: planId, photos: items.length, files: all.length, bytes: all.length * 1024 * 1024, renamed: items.flatMap((i) => (i.k > 1 ? i.files.map((p) => [name(p), numbered(name(p), i.k)]) : [])), already: 0, raws: raws.map(name), raw_bytes: raws.length * 1024 * 1024, free }
        }
        case 'run_copy': {
          const pl = copyPlan
          copyPlan = null
          if (!pl || pl.id !== args.id) throw fail('expired')
          cancelled = false
          const items = []
          let files = 0
          for (const [n, i] of pl.items.entries()) {
            for (let k = 0; k < 4 && !cancelled; k++) {
              emit('copy-progress', { done: n * 4 + k, total: pl.items.length * 4, n: n + 1, of: pl.items.length })
              await wait((c.copyMs || 100) / 4 / pl.items.length)
            }
            const list = [...i.files, ...(args.raws ? pl.raws.filter((r) => i.files.some((p) => p.replace('.jpg', '.CR3') === r)) : [])]
            const names = list.map((p) => [name(p), numbered(name(p), i.k)])
            const gone = list.find((p) => lost.has(p))
            const state = cancelled ? 'left' : gone ? 'failed' : pl.allThere && n >= pl.allThere.other ? 'already' : 'copied'
            if (state === 'copied') {
              copies[pl.dest].push(...names.map((x) => x[1]))
              files += list.length
            }
            items.push({ id: i.id, state, names, trouble: gone ? fail('gone', name(gone)) : null, stays: [], notes: [] })
          }
          copied.push([pl.dest, items.filter((i) => i.state === 'copied').flatMap((i) => i.names.map((x) => x[1]))])
          return { trouble: cancelled ? fail('cancelled') : null, items, files }
        }
        case 'cancel_op':
          cancelled = true
          return null
        case 'refresh_folder': {
          const l = listings[args.path]
          l.files = l.files.filter((f) => !lost.has(f.path))
          return folderOut(args.path)
        }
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
    start: () => (held = false),
    /** what was really done: [what, names] */
    ran: () => ran.map((x) => [x.what, x.files.map(name), x.dest ? name(x.dest) : null]),
    /** the longest pause between the presses since the last call (ms) */
    pause: () => {
      const t = pressed.splice(0)
      return Math.max(0, ...t.slice(1).map((x, k) => x - t[k]))
    },
    /** the album: [name shown, mark] of each, the count, what was copied */
    album: () => ({
      items: [...document.querySelectorAll('.al-item')].map((e) => name(e.dataset.path)),
      marks: [...document.querySelectorAll('.al-item')].map((e) => e.querySelector('.vbadge, .rawbadge')?.textContent ?? ''),
      bad: [...document.querySelectorAll('.al-item.bad')].map((e) => name(e.dataset.path)),
      count: document.getElementById('al-count').textContent,
      empty: document.getElementById('album').classList.contains('none'),
      busy: document.getElementById('al-run').hidden ? null : document.getElementById('al-text').textContent,
      picked: [...document.querySelectorAll('.tile.picked')].map((e) => e.dataset.path.slice(LIB.length + 1)).sort(),
      height: document.getElementById('album').offsetHeight,
    }),
    copied: () => copied,
    holdLooks(on) {
      if (on) {
        hold = {}
        hold.p = new Promise((r) => (hold.go = r))
      } else {
        const h = hold
        hold = null
        h?.go()
      }
    },
    /** all there already, but the first `other` differ when they are compared */
    setThere: (other) => (allThere = other === null ? null : { other }),
    setCopy: (to, room = 1e12) => ([copyTo, free] = [to, room]),
    /** the tick of a tile, by file name; the × of a photo in the album */
    tickAt(n) {
      const r = [...document.querySelectorAll('.tile')].find((e) => e.dataset.path?.endsWith('/' + n))?.querySelector('.chk').getBoundingClientRect()
      return r ? { x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2) } : null
    },
    itemAt(n, part = '') {
      const e = [...document.querySelectorAll('.al-item')].find((e) => e.dataset.path.endsWith('/' + n))
      const r = (part ? e?.querySelector(part) : e)?.getBoundingClientRect()
      return r ? { x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height * (part ? 0.5 : 0.75)) } : null
    },
    again: () => (refusedOnce = false),
    lose: (rel) => lost.add(`${LIB}/${rel}`),
    back: (rel) => lost.delete(`${LIB}/${rel}`),
    take: (rel) => taken2.add(`${LIB}/${rel}`),
    has: (rel) => has(`${LIB}/${rel}`),
    inFolder: (rel) => listings[`${LIB}/${rel}`].files.length,
    ask() {
      const el = document.getElementById('ask')
      if (el.hidden) return null
      const t = (id) => document.getElementById(id).textContent
      return { title: t('ask-title'), lines: t('ask-lines'), files: [...document.querySelectorAll('#ask-files li')].map((e) => e.textContent), ok: t('ask-ok'), focus: document.activeElement?.id, forever: el.classList.contains('forever'), choice: document.getElementById('ask-choice').hidden ? null : { text: t('ask-tick-text'), note: t('ask-note'), on: document.getElementById('ask-tick').checked, off: document.getElementById('ask-tick').disabled } }
    },
    rectOf(id) {
      const r = document.getElementById(id).getBoundingClientRect()
      return { left: Math.round(r.left), top: Math.round(r.top), right: Math.round(r.right), bottom: Math.round(r.bottom) }
    },
    toast: () => (document.getElementById('toast').hidden ? null : document.getElementById('toast-text').textContent),
    lit: () => [...document.querySelectorAll('.node.drop')].map((e) => e.title.slice(LIB.length + 1)),
    ghost: () => document.querySelector('#ghost span')?.textContent ?? null,
    /** The large view is there (it takes the place of the list once its picture has come). */
    async viewerUp() {
      const v = document.getElementById('viewer')
      for (let k = 0; k < 500 && (v.hidden || v.classList.contains('opening')); k++) await new Promise((f) => setTimeout(f, 20))
      return !v.hidden && !v.classList.contains('opening')
    },
    /** (The menu comes once the photo it is about is on screen, see `withFace`.) */
    async menuAt(text) {
      for (let k = 0; k < 100; k++) {
        const b = [...document.querySelectorAll('#menu:not([hidden]) button')].find((e) => e.textContent.includes(text))
        const r = b?.getBoundingClientRect()
        if (r) return { x: Math.round(r.left + 20), y: Math.round(r.top + r.height / 2) }
        await new Promise((f) => setTimeout(f, 20))
      }
      return null
    },
    count: (rel) => [...document.querySelectorAll('.sec-head')].find((e) => e.dataset.folder === `${LIB}/${rel}`)?.querySelector('.n')?.textContent ?? null,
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
    takenOf: (rel) => takenOf(`${LIB}/${rel}`),
    madeAll: () => Object.values(listings).every((l) => l.files.every((f) => madeSet.has(f.path))),
    /** what is on the page, top first: headings [title, folder] and rows of photos [names] */
    rows() {
      const r = sc().getBoundingClientRect()
      const out = []
      for (const e of document.querySelectorAll('.sec-head')) out.push({ y: Math.round(e.getBoundingClientRect().top - r.top), head: e.querySelector('.nm').textContent, folder: e.dataset.folder.slice(LIB.length + 1) })
      const rows = new Map()
      for (const e of document.querySelectorAll('.tile')) {
        const b = e.getBoundingClientRect()
        const y = Math.round(b.top - r.top)
        if (!rows.has(y)) rows.set(y, [])
        rows.get(y).push([b.left, e.dataset.path.slice(LIB.length + 1)])
      }
      for (const [y, l] of rows) out.push({ y, photos: l.sort((a, b) => a[0] - b[0]).map((x) => x[1]) })
      return out.sort((a, b) => a.y - b.y)
    },
    yOf(rel) {
      const t = [...document.querySelectorAll('.tile')].find((e) => e.dataset.path === `${LIB}/${rel}`)
      return t ? Math.round(t.getBoundingClientRect().top - sc().getBoundingClientRect().top) : null
    },
    groupAt(g) {
      const b = document.querySelector(`#group [data-g="${g}"]`).getBoundingClientRect()
      return { x: Math.round(b.left + b.width / 2), y: Math.round(b.top + b.height / 2) }
    },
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
        return b.bottom > r.top + 47 && b.top < r.bottom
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
