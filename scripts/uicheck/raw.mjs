// UI checks with real mouse input: camera RAW files shown, hidden, and beside a JPEG of
// the same name when it is moved or deleted. Run by mouse.mjs (stand-in: review.js).
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
const j = JSON.stringify
const base = (n) => n.split('/').pop()
const isRaw = (n) => n.endsWith('.CR3')
const at = (p, rel) => p.ev(`__rv.at(${j(rel.split('/').pop())})`)
const y = (p, rel) => p.ev(`__rv.yOf(${j(rel)})`)
const ran = (p) => p.ev('__rv.ran()')
const ask = (p) => p.ev('__rv.ask()')
const toggle = async (p) => {
  await p.click(await p.ev('__rv.btnAt("raw")'))
  await sleep(300)
}
async function press(p) {
  for (let k = 0; k < 100 && (await p.ev('document.getElementById("ask").classList.contains("wait")')); k++) await sleep(50)
  await p.click(await p.ev('__rv.btnAt("ask-ok")'))
  await sleep(300)
}
const tick = async (p) => {
  await p.click(await p.ev('__rv.btnAt("ask-tick")'))
  await sleep(50)
}
/** Photos of `dir` on screen that are JPEGs with a RAW file beside them. */
const paired = (s) => s.visibleNames.filter((n) => !isRaw(n) && s.visibleNames.includes(n.replace('.jpg', '.CR3')))

