// UI checks with real mouse input: headings by month and day, and videos without a
// picture. The cases (what the stand-in backend holds) are in review.js; run by mouse.mjs.
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
const dayOf = (t) => t.slice(0, 10)
const title = (d, by = 'day') => {
  const [y, m, n] = d.split('-').map(Number)
  if (by === 'month') return `${y}年${m}月`
  return `${y}年${m}月${n}日（${'日月火水木金土'[new Date(Date.UTC(y, m - 1, n)).getUTCDay()]}）`
}
/** On screen: every row of photos stands under the heading of its own date and folder. */
async function wrongRows(p, by = 'day') {
  const rows = await p.ev('__rv.rows()')
  const bad = []
  // (The heading stuck on top is that of the first rows, also when its own place is far above.)
  let head = { ...(await p.ev('(() => { const s = document.getElementById("sticky"); return { head: s.querySelector(".nm").textContent, folder: s.title.slice("/lib/".length) } })()')) }
  const top = head
  let checked = 0
  for (const r of rows) {
    if (r.y < 0) continue
    if (r.head) head = r
    else {
      for (const f of r.photos) {
        checked++
        const t = await p.ev(`__rv.takenOf(${JSON.stringify(f)})`)
        if (head.head !== title(dayOf(t), by) || !f.startsWith(head.folder + '/')) bad.push(`${f} (${dayOf(t)}) under ${head.head} / ${head.folder}`)
      }
    }
  }
  return { bad, checked, heads: [top, ...rows.filter((r) => r.head && r.y > 0)].map((r) => `${r.head} ${r.folder}`) }
}

async function shortLast(p, what, days3, unknown) {
  await sleep(500)
  await p.wheel(900, 6, 100)
  await sleep(2500)
  const s = await p.state()
  const heads = await p.ev('[...document.querySelectorAll(".sec-head")].filter((e) => e.dataset.folder === "/lib/b").map((e) => e.textContent)')
  const asked = await p.ev('__rv.calls.filter((c) => c[0] === "fill_dates").map((c) => c[1].path)')
  const days = heads.filter((h) => h.startsWith('2024年1月')).length
  return { name: `dates: a short last folder, never the current one: ${what}`, ok: s.path === 'a' && asked.join() === '/lib/b' && !heads.some((h) => h.includes('読んでいます')) && days === days3 && heads.some((h) => h.includes('分からない')) === unknown, detail: JSON.stringify({ path: s.path, asked, heads }) }
}

async function toAndFro(p, what) {
  await sleep(500)
  const go = async (g) => {
    await p.click(await p.ev(`__rv.groupAt("${g}")`))
    await sleep(120)
    return p.state()
  }
  const bad = []
  for (let k = 0; k < 6; k++) {
    await p.wheel(k === 4 ? -900 : 530, 1, 350)
    const a = await p.state()
    // (the first row at least half in view below the heading)
    const top = (await p.ev('__rv.rows()')).find((r) => r.photos && r.y > -40).photos[0]
    for (const g of ['day', 'folder', 'day', 'month', 'folder']) {
      const s = await go(g)
      if (!s.visibleNames.includes(top)) bad.push(`${top} not on screen by ${g}`)
      if (g === 'folder' && Math.abs(s.scrollTop - a.scrollTop) > 1) bad.push(`${a.scrollTop} -> ${s.scrollTop}`)
    }
  }
  return { name: `dates: nothing selected, headings to and fro (${what}): the photo on top stays, no drift`, ok: !bad.length, detail: JSON.stringify(bad.slice(0, 5)) }
}

/** Where the first heading of a folder is on screen (0: at the top). */
const startOf = (p, dir) => p.ev(`Math.round(Math.min(...[...document.querySelectorAll('.sec-head')].filter((e) => e.dataset.folder === '/lib/${dir}').map((e) => e.getBoundingClientRect().top)) - document.getElementById('scroller').getBoundingClientRect().top)`)

