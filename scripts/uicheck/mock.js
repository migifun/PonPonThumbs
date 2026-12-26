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
  const listings = {
    [A]: { dirs: ['Sub'], files: ['a1.jpg', 'a2.jpg', 'a3.jpg', 'a4.jpg'].map((n) => file(A, n)) },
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
        ...['n1.jpg', 'n2.jpg', 'n3.jpg', 'n4.jpg'].map((n) => file(SUB, n, { taken: null })),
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

    document.body.dataset.result = JSON.stringify(results)
  }
  window.addEventListener('load', () => run().catch((e) => (document.body.dataset.result = JSON.stringify([{ name: 'script', ok: false, detail: String(e) }]))))
})()
