// UI check: stands in for the Tauri backend in a browser, then clicks through the
// cases below and leaves the results in <body data-result>. Run by run.mjs.
;(function () {
  const ROOT = '/photos'
  const A = ROOT + '/A'
  const SUB = A + '/Sub'
  const file = (dir, name, extra = {}) => ({
    path: `${dir}/${name}`,
    name,
    size: 1000,
    mtime: Date.UTC(2025, 0, 15, 0, 30),
    state: 1,
    video: /\.(mov|mp4)$/i.test(name),
    dur: null,
    taken: '2025-04-01 08:00:00',
    ...extra,
  })
  const MANY = A + '/Zmany'
  const listings = {
    [MANY]: { dirs: [], files: Array.from({ length: 300 }, (_, i) => file(MANY, `m${String(i).padStart(3, '0')}.jpg`)) },
    [A]: { dirs: ['Sub', 'Zmany'], files: ['a1.jpg', 'a2.jpg', 'a3.jpg', 'a4.jpg'].map((n) => file(A, n)) },
    [SUB]: {
      dirs: [],
      files: [
        file(SUB, 's1.jpg'),
        file(SUB, 's2.mov'),
        // New folder, not opened yet: no size, no thumbnail.
        file(SUB, 'w.jpg', { size: null, mtime: null, state: 0, taken: null }),
        // Thumbnail from before capture times were kept.
        file(SUB, 'old.jpg', { taken: null }),
        // ...and one whose time cannot be read.
        file(SUB, 'unreadable.jpg', { taken: null }),
        // More old ones, passed over quickly.
        ...['n1.jpg', 'n2.jpg', 'n3.jpg', 'n4.jpg', 'n5.jpg'].map((n) => file(SUB, n, { taken: null })),
      ],
    },
  }
  const calls = []
  const cbs = {}
  const handlers = {}
  let nextId = 1
  let gen = 0
  const emit = (event, payload) => (handlers[event] || []).forEach((h) => cbs[h]({ event, payload, id: 0 }))
  localStorage.clear()
  localStorage.setItem('root', ROOT)
  localStorage.setItem('last', A)
  // A left column width chosen last time comes back.
  localStorage.setItem('sideW', '300')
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
      calls.push([cmd, args])
      switch (cmd) {
        case 'selftest_enabled':
          return true // no settings saved
        case 'initial_folder':
          return null
        case 'open_folder': {
          gen++
          const l = listings[args.path] || { dirs: [], files: [] }
          const files = l.files.map((f) => ({ ...f }))
          return { gen, cached: { gen, path: args.path, dirs: l.dirs, files, cached: false, list_ms: 1, seq: 0 } }
        }
        case 'list_subdirs':
          return []
        case 'folder_status':
          return args.paths.map(() => 'full')
        case 'cache_info':
          return { bytes: 0, limit: 1, location: '' }
        case 'heic_support':
          return { status: 'ok', detail: '', code: '' }
        case 'read_taken':
          if (args.path.endsWith('unreadable.jpg')) throw new Error('cannot read')
          return '2024-08-01 12:34:56'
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
  const tileByName = (name) =>
    [...document.querySelectorAll('.tile')].find((t) => t.title.split('\n')[0] === name || t.querySelector('.lbl')?.textContent === name)
  const tileAt = (i) => document.querySelector(`.tile[data-i="${i}"]`)
  const click = (el) => el && el.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }))
  const dbl = (el) => el && el.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, detail: 2 }))
  const opened = () => calls.filter((c) => c[0] === 'open_file').length
  const viewerOpen = () => !$('viewer').hidden
  const key = (k) => document.dispatchEvent(new KeyboardEvent('keydown', { key: k, bubbles: true }))
  const results = []
  const check = (name, ok, detail = '') => results.push({ name, ok: !!ok, detail })

  async function run() {
    for (let t = 0; t < 100 && !tileAt(0); t++) await wait(50)
    await wait(300)

    check('left column width remembered', $('side').getBoundingClientRect().width === 300, `${$('side').getBoundingClientRect().width}px`)

    // (3) Double click on a folder: the second click lands on the new folder's
    // first tile (a photo, then a video). Nothing may open.
    const before = opened()
    click(tileAt(0)) // the folder "Sub"
    await wait(200)
    click(tileAt(0)) // now s1.jpg
    dbl(tileAt(0))
    await wait(200)
    check('folder double click: no large view', !viewerOpen(), `viewer=${viewerOpen()}`)
    // Same, where the second click lands on a video.
    $('up').click()
    await wait(300)
    click(tileAt(0))
    await wait(200)
    click(tileByName('s2.mov'))
    dbl(tileByName('s2.mov'))
    await wait(200)
    check('folder double click: no OS app', opened() === before, `open_file calls=${opened() - before}`)

    // (3) Click one photo, then quickly another (after scrolling): nothing opens.
    click(tileByName('s1.jpg'))
    click(tileByName('old.jpg'))
    dbl(tileByName('old.jpg'))
    await wait(200)
    check('click on another photo: no large view', !viewerOpen(), `viewer=${viewerOpen()}`)

    // A real double click still opens.
    click(tileByName('s1.jpg'))
    click(tileByName('s1.jpg'))
    dbl(tileByName('s1.jpg'))
    await wait(300)
    check('double click on one photo: large view', viewerOpen(), `viewer=${viewerOpen()}`)
    key('Escape')
    await wait(100)

    // (4) Large view of a photo whose thumbnail is not made yet: it waits, then
    // loads as soon as the thumbnail result arrives.
    const w = tileByName('w.jpg')
    click(w)
    click(w)
    dbl(w)
    await wait(300)
    const waitingText = $('vw-msg').textContent
    emit('thumbs', { gen, items: [[`${SUB}/w.jpg`, 1, 99, 5000, Date.UTC(2025, 0, 1), null, '2025-03-03 10:00:00']], done: 5, total: 5, elapsed_ms: 1 })
    await wait(1500)
    const full = [...$('vw-stage').querySelectorAll('img')].find((i) => i.src.includes('ch=v'))
    check(
      'large view loads once the thumbnail result comes',
      viewerOpen() && full && full.complete && full.naturalWidth > 0,
      `before="${waitingText}" img=${full ? full.src.slice(-60) : '-'} msg="${$('vw-msg').textContent}"`,
    )
    key('Escape')
    await wait(100)

    // (2) A photo cached before capture times were kept, in "file name" mode: its
    // time is read for the preview, never shown as "no record".
    click(tileByName('old.jpg'))
    await wait(500)
    const oldText = $('pv-date').textContent
    check('old cache photo: capture time read', oldText.includes('撮影 2024/08/01'), `"${oldText}"`)
    click(tileByName('unreadable.jpg'))
    await wait(500)
    const badText = $('pv-date').textContent
    check('unreadable time: not called "no record"', !badText.includes('記録なし') && !badText.includes('ファイルの日付'), `"${badText}"`)

    // Small: the selected photo leaves the listing: the preview empties.
    emit('listing', { gen, path: SUB, dirs: [], files: listings[SUB].files.filter((f) => f.name !== 'unreadable.jpg'), cached: false, list_ms: 1, seq: 100 })
    await wait(300)
    check('selection gone from listing: preview cleared', $('pv-name').textContent === '', `"${$('pv-name').textContent}"`)

    // Must fix (2nd review): photos passed over quickly are not read; only the one
    // the selection settles on is (a read that never returns must not pile up).
    const reads = () => calls.filter((c) => c[0] === 'read_taken').map((c) => c[1].path.split('/').pop())
    const r0 = reads().length
    for (const n of ['n1.jpg', 'n2.jpg', 'n3.jpg', 'n4.jpg']) {
      click(tileByName(n))
      await wait(30)
    }
    await wait(500)
    const passed = reads().slice(r0)
    check('quick selection: only the last photo read', passed.join() === 'n4.jpg', passed.join())

    // Small: Enter held on a video opens it once.
    const before2 = opened()
    click(tileByName('s2.mov'))
    for (let k = 0; k < 5; k++) document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', repeat: k > 0, bubbles: true }))
    await wait(100)
    check('Enter held on a video: opened once', opened() - before2 === 1, `open_file calls=${opened() - before2}`)

    // Review 3: an old cache photo's time never shows "could not read" first.
    click(tileByName('n5.jpg'))
    const atOnce = $('pv-date').textContent
    check('unread time: "reading" at once, not "could not read"', !atOnce.includes('読めませんでした'), `"${atOnce}"`)
    await wait(400)

    await sideColumn()
    document.body.dataset.result = JSON.stringify(results)
  }

  // The line between the left column and the photos.
  async function sideColumn() {
    const side = $('side')
    const handle = $('side-handle')
    const sideW = () => side.getBoundingClientRect().width
    if (!handle) return check('column line: there is one', false, 'none')
    const css = getComputedStyle(handle)
    check('column line: easy to catch, col-resize cursor', css.cursor === 'col-resize' && handle.getBoundingClientRect().width >= 8, `${css.cursor} ${handle.getBoundingClientRect().width}px`)
    const pointer = (type, x) => handle.dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId: 7, button: 0, clientX: x, clientY: 300 }))
    const drag = async (dx, steps = 20) => {
      const x0 = handle.getBoundingClientRect().left + 4
      pointer('pointerdown', x0)
      for (let k = 1; k <= steps; k++) {
        pointer('pointermove', x0 + (dx * k) / steps)
        await wait(16)
      }
      pointer('pointerup', x0 + dx)
    }
    // A photo in the preview, sharp picture loaded.
    click(tileByName('s1.jpg'))
    await wait(800)
    const pvSrcs = () => [...$('pv-box').querySelectorAll('img')].map((i) => i.src).filter((s) => s.includes('ch=p'))
    const maxOf = (s) => Number(new URL(s, location.href).searchParams.get('max'))
    const before = pvSrcs()
    const views0 = before.length
    const vis0 = calls.filter((c) => c[0] === 'set_visible').length
    const w0 = sideW()
    const x0 = handle.getBoundingClientRect().left + 4
    pointer('pointerdown', x0)
    let readsDuring = 0
    for (let k = 1; k <= 30; k++) {
      pointer('pointermove', x0 + k * 10)
      await wait(16)
      readsDuring = Math.max(readsDuring, pvSrcs().filter((s) => !before.includes(s)).length)
    }
    const visDuring = calls.filter((c) => c[0] === 'set_visible').length - vis0
    pointer('pointerup', x0 + 300)
    await wait(800)
    const after = pvSrcs()
    check('drag: left column wider', sideW() === Math.min(w0 + 300, innerWidth - 500), `${w0} -> ${sideW()}px`)
    check('drag: no picture read or "on screen" list while dragging', readsDuring === 0 && visDuring === 0, `reads=${readsDuring} set_visible=${visDuring}`)
    check(
      'drag: one sharper preview after letting go',
      views0 === 1 && after.length === 1 && after[0] !== before[0] && maxOf(after[0]) > maxOf(before[0]),
      `${before.map(maxOf)} -> ${after.map(maxOf)}`,
    )
    // Limits: the photo list stays usable, the tree readable.
    await drag(3000)
    await wait(100)
    check('limit: photo list keeps 500px', Math.round($('scroller').getBoundingClientRect().width) >= 500 - 8, `side=${sideW()} list=${$('scroller').getBoundingClientRect().width}`)
    await drag(-3000)
    await wait(100)
    check('limit: tree stays readable', sideW() === 180, `${sideW()}px`)
    handle.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))
    await wait(100)
    check('double click: first width again', sideW() === 260, `${sideW()}px`)
    // With the preview height changed as well.
    const pvh = $('pv-handle')
    const py = pvh.getBoundingClientRect().top + 3
    pvh.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, pointerId: 1, clientY: py }))
    pvh.dispatchEvent(new PointerEvent('pointermove', { bubbles: true, pointerId: 1, clientY: py - 150 }))
    pvh.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, pointerId: 1, clientY: py - 150 }))
    await drag(200)
    await wait(300)
    const box = $('pv-box').getBoundingClientRect()
    const tree = $('tree').getBoundingClientRect()
    check('with preview height: both apply, nothing overlaps', box.width > 400 && box.height > 300 && tree.height >= 89 && tree.bottom <= $('pv-handle').getBoundingClientRect().top + 1, `box=${Math.round(box.width)}x${Math.round(box.height)} tree=${Math.round(tree.height)}`)

    // The photo at the top stays near the top when the columns change.
    $('up').click()
    for (let t = 0; t < 40 && !tileByName('Zmany'); t++) await wait(50)
    click(tileByName('Zmany'))
    for (let t = 0; t < 40 && !tileByName('m000.jpg'); t++) await wait(50)
    const sc = $('scroller')
    // First photo whose row shows at the top, and how many photos a row has.
    const top = () => {
      const r = sc.getBoundingClientRect()
      const tiles = [...sc.querySelectorAll('.tile')].map((t) => ({ i: Number(t.dataset.i), b: t.getBoundingClientRect() }))
      const first = tiles.filter((t) => t.b.bottom > r.top + 1).sort((x, y) => x.i - y.i)[0]
      return { i: first.i, cols: tiles.filter((t) => Math.abs(t.b.top - first.b.top) < 1).length }
    }
    sc.scrollTop = sc.scrollHeight / 2
    // (No animation frames in this headless run, so the scroll does not draw the
    // tiles by itself: letting go of the line, unmoved, draws them.)
    await drag(0, 1)
    await wait(200)
    const { i: t0, cols: cols0 } = top()
    await drag(-250)
    await wait(300)
    const { i: t1, cols: cols1 } = top()
    const lastVis = calls.filter((c) => c[0] === 'set_visible').pop()?.[1]
    await wait(100)
    check('after the drag: the backend hears what is on screen', !!lastVis && lastVis.first <= t1 && t1 <= lastVis.last, JSON.stringify(lastVis))
    check('columns changed: the top photo stays in view', cols0 !== cols1 && Math.abs(t1 - t0) <= Math.max(cols0, cols1), `top ${t0} -> ${t1}, cols ${cols0} -> ${cols1}, scrolled ${sc.scrollTop}`)
  }
  window.addEventListener('load', () => run().catch((e) => (document.body.dataset.result = JSON.stringify([{ name: 'script', ok: false, detail: String(e) }]))))
})()
