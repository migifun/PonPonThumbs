// UI checks with real mouse input: Chrome (headless) is driven through the
// DevTools protocol, so the wheel scrolls, clicks and double clicks go through
// the browser's own input handling (scroll events, frames and click pairs as a
// user's). The page runs with review.js standing in for the backend.
// Used by run.mjs; each case runs in a Chrome of its own, all at the same time.
import { spawn } from 'node:child_process'
import { readFileSync, writeFileSync, existsSync, rmSync } from 'node:fs'
import { join } from 'node:path'
import { availableParallelism } from 'node:os'
import { dateCases } from './dates.mjs'
import { fileCases } from './files.mjs'
import { pictureCases } from './pictures.mjs'
import { rawCases } from './raw.mjs'
import { albumCases } from './album.mjs'

const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

async function launch(chrome, profile, flags = []) {
  rmSync(profile, { recursive: true, force: true })
  const proc = spawn(chrome, ['--headless=new', '--disable-gpu', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--window-size=1200,800', '--no-first-run', ...flags, 'about:blank'], { stdio: 'ignore' })
  const portFile = join(profile, 'DevToolsActivePort')
  for (let k = 0; k < 200 && !existsSync(portFile); k++) await sleep(50)
  await sleep(100)
  const port = readFileSync(portFile, 'utf8').split('\n')[0]
  const targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json()
  const page = targets.find((t) => t.type === 'page')
  const ws = new WebSocket(page.webSocketDebuggerUrl)
  await new Promise((r, j) => ((ws.onopen = r), (ws.onerror = j)))
  let id = 0
  const pending = new Map()
  ws.onmessage = (m) => {
    const msg = JSON.parse(m.data)
    if (msg.id && pending.has(msg.id)) {
      pending.get(msg.id)(msg)
      pending.delete(msg.id)
    }
  }
  const send = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const n = ++id
      pending.set(n, (msg) => (msg.error ? reject(new Error(`${method}: ${msg.error.message}`)) : resolve(msg.result)))
      ws.send(JSON.stringify({ id: n, method, params }))
    })
  const close = () => {
    try {
      ws.close()
    } catch {}
    proc.kill()
  }
  return { send, close }
}

