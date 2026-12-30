// UI checks: the picture in the preview and the large view changes in one step, from one
// sharp picture to the next. What is on screen is written down at every frame.
// (run.mjs answers a picture of a folder named "pic<ms>" only after that long.)
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
const j = JSON.stringify

/** Starts writing down what the box shows, one entry per change: [ms, what, note shown, texts]. */
const watch = (p) =>
  p.ev(`(() => {
    const t0 = performance.now(), out = (window.__seen = [])
    window.__mark = (m) => out.push([Math.round(performance.now() - t0), 'MARK ' + m])
    let last = ''
    const look = (box, open) => {
      if (!open) return 'closed'
      const i = [...box.querySelectorAll('img')].at(-1)
      const note = !box.querySelector('.pic-note').hidden ? ' +note' : ''
      if (!i) return (box.querySelector('.pic-text') ? 'text' : 'nothing') + note
      const s = decodeURIComponent(i.src)
      return (s.includes('/view/') ? 'sharp ' : 'coarse ') + s.split('?')[0].split('/').pop().replace('.jpg', '') + (i.complete && i.naturalWidth ? '' : ' EMPTY') + note
    }
    const tick = () => {
      const v = document.getElementById('viewer')
      const s = j([look(document.getElementById('pv-box'), true), look(document.getElementById('vw-stage'), !v.hidden && getComputedStyle(v).visibility !== 'hidden'), document.getElementById('pv-name').textContent, document.getElementById('vw-name').textContent])
      if (s !== last) out.push([Math.round(performance.now() - t0), ...JSON.parse(s)])
      last = s
      requestAnimationFrame(tick)
    }
    const j = JSON.stringify
    tick()
    return 0
  })()`)
const seen = (p) => p.ev('window.__seen')
const mark = (p, m) => p.ev(`window.__mark(${j(m)})`)
/** entries after a mark */
const after = (list, m) => list.slice(list.findIndex((x) => x[1] === `MARK ${m}`) + 1).filter((x) => !String(x[1]).startsWith('MARK'))
const at = (p, i) => p.ev(`(() => { const r = [...document.querySelectorAll('.tile')].find((t) => t.dataset.i === '${i}').getBoundingClientRect(); return { x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2) } })()`)
const settle = async (p, name, box = 'pv-box') => {
  for (let k = 0; k < 100; k++) {
    if (await p.ev(`(() => { const i = document.querySelector('#${box} img'); return !!i && decodeURIComponent(i.src).includes('/view/') && decodeURIComponent(i.src).includes(${j(name)}) })()`)) {
      // (written down with the next frame, which may take a moment on a busy computer)
      await p.ev('new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(() => r(0))))')
      return true
    }
    await sleep(30)
  }
  return false
}
/** Before a check: its first picture is there, however long this computer takes. If it does
 * not come at all, what happened on the way is said. */
const ready = async (p, name, box = 'pv-box') => {
  const t = Date.now()
  while (Date.now() - t < 15000) if (await settle(p, name, box)) return
  throw new Error(`no picture of ${name} after ${Date.now() - t} ms: ${j(await onTheWay(p))}`)
}
/** Requests for pictures [start, sent, answered], and what the app asked the backend for. */
const onTheWay = (p) =>
  p.ev(`({ now: Math.round(performance.now()), net: performance.getEntriesByType('resource').filter((r) => r.name.includes('/view/')).map((r) => [decodeURIComponent(r.name).split('?')[0].split('/').pop(), Math.round(r.startTime), Math.round(r.requestStart), Math.round(r.responseEnd)]), calls: __rv.calls.filter((c) => /view|open_folder/.test(c[0])).map((c) => [c[0], Math.round(c[2])]), box: document.getElementById('pv-box').innerText, sel: document.querySelector('.tile.sel')?.dataset.i ?? null })`)
/** The photos before and after this one were read ahead. */
const readAhead = async (p, names) => {
  for (let k = 0; k < 200; k++, await sleep(50)) {
    const net = (await onTheWay(p)).net.filter((x) => x[3] > 0).map((x) => x[0])
    if (names.every((n) => net.includes(`${n}.jpg`))) return sleep(100) // (decoded)
  }
  throw new Error(`not read ahead: ${j(names)} ${j(await onTheWay(p))}`)
}
const nm = (f, i) => `${f}-p${String(i).padStart(3, '0')}`

