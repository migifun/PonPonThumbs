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
    out.push({ name: 'pictures: large view: the list, then the photo (nothing black or coarse in between)', // (Black only if the picture took longer than the app waits for it, 150 ms: this one
      // takes 120, and a little more on a busy computer.)
      ok: v.at(-1)[1] === `sharp ${nm(f, 20)}` && v.every(([ms, x]) => x === 'closed' || x === `sharp ${nm(f, 20)}` || (x === 'nothing' && ms >= 150)), detail: j(v) })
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

  // Pictures that cannot be made: the small one if there is one, said so if not.
  async picbad(p) {
    await sleep(500)
    await p.click(await at(p, 0))
    await sleep(400)
    const a = await p.ev(`document.querySelector('#pv-box').textContent`)
    await p.click(await at(p, 1))
    await sleep(400)
    const b = await p.ev(`decodeURIComponent(document.querySelector('#pv-box img')?.src ?? '')`)
    return [{ name: 'pictures: one that cannot be shown: said so, or its small picture', ok: a.includes('この写真は表示できません') && b.includes('/thumb/'), detail: j({ a, b }) }]
  },
}