/** One page with the driver's helpers. */
export async function openPage(chrome, profile, url, flags = []) {
  const b = await launch(chrome, profile, flags)
  const { send } = b
  await send('Emulation.setDeviceMetricsOverride', { width: 1200, height: 800, deviceScaleFactor: 1, mobile: false, screenWidth: 2560, screenHeight: 1600 })
  await send('Page.enable')
  await send('Page.navigate', { url })
  const ev = async (expr) => {
    const r = await send('Runtime.evaluate', { expression: expr, returnByValue: true, awaitPromise: true })
    if (r.exceptionDetails) throw new Error(`${expr}: ${r.exceptionDetails.exception?.description || r.exceptionDetails.text}`)
    return r.result.value
  }
  for (let k = 0; k < 200; k++) {
    try {
      if (await ev('!!window.__rv && window.__rv.ready()')) break
    } catch {}
    await sleep(50)
  }
  const mouse = (type, x, y, extra = {}) => send('Input.dispatchMouseEvent', { type, x, y, ...extra })
  const p = {
    ev,
    state: () => ev('__rv.state()'),
    /** count 2: a double click, `gap` ms between its clicks */
    async click(pt, count = 1, gap = 80) {
      if (!pt) throw new Error('nothing to click there')
      await mouse('mouseMoved', pt.x, pt.y)
      for (let n = 1; n <= count; n++) {
        await mouse('mousePressed', pt.x, pt.y, { button: 'left', clickCount: n })
        await mouse('mouseReleased', pt.x, pt.y, { button: 'left', clickCount: n })
        if (n < count) await sleep(gap)
      }
    },
    /** Clicks again and again, by the clock: not waiting for the page in between (as
     *  a hand does not), which on a slow computer would spread them out. */
    async burst(pt, count, gap) {
      const sent = [mouse('mouseMoved', pt.x, pt.y)]
      for (let n = 1; n <= count; n++) {
        for (const type of ['mousePressed', 'mouseReleased']) sent.push(mouse(type, pt.x, pt.y, { button: 'left', clickCount: n }))
        if (n < count) await sleep(gap)
      }
      await Promise.all(sent)
    },
    async wheel(dy, times = 1, gap = 50) {
      const pt = await ev('__rv.scrollerAt()')
      for (let k = 0; k < times; k++) {
        await mouse('mouseWheel', pt.x, pt.y, { deltaX: 0, deltaY: dy })
        await sleep(gap)
      }
    },
    key: async (key, code = key) => {
      await send('Input.dispatchKeyEvent', { type: 'keyDown', key, code, windowsVirtualKeyCode: { ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40, Escape: 27, Enter: 13, Tab: 9 }[key], ...(key === 'Enter' ? { text: '\r' } : {}) })
      await send('Input.dispatchKeyEvent', { type: 'keyUp', key, code })
    },
    /** Enter or space held down for `ms` (it repeats, as on a real keyboard). */
    async hold(key, ms) {
      const k = key === ' ' ? { key, code: 'Space', windowsVirtualKeyCode: 32, text: ' ' } : { key, code: key, windowsVirtualKeyCode: 13, text: '\r' }
      for (const t = Date.now(), n = { n: 0 }; !n.n || Date.now() - t < ms; n.n++) {
        await send('Input.dispatchKeyEvent', { type: 'keyDown', ...k, autoRepeat: n.n > 0 })
        await sleep(40)
      }
      await send('Input.dispatchKeyEvent', { type: 'keyUp', key, code: k.code })
    },
    mouse,
    async rightClick(pt) {
      if (!pt) throw new Error('nothing to click there')
      await mouse('mouseMoved', pt.x, pt.y)
      await mouse('mousePressed', pt.x, pt.y, { button: 'right', clickCount: 1 })
      await mouse('mouseReleased', pt.x, pt.y, { button: 'right', clickCount: 1 })
    },
    /** Holds a photo and carries it there (not let go yet). */
    async drag(from, to) {
      if (!from || !to) throw new Error('nothing to drag there')
      await mouse('mouseMoved', from.x, from.y)
      await mouse('mousePressed', from.x, from.y, { button: 'left', clickCount: 1 })
      for (let k = 1; k <= 8; k++) await mouse('mouseMoved', Math.round(from.x + ((to.x - from.x) * k) / 8), Math.round(from.y + ((to.y - from.y) * k) / 8), { button: 'left', buttons: 1 })
      await sleep(60)
    },
    drop: (at) => mouse('mouseReleased', at.x, at.y, { button: 'left', clickCount: 1 }),
    /** a picture of the page, if UICHECK_SHOTS names a folder for them */
    async shot(name) {
      if (!process.env.UICHECK_SHOTS) return
      const r = await send('Page.captureScreenshot', { format: 'png' })
      writeFileSync(join(process.env.UICHECK_SHOTS, `${name}.png`), Buffer.from(r.data, 'base64'))
    },
    close: b.close,
  }
  return p
}

/** Wheels down until the list stops growing at the end. */
async function toBottom(p) {
  let s = await p.state()
  for (let k = 0, still = 0; k < 80 && still < 6; k++) {
    await p.wheel(400, 1, 80)
    const n = await p.state()
    still = n.scrollTop === s.scrollTop && n.heads.length === s.heads.length ? still + 1 : 0
    s = n
  }
  return s
}
/** The headings met going down from the top of the list. */
async function headsDown(p) {
  for (let k = 0; k < 40 && (await p.state()).scrollTop > 0; k++) await p.wheel(-800, 1, 60)
  const seen = []
  let s = await p.state()
  for (let k = 0, still = 0; k < 120 && still < 8; k++) {
    for (const h of s.heads) if (!seen.includes(h)) seen.push(h)
    await p.wheel(300, 1, 80)
    const n = await p.state()
    still = n.scrollTop === s.scrollTop && n.heads.length === s.heads.length ? still + 1 : 0
    s = n
  }
  for (const h of s.heads) if (!seen.includes(h)) seen.push(h)
  return seen
}