export const dateCases = {
  async daymix(p) {
    const out = []
    await sleep(700)
    const mode = () => p.ev('[...document.querySelectorAll("#group button")].filter((b) => b.getAttribute("aria-pressed") === "true").map((b) => b.dataset.g).join()')
    const h0 = await p.ev('document.querySelector(".sec-head").getBoundingClientRect().height')
    out.push({ name: 'dates: folders at first, a big heading', ok: (await mode()) === 'folder' && h0 >= 44 && (await p.ev('parseFloat(getComputedStyle(document.querySelector(".sec-head")).fontSize)')) >= 18, detail: `${await mode()} ${h0}px` })
    await p.shot('folder')
    await p.click(await p.ev('__rv.groupAt("day")'))
    await sleep(400)
    let w = await wrongRows(p)
    out.push({ name: 'dates: by day: every row under the heading of its day', ok: !w.bad.length && w.checked > 20 && w.heads[0] === '2024年7月30日（火） trip' && w.heads[1] === '2024年7月31日（水） trip', detail: JSON.stringify(w) })
    out.push({ name: 'dates: the choice is remembered', ok: (await mode()) === 'day' && (await p.ev('localStorage.getItem("group")')) === 'day', detail: await mode() })
    await p.shot('day')
    // Arrow keys: in the order shown, on under the next heading.
    const firstDay = (await p.ev('__rv.rows()')).filter((r) => r.photos).map((r) => r.photos)
    await p.click(await p.ev(`__rv.at(${JSON.stringify(firstDay[0][0].split('/')[1])})`))
    for (let k = 0; k < 15; k++) await p.key('ArrowRight')
    await sleep(200)
    let s = await p.state()
    out.push({ name: 'dates: → on the last photo of a day: the first of the next day', ok: !!s.sel && dayOf(await p.ev(`__rv.takenOf(${JSON.stringify(s.sel)})`)) === '2024-07-31', detail: String(s.sel) })
    // The photo selected stays where it is when the headings change.
    // (Further down, with room above for it to stay.)
    for (let k = 0; k < 32; k++) await p.key('ArrowRight')
    await sleep(300)
    s = await p.state()
    const y0 = await p.ev(`__rv.yOf(${JSON.stringify(s.sel)})`)
    await p.click(await p.ev('__rv.groupAt("month")'))
    await sleep(400)
    const y1 = await p.ev(`__rv.yOf(${JSON.stringify(s.sel)})`)
    w = await wrongRows(p, 'month')
    out.push({ name: 'dates: by month: rows under their month, the photo selected did not move', ok: !w.bad.length && w.checked > 10 && y0 === y1, detail: JSON.stringify({ y0, y1, bad: w.bad.slice(0, 3), heads: w.heads }) })
    await p.shot('month')
    // On into the next folder: the same day again, under a heading with that folder.
    await p.click(await p.ev('__rv.groupAt("day")'))
    const seen = []
    for (let k = 0; k < 40; k++) {
      await p.wheel(200, 1, 50)
      w = await wrongRows(p)
      for (const h of w.heads) if (!seen.includes(h)) seen.push(h)
      if (w.bad.length) break
    }
    const i = seen.indexOf('2024年8月2日（金） trip')
    out.push({ name: 'dates: the same day in the next folder: a heading of its own', ok: !w.bad.length && i >= 0 && seen[i + 1] === '2024年8月2日（金） trip-2' && seen[i + 2] === '2024年8月3日（土） trip-3', detail: JSON.stringify({ bad: w.bad.slice(0, 3), seen }) })
    // Back to folders.
    await p.click(await p.ev('__rv.groupAt("folder")'))
    await sleep(300)
    s = await p.ev('__rv.rows()')
    out.push({ name: 'dates: back to folders', ok: s.filter((r) => r.head).every((r) => r.head === r.folder), detail: JSON.stringify(s.filter((r) => r.head)) })
    return out
  },

  // Dates that come while someone looks at the middle of a folder: nothing on
  // screen moves until all are known; then the photo looked at stays in its place.
  async daylate(p) {
    const out = []
    await p.wheel(300, 4, 40)
    await sleep(150)
    let s = await p.state()
    const watch = s.visibleNames[Math.floor(s.visibleNames.length / 2)]
    await p.click(await p.ev(`__rv.at(${JSON.stringify(watch.split('/')[1])})`))
    const y0 = await p.ev(`__rv.yOf(${JSON.stringify(watch)})`)
    const names0 = (await p.state()).visibleNames.join()
    const all0 = await p.ev('__rv.madeAll()')
    let moved = 0
    let shuffles = 0
    let before = names0
    await p.ev('__rv.start()')
    for (let k = 0; k < 120; k++) {
      await sleep(50)
      const y = await p.ev(`__rv.yOf(${JSON.stringify(watch)})`)
      if (y === null || Math.abs(y - y0) > 1) moved++
      const names = (await p.state()).visibleNames.join()
      if (names !== before) shuffles++
      before = names
      if (k > 40 && (await p.ev('__rv.madeAll()')) && names !== names0) break
    }
    await sleep(500)
    const w = await wrongRows(p)
    out.push({ name: 'dates: come while looking: the photo looked at never moves', ok: !all0 && moved === 0 && watch.startsWith('big/'), detail: JSON.stringify({ watch, y0, moved, all0 }) })
    out.push({ name: 'dates: ...the photos go under their days once, not one by one', ok: shuffles === 1 && !w.bad.length && w.checked > 10, detail: JSON.stringify({ shuffles, bad: w.bad.slice(0, 3), heads: w.heads }) })
    return out
  },

  async dayold(p) {
    await sleep(1600)
    const w = await wrongRows(p, 'month')
    const asked = await p.ev('__rv.calls.filter((c) => c[0] === "fill_dates").length')
    return [{ name: 'dates: thumbnails from before dates were kept: looked up, then by month', ok: asked === 1 && !w.bad.length && w.checked > 10 && w.heads[0] === '2024年1月 old', detail: JSON.stringify({ asked, bad: w.bad.slice(0, 3), heads: w.heads }) }]
  },

  // A last folder too short to reach the top of the screen: its dates are read too.
  async dayshort(p) {
    return [await shortLast(p, 'its dates are looked up', 1, false)]
  },
  async daybroken(p) {
    return [await shortLast(p, 'a photo without a date to be had does not keep it waiting', 1, true)]
  },

  // At the start of a folder, nothing touched: it stays at the start when the photos
  // go under their days (not with the first photo by name, wherever that goes).
  async dayopen(p) {
    await sleep(500)
    const a = await p.state()
    await p.ev('__rv.start()')
    for (let k = 0; k < 100 && !(await p.state()).sticky.includes('月'); k++) await sleep(100)
    await sleep(500)
    const b = await p.state()
    const y = await startOf(p, 'big')
    return [{ name: 'dates: folder opened by day, nothing touched: still at its start once the dates are known', ok: a.headTop.big === 0 && y === 0 && b.sticky === '2024年8月1日（木）' && b.top === 'big/big-p102.jpg', detail: JSON.stringify([y, a.scrollTop, b.scrollTop, a.sticky, b.sticky, b.top]) }]
  },
  async daypress(p) {
    await sleep(500)
    const a = await p.state()
    const seen = []
    for (const g of ['day', 'folder', 'month', 'day', 'folder']) {
      await p.click(await p.ev(`__rv.groupAt("${g}")`))
      await sleep(150)
      seen.push(await startOf(p, 'big'))
    }
    return [{ name: 'dates: headings changed at the start of a folder: still at its start', ok: a.headTop.big === 0 && seen.every((y) => y === 0), detail: JSON.stringify(seen) }]
  },

  // Nothing selected: the photo on top stays on screen, and back in the first order
  // the screen is where it was, however often the headings change.
  async dayback(p) {
    return [await toAndFro(p, 'days in the order of names')]
  },
  async dayvis(p) {
    const out = [await toAndFro(p, 'days mixed')]
    // The backend counts in the order of the folder, also by day.
    await p.click(await p.ev('__rv.groupAt("day")'))
    await p.wheel(500, 2, 60)
    await sleep(500)
    const r = await p.ev(`(() => {
      const box = document.getElementById('scroller').getBoundingClientRect()
      const n = [...document.querySelectorAll('.tile')].filter((e) => { const b = e.getBoundingClientRect(); return b.bottom > box.top && b.top < box.bottom }).map((e) => Number(/p(\\d+)/.exec(e.dataset.path)[1]))
      const c = __rv.calls.filter((c) => c[0] === 'set_visible').at(-1)[1]
      return { want: [Math.min(...n), Math.max(...n)], told: [c.first, c.last] }
    })()`)
    out.push({ name: 'dates: by day: the backend is told the photos on screen by their place in the folder', ok: r.want[1] - r.want[0] > 60 && Math.abs(r.want[0] - r.told[0]) <= 10 && Math.abs(r.want[1] - r.told[1]) <= 10, detail: JSON.stringify(r) })
    return out
  },

  // Down through many folders and back up: always on to the next photos, no jump.
  async daychain(p) {
    await sleep(500)
    const order = []
    for (let k = 0; k < 8; k++) {
      const l = Array.from({ length: 70 }, (_, i) => [1 + ((i * 3) % 6), i]).sort((a, b) => a[0] - b[0] || a[1] - b[1])
      for (const [, i] of l) order.push(`f${k}/f${k}-p${String(i).padStart(3, '0')}.jpg`)
    }
    const run = async (dy, end) => {
      let last = null
      let worst = 0
      let wrong = 0
      let bad = []
      for (let k = 0; k < 160; k++) {
        await p.wheel(dy, 1, 45)
        const s = await p.state()
        const at = order.indexOf(s.top)
        if (last !== null) {
          worst = Math.max(worst, Math.abs(at - last))
          if ((at - last) * dy < 0) wrong++
        }
        last = at
        if (k % 20 === 0) bad = bad.concat((await wrongRows(p)).bad)
        if (end(s)) break
      }
      return { worst, wrong, last, bad: bad.slice(0, 3) }
    }
    const down = await run(400, (s) => s.sticky.includes('2024年8月') )
    const reads = await p.ev('__rv.calls.filter((c) => c[0] === "open_folder").length')
    const up = await run(-400, (s) => s.scrollTop === 0 && s.sticky.includes('2024年1月'))
    return [
      { name: 'dates: by day down through 8 folders: no jump, every row under its day', ok: down.worst <= 40 && down.wrong === 0 && !down.bad.length && down.last > 480, detail: JSON.stringify({ down, reads }) },
      { name: 'dates: ...and back up', ok: up.worst <= 40 && up.wrong === 0 && !up.bad.length && up.last === 0, detail: JSON.stringify(up) },
    ]
  },

  async vids(p) {
    await sleep(400)
    const t = await p.ev('[...document.querySelectorAll(".tile")].map((e) => [e.querySelector(".vph")?.textContent ?? null, !!e.querySelector("img"), e.querySelector(".vbadge")?.textContent])')
    await p.shot('videos')
    return [{ name: 'videos without a picture: plainly videos, waiting or not', ok: JSON.stringify(t.map((x) => x[0])) === JSON.stringify(['▶動画（絵を準備中）', '▶動画（絵なし）', '▶動画（中身が空）', null]) && t[3][1] && t.every((x) => x[2]?.includes('▶')), detail: JSON.stringify(t) }]
  },
}
