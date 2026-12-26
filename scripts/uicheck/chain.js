// UI check, folders one after another in the photo list (run.mjs opens /?chain=1
// with this instead of mock.js). Stands in for the backend: a photo library with
// one folder per month. Results go to <body data-result>.
;(function () {
  const LIB = '/lib'
  const months = ['2024-01', '2024-02', '2024-03', '2024-04', '2024-05', '2024-06', '2024-07', '2024-08', '2024-09', '2024-10', '2024-11', '2024-12']
  const counts = { '2024-01': 12, '2024-02': 30, '2024-03': 5, '2024-04': 0, '2024-05': 40, '2024-06': 60, '2024-07': 25, '2024-08': 20, '2024-09': 30, '2024-10': 10, '2024-11': 10, '2024-12': 10 }
  const file = (dir, name) => ({ path: `${dir}/${name}`, name, size: 1000, mtime: Date.UTC(2025, 0, 15), state: 1, video: false, dur: null, taken: '2024-06-01 10:00:00' })
  const listings = { [LIB]: { dirs: months, files: [] } }
  for (const m of months) {
    const dir = `${LIB}/${m}`
    const short = m.slice(5)
    listings[dir] = { dirs: m === '2024-07' ? ['extra'] : [], files: Array.from({ length: counts[m] }, (_, i) => file(dir, `${short}-p${String(i).padStart(3, '0')}.jpg`)) }
  }
  listings[`${LIB}/2024-07/extra`] = { dirs: [], files: [file(`${LIB}/2024-07/extra`, 'x.jpg')] }
  // Not in the cache: shown only once listed (when it comes on screen).
  const uncached = new Set([`${LIB}/2024-08`])
  // The cache answers slowly for this one (to see the screen stay put when it fills in above).
  const slow = new Set([`${LIB}/2024-05`])

  const calls = []
  /** folders listed from the drive (not in the cache) */
  const diskReads = []
  const cbs = {}
  const handlers = {}
  let nextId = 1
  let gen = 0
  const emit = (event, payload) => (handlers[event] || []).forEach((h) => cbs[h]({ event, payload, id: 0 }))
  localStorage.clear()
  localStorage.setItem('root', LIB)
  localStorage.setItem('last', `${LIB}/2024-06`)
  localStorage.setItem('label', 'name')
  // This browser draws no animation frames in headless mode: timers stand in.
  window.requestAnimationFrame = (cb) => setTimeout(() => cb(performance.now()), 16)
  window.cancelAnimationFrame = (id) => clearTimeout(id)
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
          uncached.delete(args.path)
          const l = listings[args.path] || { dirs: [], files: [] }
          return { gen, cached: { gen, path: args.path, dirs: l.dirs, files: l.files.map((f) => ({ ...f })), cached: false, list_ms: 1, seq: 0 } }
        }
        case 'list_subdirs':
          return (listings[args.path] || { dirs: [] }).dirs
        case 'peek_folder': {
          const l = listings[args.path]
          if (!l || (uncached.has(args.path) && !args.read)) return null
          if (uncached.has(args.path)) diskReads.push(args.path.split('/').pop())
          uncached.delete(args.path)
          if (slow.has(args.path)) await new Promise((r) => setTimeout(r, 600))
          return { path: args.path, dirs: l.dirs, files: l.files.map((f) => ({ ...f })) }
        }
        case 'folder_status':
          return args.paths.map(() => 'full')
        case 'cache_info':
          return { bytes: 0, limit: 1, location: '' }
        case 'heic_support':
          return { status: 'ok', detail: '', code: '' }
        case 'plugin:event|listen':
          ;(handlers[args.event] ||= []).push(args.handler)
          return nextId++
        default:
          return null
      }
    },
  }

  const wait = (ms) => new Promise((r) => setTimeout(r, ms))
  const $ = (id) => document.getElementById(id)
  const sc = () => $('scroller')
  // (Nor does it send scroll events by itself: sent here after each scroll.)
  const scrollTo = (y) => {
    sc().scrollTop = y
    sc().dispatchEvent(new Event('scroll'))
  }
  const tile = (name) => [...document.querySelectorAll('.tile')].find((t) => t.dataset.path?.endsWith('/' + name))
  const heading = (m) => document.querySelector(`.sec-head[data-folder="${LIB}/${m}"]`)
  const click = (el) => el && el.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }))
  const dbl = (el) => el && el.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2 }))
  const key = (k) => document.dispatchEvent(new KeyboardEvent('keydown', { key: k, bubbles: true }))
  const since = (t, cmd) => calls.filter((c) => c[0] === cmd && c[2] >= t)
  const opens = (t) => since(t, 'open_folder').map((c) => c[1].path.split('/').pop())
  const stickyText = () => $('sticky').querySelector('.nm')?.textContent
  const treeSel = () => document.querySelector('#tree .node.sel')?.title
  const relTop = (el) => Math.round(el.getBoundingClientRect().top - sc().getBoundingClientRect().top)
  const results = []
  const check = (name, ok, detail = '') => results.push({ name, ok: !!ok, detail })
  /** scroll so that a folder's heading is at the top, and let the app settle */
  const toHeading = async (m, settle = 500) => {
    for (let k = 0; k < 80 && !(heading(m) && Math.abs(relTop(heading(m))) < sc().clientHeight); k++) {
      scrollTo(sc().scrollTop + (m > (stickyText() || '') ? 300 : -300))
      await wait(40)
    }
    const h = heading(m)
    if (h) scrollTo(sc().scrollTop + (relTop(h)))
    await wait(settle)
  }

  async function run() {
    for (let t = 0; t < 100 && !tile('06-p000.jpg'); t++) await wait(50)
    const t0 = 0
    await wait(1200) // (the folder before is read slowly from the cache)

    // Start: the folder opened is at the top, under its heading; the one before is
    // above it (scroll up to see it), the one after below.
    const h6 = heading('2024-06')
    check('start: opened folder at the top, its heading stuck on top', h6 && Math.abs(relTop(h6)) <= 1 && stickyText() === '2024-06' && sc().scrollTop > 0, `top=${h6 && relTop(h6)} sticky=${stickyText()} scrollTop=${sc().scrollTop}`)
    // Only the folders right before and after were looked at; the backend works on one.
    const peeks = since(t0, 'peek_folder').map((c) => c[1].path.split('/').pop())
    check('start: only the folders next to it looked at', peeks.every((p) => ['2024-05', '2024-07', '2024-04'].includes(p)) && opens(t0).join() === '2024-06' && !diskReads.length, `peek=${peeks} open=${opens(t0)} disk=${diskReads}`)
    // The folder before was filled in above while the screen stayed on 2024-06.
    check('folder above filled in: screen did not move', h6 && Math.abs(relTop(h6)) <= 1 && !!heading('2024-05') && !!tile('05-p039.jpg') === tile('05-p039.jpg')?.isConnected, `2024-06 heading at ${h6 && relTop(h6)}`)

    // Scroll on into 2024-07: the backend, the folder list and the bar follow.
    let t = performance.now()
    await toHeading('2024-07')
    check('scrolled into the next folder: it becomes the current one', opens(t).join() === '2024-07' && stickyText() === '2024-07' && treeSel() === `${LIB}/2024-07` && $('path').textContent === `${LIB}/2024-07`, `open=${opens(t)} sticky=${stickyText()} tree=${treeSel()} st=${sc().scrollTop} sh=${sc().scrollHeight} heads=${[...document.querySelectorAll('.sec-head')].map((e) => e.dataset.folder.slice(-2))}`)
    // Its subfolder follows it, under a heading of its own (as in the folder list opened).
    check('subfolder follows its folder in the list', !!document.querySelector(`.sec-head[data-folder="${LIB}/2024-07/extra"]`) && !document.querySelector(`.tile.dir[data-path="${LIB}/2024-07/extra"]`), [...document.querySelectorAll('.sec-head')].map((e) => e.dataset.folder.slice(5)).join())

    // Scrolling on steadily (never stopping): the folder it stays in for a moment
    // becomes the current one while still scrolling.
    t = performance.now()
    const tSteady = t
    let during = ''
    for (let k = 0; k < 60; k++) {
      scrollTo(sc().scrollTop + 40)
      await wait(50)
      if (!during && opens(t).length) during = `${opens(t)} after ${k + 1} steps`
    }
    check('scrolling steadily: the folder scrolled into follows without stopping', /^(extra|2024-08) /.test(during), during || `none (sticky ${stickyText()})`)
    await toHeading('2024-07')

    // Passing folders quickly starts nothing for them; 2024-08 (not in the cache)
    // is listed once it is on screen.
    t = performance.now()
    for (let k = 0; k < 12; k++) {
      scrollTo(sc().scrollTop + (180))
      await wait(40)
    }
    await wait(600)
    const passed = opens(t)
    const listed = diskReads
    check('passing quickly: no work started for folders passed', passed.length <= 1, `open=${passed}`)
    check('folder not in the cache: listed when it came on screen', listed.join() === '2024-08' && !!heading('2024-08'), `listed=${listed}`)

    // Many folders on: only the tiles near the screen exist.
    for (let k = 0; k < 30; k++) {
      scrollTo(sc().scrollTop + (400))
      await wait(30)
    }
    await wait(500)
    const n = document.querySelectorAll('.tile').length
    check('far down: only tiles near the screen exist', n < 120 && !!heading('2024-12'), `tiles=${n} sticky=${stickyText()}`)

    // Folder list: a folder already in the photo list is scrolled to.
    t = performance.now()
    click([...document.querySelectorAll('#tree .node')].find((e) => e.title === `${LIB}/2024-09`))
    await wait(500)
    const h9 = heading('2024-09')
    check('folder list click: its heading moves to the top', h9 && Math.abs(relTop(h9)) <= 1 && stickyText() === '2024-09' && opens(t).join() === '2024-09', `top=${h9 && relTop(h9)} open=${opens(t)}`)

    // Selection and arrow keys across the boundary 2024-09 / 2024-10 (30 photos).
    click(tile('09-p029.jpg'))
    await wait(300)
    key('ArrowRight')
    await wait(400)
    check('→ on the last photo: the next folder\'s first', $('pv-name').textContent === '10-p000.jpg' && treeSel() === `${LIB}/2024-10`, `preview=${$('pv-name').textContent} tree=${treeSel()}`)
    key('ArrowLeft')
    await wait(400)
    check('← back: the previous folder\'s last', $('pv-name').textContent === '09-p029.jpg', $('pv-name').textContent)
    const cols = Math.round((sc().clientWidth - 20 + 6) / (tile('09-p029.jpg').getBoundingClientRect().width + 6))
    const lastRowStart = Math.floor(29 / cols) * cols
    click(tile(`09-p${String(lastRowStart).padStart(3, '0')}.jpg`))
    await wait(300)
    key('ArrowDown')
    await wait(400)
    check('↓ on the last row: the next folder, same column', $('pv-name').textContent === '10-p000.jpg', `${$('pv-name').textContent} (cols ${cols})`)
    key('ArrowUp')
    await wait(400)
    check('↑ on the first row: the previous folder\'s last row', $('pv-name').textContent === `09-p${String(lastRowStart).padStart(3, '0')}.jpg`, $('pv-name').textContent)

    // Large view: → past the folder's last photo goes on into the next folder.
    click(tile('09-p029.jpg'))
    await wait(300)
    click(tile('09-p029.jpg'))
    dbl(tile('09-p029.jpg'))
    await wait(400)
    key('ArrowRight')
    await wait(600)
    check('large view: → goes on into the next folder', !$('viewer').hidden && $('vw-name').textContent === '10-p000.jpg' && $('vw-count').textContent.includes('2024-10') && $('vw-count').textContent.includes('1 / 10'), `name=${$('vw-name').textContent} count=${$('vw-count').textContent}`)
    key('ArrowLeft')
    await wait(600)
    check('large view: ← back into the previous folder', $('vw-name').textContent === '09-p029.jpg', $('vw-name').textContent)
    key('Escape')
    await wait(300)
    check('large view closed: the last photo seen selected', document.querySelector('.tile.sel')?.dataset.path === `${LIB}/2024-09/09-p029.jpg`)

    // Labels: date / name on both sides of the boundary.
    $('label').click()
    await wait(200)
    const lbl9 = tile('09-p028.jpg')?.querySelector('.lbl').textContent
    const lbl10 = tile('10-p001.jpg')?.querySelector('.lbl').textContent
    check('label switch: both folders', lbl9 === '2024/06/01' && lbl10 === '2024/06/01', `${lbl9} / ${lbl10}`)
    $('label').click()
    await wait(100)

    // Tile size: the photo at the top stays at the top.
    await toHeading('2024-10')
    scrollTo(sc().scrollTop + (40))
    await wait(300)
    const topName = () => {
      const r = sc().getBoundingClientRect()
      const ts = [...document.querySelectorAll('.tile:not(.dir)')].filter((e) => e.getBoundingClientRect().bottom > r.top + 31)
      ts.sort((a, b) => a.getBoundingClientRect().top - b.getBoundingClientRect().top || a.getBoundingClientRect().left - b.getBoundingClientRect().left)
      return ts[0]?.dataset.path.split('/').pop()
    }
    const before = topName()
    const z = $('zoom')
    z.value = String(Number(z.value) + 60)
    z.dispatchEvent(new Event('input'))
    await wait(300)
    const after = topName()
    check('tile size changed: same photos at the top', before && after && before.slice(0, 2) === after.slice(0, 2) && Math.abs(Number(before.slice(4, 7)) - Number(after.slice(4, 7))) < 8, `${before} -> ${after}`)
    z.value = String(Number(z.value) - 60)
    z.dispatchEvent(new Event('input'))
    await wait(300)

    // The current folder changes on disk (a new listing): shown, the screen stays.
    const cur = $('path').textContent
    const h = heading(cur.split('/').pop())
    const y0 = h ? relTop(h) : NaN
    const l = listings[cur]
    emit('listing', { gen, path: cur, dirs: l.dirs, files: [...l.files.map((f) => ({ ...f })), file(cur, 'zz-new.jpg')], cached: false, list_ms: 1, seq: 1 })
    await wait(300)
    check('folder contents changed: shown, screen stays', !!tile('zz-new.jpg') && h && Math.abs(relTop(heading(cur.split('/').pop())) - y0) <= 1, `${cur} y ${y0} -> ${h && relTop(heading(cur.split('/').pop()))}`)

    // Back up: folders above are added as needed, the screen does not jump.
    await toHeading('2024-06', 600)
    for (let k = 0; k < 40 && sc().scrollTop > 0; k++) {
      const anchor = tile('05-p000.jpg') || tile('04-p000.jpg')
      scrollTo(sc().scrollTop - (300))
      await wait(60)
    }
    await wait(600)
    check('scrolled to the top: the earlier folders came', !!heading('2024-01') && stickyText() === '2024-01' && sc().scrollTop === 0, `sticky=${stickyText()} top=${sc().scrollTop}`)
    await toHeading('2024-03')
    const heads = [...document.querySelectorAll('.sec-head')].sort((a, b) => relTop(a) - relTop(b)).map((e) => e.dataset.folder.slice(5))
    const k3 = heads.indexOf('2024-03')
    check('a folder without photos: passed over (no heading)', k3 >= 0 && heads[k3 + 1] === '2024-05' && !heads.includes('2024-04'), heads.join())

    // Far folder in the folder list (not in the photo list): the list starts again there.
    t = performance.now()
    click([...document.querySelectorAll('#tree .node')].find((e) => e.title === `${LIB}/2024-11`))
    await wait(800)
    const h11 = heading('2024-11')
    check('far folder list click: starts there', h11 && Math.abs(relTop(h11)) <= 1 && stickyText() === '2024-11' && opens(t).join() === '2024-11', `top=${h11 && relTop(h11)} open=${opens(t)}`)

    document.body.dataset.result = JSON.stringify(results)
  }
  window.addEventListener('load', () => run().catch((e) => (document.body.dataset.result = JSON.stringify([...results, { name: 'chain script', ok: false, detail: String(e) + ' ' + e.stack }]))))
})()