// Each case: name -> async (page) => [{ name, ok, detail }]
export const cases = {
  // 1. A folder with few photos opened (at start, and from the folder list): it
  //    stays the current one, at the top, without the user touching anything.
  async few(p) {
    const out = []
    await sleep(2500)
    let s = await p.state()
    out.push({ name: 'mouse 1: folder with one photo opened at start: stays current and on top', ok: s.tree === '2023/day-c' && s.path === '2023/day-c' && s.headTop['2023/day-c'] === 0, detail: JSON.stringify({ tree: s.tree, path: s.path, top: s.headTop }) })
    await p.click(await p.ev('__rv.treeAt("2023/day-a")'))
    await sleep(800)
    await p.click(await p.ev('__rv.treeAt("2023/day-e")'))
    await sleep(2500)
    s = await p.state()
    out.push({ name: 'mouse 1: folder with one photo clicked in the folder list: stays current', ok: s.tree === '2023/day-e' && s.path === '2023/day-e' && s.headTop['2023/day-e'] === 0, detail: JSON.stringify({ tree: s.tree, path: s.path, top: s.headTop }) })
    // The user scrolls up: then the screen leads again.
    await p.wheel(-120, 6)
    await sleep(800)
    s = await p.state()
    out.push({ name: 'mouse 1: after the user scrolls, the folder at the top becomes current', ok: s.tree === `2023/${s.sticky}` && s.tree !== '2023/day-e', detail: JSON.stringify({ tree: s.tree, sticky: s.sticky }) })
    return out
  },

  // 2. Short folders at the very end: their thumbnails are made; one clicked in
  //    the folder list stays selected.
  async end(p) {
    const out = []
    await sleep(500)
    for (let k = 0; k < 60; k++) {
      await p.wheel(200, 1, 40)
      const s = await p.state()
      if (s.heads.includes('2023/day-j') && s.headTop['2023/day-j'] < 700) break
    }
    await p.wheel(400, 5, 60)
    await sleep(2500)
    let s = await p.state()
    const sp = (d) => s.spinning[d] || [0, 0]
    out.push({ name: 'mouse 2: short folders at the end get their thumbnails', ok: sp('day-i')[1] === 3 && sp('day-j')[1] === 3 && sp('day-i')[0] === 0 && sp('day-j')[0] === 0, detail: JSON.stringify(s.spinning) })
    await p.click(await p.ev('__rv.treeAt("2023/day-j")'))
    await sleep(3000)
    s = await p.state()
    out.push({ name: 'mouse 2: last folder clicked in the folder list stays selected', ok: s.tree === '2023/day-j' && s.path === '2023/day-j', detail: JSON.stringify({ tree: s.tree, path: s.path }) })
    return out
  },

  // 3, 4. The next folder below on screen: its visible photos get thumbnails;
  //       a double click on one of them opens the large view.
  async edge(p) {
    const out = []
    await sleep(800)
    await p.wheel(150, 1)
    await sleep(300)
    await p.click(await p.ev('__rv.at("day-a-p011.jpg")'))
    await sleep(2500)
    let s = await p.state()
    const b = s.spinning['day-b'] || [0, 0]
    out.push({ name: 'mouse 3: the folder below on screen gets its thumbnails', ok: b[1] > 0 && b[0] === 0 && s.sel === '2023/day-a/day-a-p011.jpg', detail: JSON.stringify({ spinning: s.spinning, sel: s.sel }) })
    const made = await p.ev('__rv.made.filter((m) => m[0].includes("/day-b/")).length')
    out.push({ name: 'mouse 3: only the photos on screen of that folder were made', ok: made > 0 && made <= b[1], detail: `made ${made} of day-b, ${b[1]} on screen` })
    for (const gap of [80, 200, 400]) {
      if (gap !== 80) {
        await p.ev('document.getElementById("vw-close").click()')
        await p.click(await p.ev('__rv.at("day-a-p000.jpg")'))
        await sleep(800)
      }
      const pt = await p.ev('__rv.at("day-b-p001.jpg")')
      await p.click(pt, 2, gap)
      await sleep(900)
      s = await p.state()
      out.push({ name: `mouse 4: double click on a photo of the folder below opens it (${gap} ms between clicks)`, ok: s.viewer && s.vwName === 'day-b-p001.jpg', detail: JSON.stringify({ viewer: s.viewer, name: s.vwName, sel: s.sel, pt, hit: await p.ev(`document.elementFromPoint(${pt?.x}, ${pt?.y})?.className`) }) })
    }
    return out
  },

  // → pressed quickly on into the next folder: the last photo gets its real picture.
  async quick(p) {
    await sleep(500)
    const out = []
    const view = () => p.ev(`(() => { const i = document.querySelector('#vw-stage img'); return { name: document.getElementById('vw-name').textContent, sharp: !!i && i.complete && i.naturalWidth > 0, msg: document.querySelector('#vw-stage .pic-text')?.textContent ?? '' } })()`)
    /** what `get` gives once it is `good` (a picture may take a while on a busy machine; one refused never comes) */
    const settle = async (get, good) => {
      let v = await get()
      for (let k = 0; k < 80 && !good(v); k++) {
        await sleep(100)
        v = await get()
      }
      return v
    }
    const small = () => p.ev(`(() => { const i = [...document.querySelectorAll('#pv-box img')].at(-1); return { src: decodeURIComponent(i?.src ?? ''), ok: !!i && i.complete && i.naturalWidth > 0 } })()`)
    await p.click(await p.ev('__rv.at("a-p011.jpg")'), 2)
    await p.ev('__rv.viewerUp()')
    await sleep(400)
    for (const [n, keys, want] of [[2, 'ArrowRight', 'b-p001.jpg'], [3, 'ArrowLeft', 'a-p010.jpg']]) {
      for (let k = 0; k < n; k++) await p.key(keys)
      const v = await settle(view, (v) => v.name === want && v.sharp)
      out.push({ name: `mouse: large view, ${keys} x${n} quickly over the edge of a folder: the real picture`, ok: v.name === want && v.sharp && !v.msg, detail: JSON.stringify(v) })
    }
    await p.key('Escape')
    await sleep(300)
    for (let k = 0; k < 3; k++) await p.key('ArrowRight')
    const real = (v) => v.ok && v.src.includes('/img/view/') && v.src.includes('b-p001.jpg')
    const v = await settle(small, real)
    const s = await p.state()
    out.push({ name: 'mouse: arrow keys in the list quickly over the edge of a folder: the real picture in the preview', ok: s.sel === 'b/b-p001.jpg' && real(v), detail: JSON.stringify({ sel: s.sel, ...v }) })
    return out
  },
  // 5. Up into folders not in the cache: the screen goes through them, no jump.
  async up(p) {
    await sleep(800)
    const order = []
    for (const d of ['a', 'b', 'c', 'd']) {
      const n = d === 'd' ? 30 : 100
      for (let i = 0; i < n; i++) order.push(`2023/${d}/${d}-p${String(i).padStart(3, '0')}.jpg`)
    }
    const seen = []
    for (let k = 0; k < 400; k++) {
      await p.wheel(-100, 1, 60)
      const s = await p.state()
      if (s.top) seen.push(order.indexOf(s.top))
      if (s.scrollTop === 0 && s.sticky === 'a') break
    }
    let worst = 0
    let where = ''
    for (let k = 1; k < seen.length; k++) {
      const jump = seen[k - 1] - seen[k]
      if (jump > worst) {
        worst = jump
        where = `${order[seen[k - 1]]} -> ${order[seen[k]]}`
      }
    }
    const s = await p.state()
    return [
      { name: 'mouse 5: up into folders not read yet: no jump', ok: worst <= 24 && s.sticky === 'a', detail: `largest step ${worst} photos (${where}); end at ${s.top} sticky=${s.sticky}` },
    ]
  },

  // 6. On past the end of a year into the next year; only what is on the way is read.
  async year(p) {
    await sleep(600)
    let s
    let at = null
    for (let k = 0; k < 120; k++) {
      await p.wheel(200, 1, 50)
      s = await p.state()
      if (!at && s.heads.includes('2024/01-01')) at = { listed: s.listed, peeks: s.peeks }
      if (s.heads.includes('2024/01-02') && s.sticky === '01-02') break
    }
    await sleep(800)
    s = await p.state()
    const out = []
    out.push({ name: 'mouse 6: the last day of a year goes on into the next year', ok: !!at && s.heads.includes('2024/01-02') && s.tree === '2024/01-02', detail: JSON.stringify({ heads: s.heads, tree: s.tree }) })
    out.push({ name: 'mouse 6: on the way, only the next year was listed', ok: !!at && !at.listed.some((x) => x.startsWith('2025')) && !at.peeks.some((x) => x.startsWith('2025')), detail: JSON.stringify(at) })
    return out
  },
  async yearup(p) {
    await sleep(600)
    let s
    for (let k = 0; k < 120; k++) {
      await p.wheel(-200, 1, 50)
      s = await p.state()
      if (s.heads.includes('2023/12-30') && s.scrollTop === 0) break
    }
    await sleep(800)
    s = await p.state()
    return [{ name: 'mouse 6: back from the first day of a year into the year before', ok: s.heads.includes('2023/12-31') && s.heads.includes('2023/12-30') && s.tree === '2023/12-30', detail: JSON.stringify({ heads: s.heads, tree: s.tree, top: s.scrollTop }) }]
  },
}


