// UI checks with real mouse input: photos dragged to a folder, deleted, put back.
// The stand-in drive is in review.js (no real file is touched). Run by mouse.mjs.
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
const j = JSON.stringify

/** Places on screen of the photos shown, without those that went. */
async function places(p, names) {
  const out = {}
  for (const n of names) out[n] = await p.ev(`__rv.yOf(${j(n)})`)
  return out
}
const at = (p, rel) => p.ev(`__rv.at(${j(rel.split('/').pop())})`)
/** Photos wholly on screen, in the order shown (those at the edges cannot be held). */
const whole = async (p) => (await p.ev('__rv.rows()')).filter((r) => r.photos && r.y > 50 && r.y < 540).flatMap((r) => r.photos)
const tree = (p, rel) => p.ev(`__rv.treeAt(${j(rel)})`)
const ran = (p) => p.ev('__rv.ran()')

export const fileCases = {
  async files(p) {
    const out = []
    await sleep(700)
    await p.wheel(250, 3, 60)
    await sleep(400)
    let s = await p.state()
    const row = (await p.ev('__rv.rows()')).filter((r) => r.photos && r.y > 60)
    // Held over a folder: only that one lights up; over its own, none.
    const one = s.visibleNames.find((n) => n.startsWith('c/') && !/p\d\d[05]\./.test(n) && row[1].photos.includes(n))
    const d = await tree(p, 'd')
    await p.drag(await at(p, one), d)
    const lit = [await p.ev('__rv.lit()'), await p.ev('__rv.ghost()')]
    await p.shot('drag')
    const own = await tree(p, 'c')
    await p.mouse('mouseMoved', own.x, own.y, { button: 'left', buttons: 1 })
    const litOwn = await p.ev('__rv.lit()')
    await p.drop(own)
    await sleep(150)
    out.push({ name: 'files: the folder under the photo lights up, not its own', ok: j(lit) === j([['d'], '「d」へ移動']) && !litOwn.length && (await p.ev('__rv.ask()')) === null && !(await ran(p)).length, detail: j({ lit, litOwn }) })
    // Esc while holding it.
    await p.drag(await at(p, one), d)
    await p.key('Escape')
    await p.drop(d)
    await sleep(150)
    out.push({ name: 'files: Esc while dragging: nothing', ok: (await p.ev('__rv.ask()')) === null && !(await p.ev('__rv.lit()')).length && (await p.ev('__rv.ghost()')) === null, detail: '' })

    // Dropped: asked first, with the name; "no" does nothing.
    await p.drag(await at(p, one), d)
    await p.drop(d)
    await sleep(200)
    let q = await p.ev('__rv.ask()')
    const before = (await ran(p)).length
    await p.key('Escape')
    await sleep(100)
    out.push({ name: 'files: asked before moving, with the file name; Esc: nothing moved', ok: q?.title.includes('「d」') && j(q.files) === j([one.slice(2)]) && before === 0 && !(await ran(p)).length && (await p.ev('__rv.ask()')) === null, detail: j(q) })

    // Moved: the photos before it do not move, the count and the other folder follow.
    s = await p.state()
    const ahead = s.visibleNames.filter((n) => n < one)
    const y0 = await places(p, ahead)
    const top0 = s.scrollTop
    await p.drag(await at(p, one), d)
    await p.drop(d)
    await sleep(200)
    await p.click(await p.ev('__rv.btnAt("ask-ok")'))
    await sleep(400)
    s = await p.state()
    out.push({
      name: 'files: moved: gone here, counted there, the view does not jump',
      ok: j(await ran(p)) === j([['move', [one.slice(2)], 'd']]) && (await p.ev(`__rv.yOf(${j(one)})`)) === null && ahead.length > 2 && j(await places(p, ahead)) === j(y0) && s.scrollTop === top0 && (await p.ev('__rv.toast()')).includes('「d」へ移動しました') && (await p.ev('__rv.inFolder("d")')) === 31,
      detail: j({ y0, now: await places(p, ahead), top0, top: s.scrollTop, toast: await p.ev('__rv.toast()') }),
    })
    // Undo, from the message.
    await p.shot('moved')
    await p.click(await p.ev('__rv.btnAt("toast-do")'))
    await sleep(400)
    s = await p.state()
    out.push({ name: 'files: undone: back in its place, the view does not jump', ok: s.visibleNames.includes(one) && j(await places(p, ahead)) === j(y0) && s.scrollTop === top0 && (await p.ev('__rv.inFolder("d")')) === 30, detail: j({ sel: s.sel, top: s.scrollTop }) })

    // A Live Photo, held by its video: both, and it says so. To the folder above.
    const mov = (await whole(p)).find((n) => n.startsWith('c/') && n.endsWith('.mov'))
    const first = s.visibleNames[0]
    const yf = await p.ev(`__rv.yOf(${j(first)})`)
    const a = await tree(p, 'a')
    await p.drag(await at(p, mov), a)
    await p.drop(a)
    await sleep(200)
    q = await p.ev('__rv.ask()')
    await p.shot('ask-live')
    await p.click(await p.ev('__rv.btnAt("ask-ok")'))
    await sleep(400)
    const pair = [mov.slice(2).replace('.mov', '.jpg'), mov.slice(2)]
    out.push({
      name: 'files: a Live Photo by its video: asked about both, both move (to a folder above, no jump)',
      ok: q.lines.includes('Live Photos') && q.lines.includes('2ファイル') && j(q.files) === j([`${pair[0]}（写真）`, `${pair[1]}（動画）`]) && j((await ran(p)).at(-1)) === j(['move', pair, 'a']) && (pair.includes(first.slice(2)) || (await p.ev(`__rv.yOf(${j(first)})`)) === yf),
      detail: j({ q, first, yf, now: await p.ev(`__rv.yOf(${j(first)})`) }),
    })

    // Into a folder without photos (passed over in the list): its heading comes in between.
    s = await p.state()
    const x = (await whole(p)).filter((n) => n.startsWith('c/') && !/p\d\d[05]\./.test(n)).at(-1)
    const b = await tree(p, 'b-empty')
    const y1 = await p.ev(`__rv.yOf(${j(s.visibleNames[0])})`)
    await p.drag(await at(p, x), b)
    await p.drop(b)
    await sleep(200)
    await p.click(await p.ev('__rv.btnAt("ask-ok")'))
    await sleep(500)
    const y2 = await p.ev(`__rv.yOf(${j(s.visibleNames[0])})`)
    for (let k = 0; k < 14; k++) await p.wheel(-300, 1, 50)
    const heads = (await p.state()).heads
    out.push({ name: 'files: into an empty folder: it appears between its neighbours, no jump', ok: y1 === y2 && heads.join().startsWith('a,b-empty,c'), detail: j({ y1, y2, heads }) })
    return out
  },

  // By day: the photo goes under its own day in the other folder.
  async filesday(p) {
    await sleep(700)
    await p.wheel(250, 2, 60)
    await sleep(400)
    const s = await p.state()
    const x = (await whole(p)).filter((n) => n.startsWith('c/')).at(-3)
    const ahead = s.visibleNames.slice(0, s.visibleNames.indexOf(x))
    const y0 = await places(p, ahead)
    const a = await tree(p, 'a')
    await p.drag(await at(p, x), a)
    await p.drop(a)
    await sleep(200)
    await p.click(await p.ev('__rv.btnAt("ask-ok")'))
    await sleep(500)
    const y1 = await places(p, ahead)
    const under = await p.ev('[...document.querySelectorAll(".sec-head")].every((h) => h.querySelector(".nm").textContent.includes("年"))')
    return [{ name: 'files: by day: moved to a folder above, headings stay by day, no jump', ok: j(y0) === j(y1) && under && (await p.ev(`__rv.yOf(${j(x)})`)) === null && (await p.ev('__rv.inFolder("a")')) === 41, detail: j({ x, y0, y1, under }) }]
  },

  async filesbin(p) {
    const out = []
    await sleep(700)
    let s = await p.state()
    const x = s.visibleNames.find((n) => /p006\./.test(n))
    const next = s.visibleNames[s.visibleNames.indexOf(x) + 1]
    // The trash is asked about; Enter is "no".
    await p.rightClick(await at(p, x))
    await p.click(await p.ev('__rv.menuAt("削除")'))
    await sleep(200)
    let q = await p.ev('__rv.ask()')
    await p.shot('ask-trash')
    await p.key('Enter')
    await sleep(150)
    out.push({ name: 'files: delete: asked with the name, Enter means no', ok: q.ok === 'ゴミ箱に入れる' && !q.forever && q.focus === 'ask-no' && j(q.files) === j([x.slice(2)]) && (await p.ev('__rv.ask()')) === null && !(await ran(p)).length, detail: j(q) })
    // The trash refuses: nothing deleted; another question, which says "for good".
    await p.rightClick(await at(p, x))
    await p.click(await p.ev('__rv.menuAt("削除")'))
    await sleep(200)
    await p.click(await p.ev('__rv.btnAt("ask-ok")'))
    await sleep(300)
    q = await p.ev('__rv.ask()')
    await p.shot('ask-forever')
    const still = await p.ev('__rv.inFolder("c")')
    out.push({ name: 'files: the trash refuses: nothing deleted, a question of its own for deleting for good', ok: q?.forever && q.title.includes('元に戻せません') && q.ok === '完全に消す' && q.focus === 'ask-no' && still === 48 && j(await ran(p)) === j([['trash', [x.slice(2)], null]]), detail: j({ q, still }) })
    await p.key('Escape')
    await sleep(150)
    const kept = [await p.ev('__rv.inFolder("c")'), (await ran(p)).length]
    out.push({ name: 'files: ...no: it stays', ok: j(kept) === j([48, 1]) && (await p.state()).visibleNames.includes(x), detail: j(kept) })
    // Yes: gone, the next photo is selected and shown.
    await p.rightClick(await at(p, x))
    await p.click(await p.ev('__rv.menuAt("削除")'))
    await sleep(200)
    await p.click(await p.ev('__rv.btnAt("ask-ok")'))
    await sleep(500)
    s = await p.state()
    out.push({ name: 'files: ...yes: gone from the list; the next photo is selected and in the preview', ok: !s.visibleNames.includes(x) && s.sel === next && (await p.ev('document.getElementById("pv-name").textContent')) === next.slice(2) && s.scrollTop === 0 && (await p.ev('__rv.count("c")')) === '47枚' && (await p.ev('__rv.toast()')).includes('完全に消しました'), detail: j({ sel: s.sel, next, n: await p.ev('__rv.count("c")') }) })
    return out
  },

  async filesnobin(p) {
    const out = []
    await sleep(700)
    const s = await p.state()
    // In the large view: deleted there, the next one is shown.
    await p.click(await at(p, s.visibleNames[3]), 2)
    await sleep(500)
    const stage = { x: 600, y: 350 }
    await p.rightClick(stage)
    await p.click(await p.ev('__rv.menuAt("削除")'))
    await sleep(200)
    const q = await p.ev('__rv.ask()')
    await p.click(await p.ev('__rv.btnAt("ask-ok")'))
    await sleep(500)
    let n = await p.state()
    out.push({ name: 'files: no trash here: said at once; deleted in the large view, the next photo shows', ok: q.forever && q.lines.includes('ゴミ箱が使えません') && n.viewer && n.vwName === s.visibleNames[4].slice(2), detail: j({ q, vw: n.vwName, want: s.visibleNames[4] }) })
    await p.key('Escape')
    await sleep(300)
    // The list is old: the photo is gone from the drive.
    const lost = s.visibleNames[6]
    await p.ev(`__rv.lose(${j(lost)})`)
    const done = (await ran(p)).length
    await p.rightClick(await at(p, lost))
    await p.click(await p.ev('__rv.menuAt("削除")'))
    await sleep(500)
    n = await p.state()
    out.push({ name: 'files: a photo already gone: said so, nothing asked, the list is corrected', ok: (await p.ev('__rv.ask()')) === null && (await p.ev('__rv.toast()')).includes('もうありません') && !n.visibleNames.includes(lost) && (await ran(p)).length === done, detail: String(await p.ev('__rv.toast()')) })
    // The name is taken there, once before the question and once after it.
    const y = s.visibleNames[7]
    const d = await tree(p, 'd')
    await p.drag(await at(p, y), d)
    await p.drop(d)
    await sleep(200)
    await p.ev(`__rv.take(${j('d/' + y.slice(2))})`)
    await p.click(await p.ev('__rv.btnAt("ask-ok")'))
    await sleep(400)
    const t1 = await p.ev('__rv.toast()')
    const still = (await p.state()).visibleNames.includes(y)
    await p.drag(await at(p, y), d)
    await p.drop(d)
    await sleep(300)
    const t2 = await p.ev('__rv.toast()')
    out.push({ name: 'files: the name is taken there (before or after the question): not moved, and said', ok: [t1, t2].every((t) => t.includes('同じ名前') && t.includes(y.slice(2))) && still && (await p.ev('__rv.ask()')) === null && (await p.state()).visibleNames.includes(y), detail: j({ t1, t2 }) })
    return out
  },

  // A copy to another drive: progress, and it can be stopped.
  async filesslow(p) {
    await sleep(700)
    const s = await p.state()
    const x = s.visibleNames[4]
    const d = await tree(p, 'd')
    await p.drag(await at(p, x), d)
    await p.drop(d)
    await sleep(200)
    await p.click(await p.ev('__rv.btnAt("ask-ok")'))
    await sleep(700)
    const t = await p.ev('__rv.toast()')
    await p.click(await p.ev('__rv.btnAt("toast-do")'))
    await sleep(500)
    const after = await p.ev('__rv.toast()')
    return [{ name: 'files: a long copy shows how far it is and can be stopped', ok: /\d+%/.test(t) && after.includes('途中でやめました') && (await p.state()).visibleNames.includes(x) && (await p.ev('__rv.inFolder("d")')) === 30, detail: j({ t, after }) }]
  },
}