export const rawCases = {
  async raw(p) {
    const out = []
    const check = (name, ok, detail) => out.push({ name: `raw: ${name}`, ok: !!ok, detail: typeof detail === 'string' ? detail : j(detail) })
    await sleep(700)
    let s = await p.state()
    await p.shot('raw-shown')
    const badges = await p.ev(`[...document.querySelectorAll('.tile')].map((e) => [e.dataset.path?.endsWith('.CR3') ?? false, e.querySelector('.rawbadge')?.textContent ?? null])`)
    check('shown at first; RAW files have a mark, the others none', s.visibleNames.some(isRaw) && badges.every(([r, b]) => (r ? b === 'RAW' : b === null)) && (await p.ev('__rv.count("c")')) === '80枚', { n: badges.length, count: await p.ev('__rv.count("c")') })
    const plain = await p.ev(`[...document.querySelectorAll('.tile')].find((e) => e.dataset.path?.endsWith('c-p006.CR3'))?.textContent`)
    check('one that cannot be opened is still there, with its format', plain?.includes('CR3') && plain.includes('RAW'), plain)

    // Scrolled into the middle, a RAW file selected: hidden.
    await p.wheel(300, 2, 80)
    await sleep(300)
    s = await p.state()
    const [raw, near] = [s.visibleNames.filter(isRaw)[1], paired(s)[1]]
    await p.click(await at(p, raw))
    await sleep(150)
    const selected = (await p.state()).sel
    const topBefore = s.visibleNames.find((n) => !isRaw(n))
    const y0 = await y(p, topBefore)
    await toggle(p)
    s = await p.state()
    await p.shot('raw-hidden')
    const y1 = await y(p, topBefore)
    check('hidden: none left on screen, and the count says how many', !s.visibleNames.some(isRaw) && (await p.ev('__rv.count("c")')) === '60枚' && (await p.ev(`[...document.querySelectorAll('.sec-head')].find((e) => e.dataset.folder === '/lib/c').textContent`)).includes('RAW 20枚は非表示'), { count: await p.ev('__rv.count("c")'), vis: s.visibleNames.slice(0, 6) })
    check('...the photos looked at stay about where they were', y1 !== null && Math.abs(y1 - y0) < 260, { topBefore, y0, y1 })
    check('...a RAW file that was selected is not any more', selected === raw && s.sel === null, { selected, sel: s.sel })
    check('...and it is remembered', (await p.ev('localStorage.getItem("raw")')) === 'hide', '')
    await p.key('Delete')
    await p.key('Enter')
    await sleep(200)
    check('...no key reaches it', (await ask(p)) === null && !(await ran(p)).length && !(await p.state()).viewer, '')

    // The arrows go over the photos that are there.
    await p.click(await at(p, near))
    const seen = []
    for (let k = 0; k < 6; k++) {
      await p.key('ArrowRight')
      await sleep(60)
      seen.push((await p.state()).sel)
    }
    const n0 = Number(near.match(/p(\d+)/)[1])
    check('hidden: the arrows go from JPEG to JPEG', j(seen) === j([1, 2, 3, 4, 5, 6].map((k) => `c/c-p${String(n0 + k).padStart(3, '0')}.jpg`)), seen)

    // A JPEG selected stays so, RAW files shown again.
    const sel = (await p.state()).sel
    await toggle(p)
    s = await p.state()
    check('shown again: the JPEG selected stays, all are counted', s.sel === sel && s.visibleNames.some(isRaw) && (await p.ev('__rv.count("c")')) === '80枚', { sel: s.sel })
    const next = []
    await p.click(await at(p, paired(s)[0].replace('.jpg', '.CR3')))
    for (let k = 0; k < 2; k++) {
      next.push((await p.state()).sel)
      await p.key('ArrowRight')
      await sleep(60)
    }
    check('...the RAW file and the JPEG are two photos for the arrows', j(next) === j([paired(s)[0].replace('.jpg', '.CR3'), paired(s)[0]]), next)

    // A folder with nothing but RAW files.
    await p.click(await p.ev('__rv.treeAt("b-raw")'))
    await sleep(500)
    const full = await p.ev('__rv.count("b-raw")')
    await toggle(p)
    s = await p.state()
    const note = await p.ev(`[...document.querySelectorAll('.sec-note')].find((e) => e.dataset.folder === '/lib/b-raw')?.textContent ?? null`)
    check('a folder with only RAW files, hidden: says so instead of "no photos"', full === '6枚' && note?.includes('RAW 6枚を隠しています'), { full, note })
    await p.click(await p.ev('__rv.treeAt("a")'))
    await sleep(500)
    for (let k = 0; k < 14; k++) await p.wheel(500, 1, 60)
    await sleep(400)
    s = await p.state()
    const without = s.heads
    check('hidden: going down passes over that folder', without.includes('c') && !without.includes('b-raw'), without)
    await toggle(p)
    await sleep(300)
    const heads = await p.ev(`(async () => { const sc = document.getElementById('scroller'); const seen = new Set(); for (let y = 0; y <= sc.scrollHeight; y += 300) { sc.scrollTop = y; await new Promise((r) => setTimeout(r, 40)); document.querySelectorAll('.sec-head').forEach((e) => seen.add(e.dataset.folder.slice(5))) } return [...seen] })()`)
    check('...and shown again it is back between the two', heads.includes('b-raw'), heads)
    return out
  },

  // By day: the headings count what is there.
  async rawday(p) {
    const out = []
    await sleep(900)
    const heads = () => p.ev(`[...document.querySelectorAll('.sec-head')].filter((e) => e.dataset.folder === '/lib/c').map((e) => [e.querySelector('.nm').textContent, e.querySelector('.n')?.textContent])`)
    const all = await heads()
    await toggle(p)
    const less = await heads()
    const s = await p.state()
    const sum = async () => p.ev(`(async () => { const sc = document.getElementById('scroller'); const n = {}; for (let y = 0; y <= sc.scrollHeight; y += 200) { sc.scrollTop = y; await new Promise((r) => setTimeout(r, 40)); for (const e of document.querySelectorAll('.sec-head')) if (e.dataset.folder === '/lib/c') n[e.querySelector('.nm').textContent] = parseInt(e.querySelector('.n').textContent) } return Object.values(n).reduce((a, b) => a + b, 0) })()`)
    const hidden = await sum()
    await toggle(p)
    const shown = await sum()
    out.push({ name: 'raw: by day: the headings count only what is shown, together 60 and 80', ok: all.length > 0 && j(all) !== j(less) && !s.visibleNames.some(isRaw) && hidden === 60 && shown === 80, detail: j({ all, less, hidden, shown }) })
    return out
  },

  // Started with RAW files hidden, thumbnails still to be made.
  async rawoff(p) {
    const out = []
    await sleep(1500)
    const order = await p.ev(`__rv.calls.map((x) => x[0]).filter((x) => x === 'set_raw' || x === 'open_folder').slice(0, 2)`)
    let made = await p.ev('__rv.made.map((x) => x[0])')
    const s = await p.state()
    out.push({ name: 'raw: hidden from the last time: told before the folder is opened, no thumbnail made for them', ok: order[0] === 'set_raw' && made.length === 60 && !made.some(isRaw) && !s.visibleNames.some(isRaw) && (await p.ev('document.getElementById("raw").textContent')).includes('非表示'), detail: j({ order, made: made.length }) })
    await toggle(p)
    await sleep(1200)
    made = await p.ev('__rv.made.map((x) => x[0])')
    const t = await p.state()
    out.push({ name: 'raw: shown now: they are made', ok: made.filter((x) => isRaw(x) && x.startsWith('/lib/c/')).length === 20 && t.visibleNames.some(isRaw) && !t.spinningNames.length, detail: j({ made: made.filter(isRaw).length, spin: t.spinningNames }) })
    return out
  },

  // Moving and deleting with a RAW file of the same name beside.
  async rawbin(p) {
    const out = []
    const check = (name, ok, detail) => out.push({ name: `raw: ${name}`, ok: !!ok, detail: typeof detail === 'string' ? detail : j(detail) })
    await sleep(700)
    const rawOf = (n) => n.replace('.jpg', '.CR3')
    const d = await p.ev('__rv.treeAt("d")')
    let s = await p.state()
    const carry = async (n) => {
      await p.drag(await at(p, n), d)
      await p.drop(d)
      await sleep(250)
    }
    // 1: not ticked
    let n = paired(s)[0]
    await carry(n)
    let q = await ask(p)
    await p.shot('raw-ask')
    check('moving a JPEG: its RAW file is named, and is not ticked', q?.choice && !q.choice.on && !q.choice.off && q.choice.text.includes(base(rawOf(n))) && j(q.files) === j([base(n)]), q)
    await press(p)
    check('...not ticked: only the JPEG moves', j((await ran(p)).at(-1)) === j(['move', [base(n)], 'd']) && (await y(p, rawOf(n))) !== null, (await ran(p)).at(-1))
    // 2: ticked with the mouse
    n = paired(await p.state())[0]
    await carry(n)
    await tick(p)
    q = await ask(p)
    check('ticked: the RAW file is in the list of what moves', q.choice.on && q.files.length === 2 && q.files[1].includes(base(rawOf(n))), q)
    await press(p)
    check('...both move', j((await ran(p)).at(-1)) === j(['move', [base(n), base(rawOf(n))], 'd']) && (await y(p, rawOf(n))) === null, (await ran(p)).at(-1))
    // 3: the next question starts without the tick; with the keyboard
    n = paired(await p.state())[0]
    await carry(n)
    q = await ask(p)
    check('the next question is not ticked', q.choice && !q.choice.on, q)
    for (let k = 0; k < 4 && (await ask(p)).focus !== 'ask-tick'; k++) await p.key('Tab')
    await p.hold(' ', 0)
    q = await ask(p)
    check('the tick can be reached and set with the keyboard', q?.focus === 'ask-tick' && q.choice.on, q)
    const before = (await ran(p)).length
    await p.key('Escape')
    await sleep(150)
    check('...Esc: nothing is done', (await ask(p)) === null && (await ran(p)).length === before, '')
    // 4: the RAW file's name is taken there
    await p.ev(`__rv.take(${j(`d/${base(rawOf(n))}`)})`)
    await carry(n)
    await tick(p)
    q = await ask(p)
    check('its name is taken at the destination: said, and it cannot be ticked', q.choice.off && !q.choice.on && q.choice.note.includes('同じ名前'), q)
    await press(p)
    check('...the JPEG alone moves', j((await ran(p)).at(-1)) === j(['move', [base(n)], 'd']), (await ran(p)).at(-1))
    // 5: a RAW file itself; the JPEG stays
    s = await p.state()
    n = rawOf(paired(s)[0])
    await carry(n)
    q = await ask(p)
    check('moving a RAW file: itself only, no tick', q && !q.choice && j(q.files) === j([base(n)]), q)
    await p.key('Escape')
    await sleep(150)
    // 6: RAW files hidden: still told
    await toggle(p)
    s = await p.state()
    n = null
    for (const x of s.visibleNames) if (await p.ev(`__rv.has(${j(rawOf(x))})`)) { n = x; break }
    const del = async () => {
      await p.rightClick(await at(p, n))
      await p.click(await p.ev('__rv.menuAt("削除")'))
      await sleep(250)
    }
    await del()
    q = await ask(p)
    check('deleting a JPEG while RAW files are hidden: the RAW file is named, not ticked', q?.choice && !q.choice.on && q.choice.text.includes(base(rawOf(n))), q)
    await tick(p)
    await press(p)
    // (the trash refuses: the question about deleting for good starts afresh)
    q = await ask(p)
    check('the trash refuses: the tick is asked for again', q?.forever && q.choice && !q.choice.on, q)
    await press(p)
    check('...not ticked: the RAW file stays', j((await ran(p)).at(-1)) === j(['forever', [base(n)], null]) && (await p.ev(`__rv.has(${j(rawOf(n))})`)), (await ran(p)).at(-1))
    return out
  },

  // The trash takes the JPEG and refuses only the RAW file ticked with it.
  async rawbinraw(p) {
    const out = []
    const check = (name, ok, detail) => out.push({ name: `raw: ${name}`, ok: !!ok, detail: j(detail) })
    await sleep(700)
    const n = paired(await p.state())[1]
    const raw = n.replace('.jpg', '.CR3')
    const del = async (x) => {
      await p.rightClick(await at(p, x))
      await p.click(await p.ev('__rv.menuAt("削除")'))
      await sleep(250)
    }
    await del(n)
    await tick(p)
    await press(p)
    let q = await ask(p)
    const t = await p.ev('__rv.toast()')
    check('only the RAW file refused by the trash: no question about deleting the JPEG for good', q === null && !(await ran(p)).some((x) => x[0] === 'forever'), q)
    check('...the JPEG is in the trash, the RAW file stays, and both are said', !(await p.ev(`__rv.has(${j(n)})`)) && (await p.ev(`__rv.has(${j(raw)})`)) && t?.includes(`「${base(n)}」はゴミ箱に入れました`) && t.includes(`「${base(raw)}」は残っています`) && !t.includes('完全に'), t)
    await del((await p.state()).visibleNames.filter((x) => !isRaw(x))[2])
    q = await ask(p)
    check('...the next JPEG: the trash, as always', q && !q.forever && q.ok === 'ゴミ箱に入れる', q)
    return out
  },
}