// Re-review cases.
const sleepUntil = async (p, cond, ms = 4000) => {
  for (let t = 0; t < ms; t += 100) {
    if (await cond()) return true
    await sleep(100)
  }
  return false
}
Object.assign(cases, {
  // 1. The very last folder, not in the cache, opened: the folder before is added
  //    without the user touching anything (scroll bars shown only while scrolling).
  async lastnew(p) {
    await sleep(2000)
    let s = await p.state()
    const added = s.heads.includes('2023/day-a') && s.headTop['2023/day-b'] === 0 && s.scrollTop > 0
    await p.wheel(-200, 4)
    await sleep(500)
    s = await p.state()
    return [{ name: 'mouse r1: last folder not in the cache opened: the folder before comes, up works', ok: added && (s.spinning['day-a'] || [0, 0])[1] > 0, detail: JSON.stringify({ added, heads: s.heads, top: s.scrollTop, spinning: s.spinning }) }]
  },

  // 2. The order of the folder list opened; folders without photos passed over;
  //    each folder read once; the same order back up.
  async order(p) {
    await sleep(800)
    const seen = []
    const merge = (heads) => {
      for (const h of heads) if (!seen.includes(h)) seen.push(h)
    }
    let marked = false
    for (let k = 0; k < 300; k++) {
      await p.wheel(300, 1, 60)
      const s = await p.state()
      merge(s.heads)
      marked ||= s.seekMark
      if (s.heads.includes('zz-last') && s.sticky === 'zz-last') break
    }
    await sleep(500)
    let s = await p.state()
    merge(s.heads)
    const down = seen.slice(seen.indexOf('2023/day-a'))
    const want = ['2023/day-a', '2023-trip', '2024', '2024/day-b', '2024/day-c', 'deep/a/b/c', 'zz-last']
    const reads = await p.ev('__rv.diskReads')
    const twice = reads.filter((x, i) => reads.indexOf(x) !== i)
    const out = [
      { name: 'mouse r2: order of the folder list opened (photos in a year, a photo folder next to the years, deep folders)', ok: JSON.stringify(down) === JSON.stringify(want), detail: down.join(' > ') },
      { name: 'mouse r2: 100 folders without photos passed over, each read once, "looking" mark shown', ok: twice.length === 0 && reads.length <= 112 && reads.filter((x) => x.startsWith('empty-')).length === 100 && marked, detail: `reads ${reads.length}, twice ${twice}, mark ${marked}` },
    ]
    const before = reads.length
    const up = []
    for (let k = 0; k < 300; k++) {
      await p.wheel(-300, 1, 60)
      s = await p.state()
      for (const h of [...s.heads].reverse()) if (!up.includes(h)) up.push(h)
      if (s.scrollTop === 0 && s.heads[0] === '2023/day-a') break
    }
    const back = up.slice(up.indexOf('zz-last'))
    const after = (await p.ev('__rv.diskReads')).length
    out.push({ name: 'mouse r2: back up: the same order the other way, nothing read again', ok: JSON.stringify(back.slice(0, want.length)) === JSON.stringify([...want].reverse()) && after - before <= 2, detail: `${back.join(' < ')} | new reads ${after - before}` })
    return out
  },
  async away(p) {
    await sleep(800)
    const s0 = await p.state()
    // At the end: folders are read a few at a time.
    for (let k = 0; k < 40; k++) await p.wheel(400, 1, 30)
    const s1a = await p.state()
    await sleep(1300)
    const s1 = await p.state()
    // Away from the end: the reading stops.
    for (let k = 0; k < 40; k++) await p.wheel(-400, 1, 30)
    await sleep(600)
    const s2 = await p.state()
    await sleep(1500)
    const s3 = await p.state()
    return [{ name: 'mouse r2: reading only while at the end, a few at a time; stops when the screen leaves', ok: s0.disk <= 2 && s1.disk > s1a.disk && s1.disk - s1a.disk <= 12 && s1.seekMark && s3.disk - s2.disk === 0, detail: `reads: start ${s0.disk}, at the end ${s1a.disk} -> 1.3 s later ${s1.disk} (4 at a time, 100 ms each; mark ${s1.seekMark}), left ${s2.disk}, 1.5 s later ${s3.disk}` }]
  },

  // 3. A little down and back at once: the photos of the folder below on screen
  //    are still the ones asked for.
  async wiggle(p) {
    await sleep(1200)
    const pt = await p.ev('__rv.scrollerAt()')
    // (far enough that the photos on screen down there are others)
    await p.wheel(1600, 1, 0)
    // (back as soon as the screen down there is drawn)
    await sleepUntil(p, async () => (await p.state()).visibleNames.some((n) => n > '2023/day-b/day-b-p019'), 1000)
    await p.wheel(-1600, 1, 0)
    await sleep(1500)
    const s = await p.state()
    const extra = await p.ev('__rv.extra()')
    const missing = s.spinningNames.filter((n) => !extra.includes(n))
    return [{ name: 'mouse r3: down and back at once: the folder below on screen still gets its thumbnails', ok: s.spinningNames.length > 0 && missing.length === 0, detail: `spinning ${s.spinningNames.length}, not asked ${missing.length} (${pt.y})` }]
  },

  // 4. The room below the last folder: a folder opened there comes to the top, but
  //    the screen never goes past it, and the room does not keep growing.
  async tail(p) {
    await sleep(600)
    await p.click(await p.ev('__rv.treeAt("2023/day-j")'))
    await sleep(800)
    await p.wheel(400, 6)
    await sleep(500)
    let s = await p.state()
    const j = s.spinning['day-j'] || [0, 0]
    const first = { top: s.headTop['2023/day-j'], photos: j[1] }
    const gaps = []
    for (let k = 0; k < 4; k++) {
      await p.ev(`(() => { const z = document.getElementById('zoom'); z.value = String(${k % 2 ? 160 : 220}); z.dispatchEvent(new Event('input')) })()`)
      await sleep(300)
      await p.wheel(400, 4)
      await sleep(400)
      s = await p.state()
      gaps.push(Math.round(s.scrollHeight - s.lastBottom))
    }
    return [{ name: 'mouse r4: room below the last folder: its photos stay on screen, the room does not grow', ok: first.top >= -2 && first.photos === 3 && gaps.every((g) => g <= s.clientHeight) && gaps[3] <= gaps[1] + 2, detail: JSON.stringify({ first, gaps, h: s.clientHeight }) }]
  },

  // 5. Videos of the folder below on screen get their frame.
  async video(p) {
    await sleep(2500)
    const made = await p.ev('__rv.made.filter((m) => m[0].endsWith(".mov")).length')
    const s = await p.state()
    const vis = s.visibleNames.filter((n) => n.endsWith('.mov')).length
    return [{ name: 'mouse r5: videos of the folder below on screen get their frame', ok: vis > 0 && made >= vis, detail: `on screen ${vis}, made ${made}` }]
  },

  // 3rd review: a folder that could not be read is shown as such (not passed over
  // as "no photos"), is not read again and again, and once the drive is back, ↻
  // (or scrolling back to it) brings it in, in the order.
  async lost1(p) {
    const out = []
    await sleep(600)
    let s = await toBottom(p)
    await sleep(3000) // (staying at the end while it cannot be read)
    s = await p.state()
    const bad = await p.ev('__rv.unreadable()')
    const tries = (await p.ev('__rv.failedReads')).filter((x) => x === '2023/day-b').length
    out.push({ name: 'mouse u1: a folder that cannot be read: shown under its heading as such, not passed over, not read again and again', ok: s.heads[s.heads.length - 1] === '2023/day-b' && !s.heads.includes('2023/day-c') && bad.includes('2023/day-b') && tries === 1, detail: JSON.stringify({ heads: s.heads, bad, tries }) })
    await p.ev('__rv.setOffline(null)')
    await p.click(await p.ev('__rv.btnAt("reload")'))
    await sleep(600)
    const seen = await headsDown(p)
    out.push({ name: 'mouse u1: drive back, ↻: the folder comes in the order with its photos', ok: JSON.stringify(seen) === JSON.stringify(['2023/day-a', '2023/day-b', '2023/day-c', '2024/day-d']) && !(await p.ev('__rv.unreadable()')).length, detail: seen.join(' > ') })
    return out
  },
  async lostyear(p) {
    const out = []
    await sleep(600)
    let s = await toBottom(p)
    await sleep(1500)
    s = await p.state()
    const bad = await p.ev('__rv.unreadable()')
    out.push({ name: 'mouse u2: a year folder that cannot be read: shown as such at the end of the list', ok: s.heads[s.heads.length - 1] === '2024' && bad.includes('2024'), detail: JSON.stringify({ heads: s.heads, bad }) })
    // The drive back: scrolled away and back to it, it is read again.
    await p.ev('__rv.setOffline(null)')
    await p.wheel(-400, 8, 60)
    await sleep(2200)
    await headsDown(p)
    // (its heading may show for a moment as it comes back on screen, before it is read)
    s = await toBottom(p)
    out.push({ name: 'mouse u2: drive back, scrolled back to it: its date folders follow in the order', ok: JSON.stringify(s.heads.slice(-3)) === JSON.stringify(['2023/day-c', '2024/day-d', '2024/day-e']) && !s.heads.includes('2024') && !(await p.ev('__rv.unreadable()')).length, detail: s.heads.join(' > ') })
    return out
  },
  async lostup(p) {
    const out = []
    await sleep(600)
    for (let k = 0; k < 20; k++) await p.wheel(-400, 1, 80)
    await sleep(1500)
    let s = await p.state()
    const bad = await p.ev('__rv.unreadable()')
    out.push({ name: 'mouse u6: a folder above that cannot be read: shown as such at the top', ok: bad.length === 1 && s.heads[0] === bad[0], detail: JSON.stringify({ heads: s.heads, bad }) })
    // The drive back: down and up again to it.
    await p.ev('__rv.setOffline(null)')
    await p.wheel(800, 6, 60)
    await sleep(2200)
    for (let k = 0; k < 30; k++) await p.wheel(-400, 1, 100)
    await sleep(1500)
    for (let k = 0; k < 30; k++) await p.wheel(-400, 1, 100)
    s = await p.state()
    out.push({ name: 'mouse u6: drive back, scrolled back up to it: the folders above follow in the order', ok: JSON.stringify(s.heads.slice(0, 3)) === JSON.stringify(['2023/day-a', '2023/day-b', '2024/day-c']) && !(await p.ev('__rv.unreadable()')).length, detail: s.heads.join(' > ') })
    return out
  },
  async lostall(p) {
    const out = []
    await sleep(1500)
    let s = await toBottom(p)
    await sleep(2000)
    s = await p.state()
    const bad = await p.ev('__rv.unreadable()')
    const fails = await p.ev('__rv.failedReads')
    out.push({ name: 'mouse u3: app opened with the drive gone: the folders around shown as not read, tried once', ok: bad.length >= 1 && fails.length <= 3, detail: JSON.stringify({ heads: s.heads, bad, fails }) })
    await p.ev('__rv.setOffline(null)')
    await p.click(await p.ev('__rv.btnAt("reload")'))
    await sleep(800)
    await p.wheel(-400, 10, 60)
    await sleep(800)
    await p.wheel(-400, 10, 60)
    await sleep(500)
    const seen = await headsDown(p)
    out.push({ name: 'mouse u3: drive back, ↻: the list goes on above and below, in the order', ok: JSON.stringify(seen) === JSON.stringify(['2023/day-a', '2023/day-b', '2023/day-c', '2024/day-d']), detail: seen.join(' > ') })
    return out
  },
  // Going up while the search below goes on (100 folders without photos below).
  async lastup(p) {
    await sleep(2500)
    const s = await p.state()
    return [{ name: 'mouse u4: the folder above comes while a long search below goes on', ok: s.heads.includes('2023/day-a'), detail: JSON.stringify({ heads: s.heads, disk: s.disk }) }]
  },
  // A folder whose listing never comes back: another folder opened still goes on.
  async hang(p) {
    await sleep(1000)
    await p.click(await p.ev('__rv.treeAt("c")'))
    await sleep(1000)
    const seen = await headsDown(p)
    return [{ name: 'mouse u5: a listing that never comes back does not hold up another folder opened', ok: seen.includes('c/day-3') && seen.includes('c/day-4'), detail: seen.join(' > ') }]
  },
})
Object.assign(cases, dateCases, fileCases, pictureCases, rawCases, albumCases)
const flagsFor = { lastnew: ['--hide-scrollbars'], wiggle: ['--disable-smooth-scrolling'] }