export const pictureCases = {
  async pics(p) {
    const out = []
    await sleep(500)
    await watch(p)
    const f = 'pic120'
    // Clicked one after another, then arrow keys, slowly and quickly.
    for (const i of [0, 5, 9]) {
      await p.click(await at(p, i))
      await settle(p, nm(f, i))
    }
    for (let k = 0; k < 3; k++) {
      await p.key('ArrowRight')
      await sleep(300)
    }
    for (let k = 0; k < 8; k++) {
      await p.key('ArrowRight')
      await sleep(30)
    }
    await settle(p, nm(f, 20))
    let s = await seen(p)
    const pics = s.map((x) => x[1])
    out.push({ name: 'pictures: preview: never a coarse picture, never empty once there was one', ok: pics.every((x) => !/coarse|EMPTY/.test(x)) && !pics.slice(pics.findIndex((x) => x.startsWith('sharp'))).some((x) => /^(nothing|text)/.test(x)), detail: j(s) })
    const order = pics.filter((x) => x.startsWith('sharp')).map((x) => Number(x.split(' ')[1].slice(-3)))
    out.push({ name: 'pictures: arrow keys quickly: nothing late is shown, the last one stays', ok: order.every((n, k) => !k || n >= order[k - 1]) && order.at(-1) === 20, detail: j(order) })

    // The large view: opened over the list, no black screen first.
    await sleep(300)
    await mark(p, 'open')
    await p.click(await at(p, 20), 2)
    await settle(p, nm(f, 20), 'vw-stage')
    await sleep(700) // (the ones next to it are read)
    const opened = await seen(p)
    const t1 = opened.find((x) => x[1] === 'MARK open')[0]
    let v = after(opened, 'open').map((x) => [x[0] - t1, x[2]])
    out.push({ name: 'pictures: large view: the list, then the photo (nothing black or coarse in between)', ok: v.at(-1)[1] === `sharp ${nm(f, 20)}` && v.every((x) => x[1] === 'closed' || x[1] === `sharp ${nm(f, 20)}`), detail: j(v) })
    await mark(p, 'next')
    await p.key('ArrowRight')
    await sleep(100) // (less than it takes to read one)
    v = after(await seen(p), 'next')
    out.push({ name: 'pictures: the next photo was read ahead: there at once', ok: v.length > 0 && v.every((x) => x[2] === `sharp ${nm(f, 21)}`), detail: j(v) })
    await sleep(500)
    await mark(p, 'back')
    await p.key('ArrowLeft')
    await sleep(100)
    v = after(await seen(p), 'back')
    out.push({ name: 'pictures: ...and so is the one before', ok: v.length > 0 && v.every((x) => x[2] === `sharp ${nm(f, 20)}`), detail: j(v) })
    await mark(p, 'fast')
    for (let k = 0; k < 10; k++) {
      await p.key('ArrowRight')
      await sleep(40)
    }
    await settle(p, nm(f, 30), 'vw-stage')
    await sleep(400)
    const list = after(await seen(p), 'fast')
    const nums = list.map((x) => Number(x[2].split(' ')[1]?.slice(-3)))
    out.push({ name: 'pictures: large view, quickly: only sharp ones, in order, the last stays', ok: list.every((x) => x[2].startsWith('sharp') && !x[2].includes('EMPTY')) && nums.every((n, k) => !k || n >= nums[k - 1]) && nums.at(-1) === 30, detail: j(list) })
    // The window made bigger: a sharper one comes, in one step.
    await p.key('Escape')
    await sleep(300)
    s = after(await seen(p), 'fast').map((x) => x[1])
    out.push({ name: 'pictures: closed: the preview goes from one sharp picture to the other', ok: s.every((x) => x.startsWith('sharp')) && s.at(-1) === `sharp ${nm(f, 30)}`, detail: j(s) })
    return out
  },

  // A slow drive: 1.2 s for a picture.
  async picslow(p) {
    const out = []
    await sleep(500)
    const f = 'pic1200'
    const c0 = Date.now()
    await p.click(await at(p, 0))
    const came = await settle(p, nm(f, 0))
    const net = await p.ev(`performance.getEntriesByType('resource').filter((r) => r.name.includes('/view/')).map((r) => [Math.round(r.startTime), Math.round(r.requestStart), Math.round(r.responseEnd)])`)
    const now = await p.ev('Math.round(performance.now())')
    out.push({ name: 'pictures: slow drive: the first picture comes', ok: came, detail: j({ waited: Date.now() - c0, now, net, state: await p.ev(`[document.querySelector('.tile.sel')?.dataset.i, document.getElementById('pv-box').innerText]`) }) })
    await watch(p)
    await mark(p, 'click')
    await p.click(await at(p, 7))
    await sleep(150)
    const sel = await p.ev(`document.querySelector('.tile.sel')?.dataset.i`)
    await settle(p, nm(f, 7))
    await sleep(60)
    let s = after(await seen(p), 'click')
    const first = s.find((x) => x[3] === `${nm(f, 7)}.jpg`)
    const note = s.find((x) => x[1].includes('+note'))
    const t0 = (await seen(p)).find((x) => x[1] === 'MARK click')[0]
    out.push({
      name: 'pictures: slow drive: the choice shows at once, the photo before stays, a small note after a while, then the new one',
      ok: sel === '7' && !!first && first[0] - t0 < 200 && !!note && note[0] - t0 >= 380 && note[1] === `sharp ${nm(f, 0)} +note` && s.at(-1)[1] === `sharp ${nm(f, 7)}` && s.every((x) => /^sharp/.test(x[1])),
      detail: j({ t0, sel, s }),
    })
    await p.shot('pictures-slow')
    // Held keys on a slow drive: the note comes, though each photo is passed quickly.
    await mark(p, 'held')
    for (let k = 0; k < 16; k++) {
      await p.key('ArrowRight')
      await sleep(50)
    }
    s = after(await seen(p), 'held')
    await p.shot('pictures-note')
    out.push({ name: 'pictures: slow drive, a key held: it is said that pictures are coming', ok: s.at(-1)[1].includes('+note') && s.at(-1)[3] === `${nm(f, 23)}.jpg`, detail: j(s.at(-1)) })
    await settle(p, nm(f, 23))
    const n = await p.ev('performance.getEntriesByType("resource").filter((r) => r.name.includes("/view/")).length')
    out.push({ name: 'pictures: ...and not every photo passed was read', ok: n < 12, detail: String(n) })
    return out
  },

  // A photo that could never be opened (its size is not known, nor will it be): said so.
  // What is done with "the photo seen" is never done with another one.
  async picunread(p) {
    const out = []
    await sleep(500)
    await watch(p)
    await p.click(await at(p, 0))
    await ready(p, nm('pic50', 0))
    await p.click(await at(p, 1))
    await sleep(700)
    let s = (await seen(p)).at(-1)
    out.push({ name: 'pictures: preview: one that could never be opened: said so, not the photo before', ok: s[1] === 'text' && s[3] === `${nm('pic50', 1)}.jpg`, detail: j(s) })
    await p.click(await at(p, 0), 2)
    await ready(p, nm('pic50', 0), 'vw-stage')
    await p.key('ArrowRight')
    await sleep(700)
    s = (await seen(p)).at(-1)
    out.push({ name: 'pictures: ...the large view too', ok: s[2] === 'text' && s[4] === `${nm('pic50', 1)}.jpg`, detail: j(s) })
    return out
  },

  // A slow drive: the photo before is still there when something is to be done.
  async picwho(p) {
    const out = []
    const f = 'pic1500'
    const middle = (id) => p.ev(`(() => { const r = document.getElementById('${id}').getBoundingClientRect(); return { x: Math.round(r.left + r.width / 3), y: Math.round(r.top + r.height / 2) } })()`)
    const face = `(() => { const v = document.getElementById('viewer').hidden ? 'pv-box' : 'vw-stage'; return decodeURIComponent([...document.querySelectorAll('#' + v + ' img')].at(-1)?.src ?? '') })()`
    const menu = `(() => { const m = document.getElementById('menu'); return m.hidden ? null : { text: m.innerText, img: decodeURIComponent(m.querySelector('.menu-head i')?.style.backgroundImage ?? '') } })()`
    await sleep(500)
    await p.click(await at(p, 0))
    await ready(p, nm(f, 0))
    await p.click(await at(p, 7))
    await sleep(60)
    const before = await p.ev(face)
    await p.rightClick(await middle('pv-box'))
    await sleep(250)
    let [m, img] = [await p.ev(menu), await p.ev(face)]
    await p.shot('pictures-menu')
    out.push({ name: 'pictures: slow drive: a right click on the photo before: the one meant is shown first, and named in the menu', ok: before.includes(nm(f, 0)) && img.includes(nm(f, 7)) && m?.text.includes(nm(f, 7)) && m.img.includes(nm(f, 7)), detail: j({ before, img, m }) })
    await p.click(await p.ev('__rv.menuAt("削除")'))
    await sleep(200)
    const q = await p.ev(`[document.getElementById('ask-files').innerText, decodeURIComponent(document.querySelector('#ask-pic i')?.style.backgroundImage ?? '')]`)
    await p.shot('pictures-ask')
    out.push({ name: 'pictures: ...and the question about deleting it shows it', ok: q[0].includes(nm(f, 7)) && q[1].includes(nm(f, 7)), detail: j(q) })
    await p.key('Escape')
    const came = await settle(p, nm(f, 7))
    out.push({ name: 'pictures: ...the sharp one comes all the same', ok: came, detail: '' })
    // The large view.
    await p.click(await at(p, 7), 2)
    await ready(p, nm(f, 7), 'vw-stage')
    await p.key('ArrowRight')
    await p.key('ArrowRight')
    await p.key('ArrowRight')
    await sleep(60)
    await p.rightClick(await middle('vw-stage'))
    await sleep(250)
    ;[m, img] = [await p.ev(menu), await p.ev(face)]
    out.push({ name: 'pictures: ...the same in the large view', ok: img.includes(nm(f, 10)) && m?.text.includes(nm(f, 10)), detail: j({ img, m }) })
    return out
  },

  // The large view opened where a picture takes longer: the list stays, nothing black.
  async picopen(p) {
    const out = []
    const f = 'pic700'
    await sleep(500)
    await watch(p)
    await mark(p, 'open')
    await p.click(await at(p, 5), 2)
    await sleep(550)
    const note = await p.ev(`(() => { const n = document.querySelector('#vw-stage .pic-note'); return !n.hidden && getComputedStyle(n).visibility === 'visible' && n.innerText })()`)
    await p.shot('pictures-opening')
    await settle(p, nm(f, 5), 'vw-stage')
    const v = after(await seen(p), 'open').map((x) => [x[0], x[2]])
    out.push({ name: 'pictures: large view, slow: the list until the photo is there, never black', ok: v.at(-1)[1] === `sharp ${nm(f, 5)}` && v.every((x) => x[1] === 'closed' || x[1] === `sharp ${nm(f, 5)}`), detail: j(v) })
    out.push({ name: 'pictures: ...and it is said that it is coming, and which', ok: !!note && note.includes('読み込み中') && note.includes(nm(f, 5)), detail: j(note) })
    // Another photo clicked meanwhile: that one, and no large view of the first later.
    await p.key('Escape')
    await sleep(200)
    await p.click(await at(p, 12), 2)
    await sleep(100)
    await p.click(await at(p, 14))
    await sleep(1200)
    const s = [(await seen(p)).at(-1), await p.ev(`document.querySelector('.tile.sel')?.dataset.i`), await p.ev(`document.getElementById('viewer').hidden`)]
    out.push({ name: 'pictures: ...another one clicked before it came: it does not open any more', ok: s[2] && s[1] === '14' && s[0][1] === `sharp ${nm(f, 14)}`, detail: j(s) })
    await p.click(await at(p, 16), 2)
    await sleep(100)
    await p.key('Escape')
    await sleep(1000)
    out.push({ name: 'pictures: ...nor after Esc', ok: await p.ev(`document.getElementById('viewer').hidden`), detail: '' })
    return out
  },

  // From one folder into the next: the photo before stays, as within a folder.
  async piccross(p) {
    const out = []
    await sleep(500)
    await p.click(await at(p, 5))
    await ready(p, nm('pic300', 5))
    await watch(p)
    await mark(p, 'cross')
    await p.key('ArrowRight')
    let came = await settle(p, nm('pic301', 0))
    let s = after(await seen(p), 'cross')
    out.push({ name: 'pictures: into the next folder: the photo before, then the new one, nothing in between', ok: came && s.every((x) => x[1].startsWith('sharp')) && s.at(-1)[1] === `sharp ${nm('pic301', 0)}`, detail: j(s) })
    await sleep(700)
    await mark(p, 'back')
    await p.key('ArrowLeft')
    came = await settle(p, nm('pic300', 5))
    s = after(await seen(p), 'back')
    out.push({ name: 'pictures: ...and back', ok: came && s.every((x) => x[1].startsWith('sharp')), detail: j(s) })
    return out
  },

  // On into the next folder, to a file that cannot be read: said so, not "reading" for ever.
  async piclocked(p) {
    const out = []
    await sleep(500)
    const text = () => p.ev(`[document.getElementById('pv-name').textContent, document.getElementById('preview').innerText]`)
    const said = async () => {
      let t
      for (let k = 0; k < 60; k++, await sleep(50)) if ((t = await text())[0] === `${nm('pic51', 0)}.jpg` && t[1].includes('撮影日を読めませんでした')) return { ok: true, t }
      return { ok: false, t }
    }
    await p.click(await at(p, 2))
    await ready(p, nm('pic50', 2))
    await p.key('ArrowRight')
    let r = await said()
    out.push({ name: 'pictures: into the next folder, to a file that cannot be read: its date is not "being read" for ever', ok: r.ok, detail: j(r.t) })
    await p.key('ArrowRight')
    await ready(p, nm('pic51', 1))
    await p.key('ArrowLeft')
    r = await said()
    out.push({ name: 'pictures: ...nor when coming back to it', ok: r.ok, detail: j(r.t) })
    return out
  },

  // The photo selected is deleted: the next one is there at once, never an empty box, nor
  // the one that is gone.
  async picdel(p) {
    const out = []
    const f = 'pic400'
    const del = async (k, next) => {
      await p.rightClick(await at(p, k))
      await p.click(await p.ev('__rv.menuAt("削除")'))
      for (let n = 0; n < 100 && (await p.ev('document.getElementById("ask").classList.contains("wait")')); n++) await sleep(50)
      await readAhead(p, [next]) // (while the question is on screen)
      await mark(p, `del${k}`)
      await p.click(await p.ev('__rv.btnAt("ask-ok")'))
      await sleep(900)
      return after(await seen(p), `del${k}`)
    }
    await sleep(500)
    await watch(p)
    // (p000 to p004, a film of p000 and one of p005 between: place 8 is p006.)
    await p.click(await at(p, 8))
    await ready(p, nm(f, 6))
    await readAhead(p, [nm(f, 7)])
    let s = await del(8, nm(f, 7))
    const who = async () => p.ev(`document.querySelector('.tile.sel')?.dataset.path.split('/').pop()`)
    let sel = await who()
    out.push({ name: 'pictures: after deleting: the next photo at once, nothing empty or coarse', ok: s.every((x) => x[1].startsWith('sharp')) && !!sel && s.at(-1)[1] === `sharp ${sel.replace('.jpg', '')}`, detail: j({ sel, s }) })
    // A Live Photo (photo and video go together): the one after both.
    const live = await p.ev(`[...document.querySelectorAll('.tile')].find((t) => t.dataset.path?.endsWith('-p010.jpg')).dataset.i`)
    await p.click(await at(p, live))
    await ready(p, nm(f, 10))
    await readAhead(p, [nm(f, 9)])
    s = await del(live, nm(f, 11))
    sel = await who()
    out.push({ name: 'pictures: ...a Live Photo too', ok: s.every((x) => x[1].startsWith('sharp')) && sel === `${nm(f, 11)}.jpg` && s.at(-1)[1] === `sharp ${nm(f, 11)}`, detail: j({ sel, s }) })
    return out
  },

  // The window made bigger while a picture is read: asked for anew, and nothing sent
  // that could stop the new request.
  async picsize(p) {
    await sleep(500)
    await p.click(await at(p, 5), 2)
    await ready(p, nm('pic400', 5), 'vw-stage')
    await sleep(900)
    for (let k = 0; k < 3; k++) await p.key('ArrowRight')
    await sleep(60)
    const n = (await p.ev('__rv.calls.length')) ?? 0
    await p.ev(`(() => { const s = document.getElementById('vw-stage'); s.style.flex = 'none'; s.style.width = '3000px'; s.style.height = '2600px'; dispatchEvent(new Event('resize')); return 0 })()`)
    await sleep(320)
    const stops = (await p.ev('__rv.calls')).slice(n).filter((c) => c[0] === 'cancel_view' && c[1].ch === 'v')
    const came = await settle(p, nm('pic400', 8), 'vw-stage')
    return [{ name: 'pictures: bigger window while one is read: the new request is not followed by a stop', ok: came && !stops.length, detail: j({ came, stops }) }]
  },

  // Pictures that cannot be made: the small one if there is one, said so if not.
  async picbad(p) {
    await sleep(500)
    const until = async (expr) => {
      let v = ''
      for (let k = 0; k < 200 && !v; k++, await sleep(50)) v = await p.ev(expr)
      return v
    }
    await p.click(await at(p, 0))
    const a = await until(`document.querySelector('#pv-box .pic-text')?.textContent ?? ''`)
    await p.click(await at(p, 1))
    const b = await until(`decodeURIComponent(document.querySelector('#pv-box img')?.src ?? '')`)
    return [{ name: 'pictures: one that cannot be shown: said so, or its small picture', ok: a.includes('この写真は表示できません') && b.includes('/thumb/'), detail: j({ a, b }) }]
  },
}