/** Cases timed against the app's own short waits: run on their own, after the
 * others (a busy machine draws frames late and hides what they look for). */
export const alone = ['wiggle', 'pics', 'picslow', 'picwho', 'picopen', 'picdel']

/** which: 'parallel' (all but `alone`, at the same time) or 'alone' (those, one by one) */
export async function runMouse(chrome, port, profileBase, which = 'parallel') {
  const run = async ([k, f]) => {
      let p
      try {
        p = await openPage(chrome, `${profileBase}-mouse-${k}`, `http://127.0.0.1:${port}/?review=${k}`, flagsFor[k])
        return await f(p)
      } catch (e) {
        return [{ name: `mouse ${k}`, ok: false, detail: String(e?.stack ?? e) }]
      } finally {
        p?.close()
      }
  }
  // MOUSE_ONLY=case,case: just those (while working on them)
  const only = process.env.MOUSE_ONLY?.split(',')
  const list = Object.entries(cases).filter(([k]) => alone.includes(k) === (which === 'alone') && (!only || only.includes(k)))
  if (which === 'parallel') {
    // Not more browsers at once than the computer can feed (each has several processes):
    // on a small one the pictures came too late for the checks.
    const done = []
    let next = 0
    const worker = async () => {
      for (let k = next++; k < list.length; k = next++) done[k] = await run(list[k])
    }
    await Promise.all(Array.from({ length: Math.max(4, availableParallelism()) }, worker))
    return done.flat()
  }
  const out = []
  for (const c of list) out.push(...(await run(c)))
  return out
}
