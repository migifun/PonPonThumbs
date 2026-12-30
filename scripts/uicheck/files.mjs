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

/** Presses the button that does it, once it can be pressed (as someone who has read it). */
async function calm(p) {
  for (let k = 0; k < 100 && (await p.ev('document.getElementById("ask").classList.contains("wait")')); k++) await sleep(50)
}
async function press(p) {
  await calm(p)
  await p.click(await p.ev('__rv.btnAt("ask-ok")'))
}
const inside = (r, pt) => pt.x >= r.left && pt.x <= r.right && pt.y >= r.top && pt.y <= r.bottom
/** Does it again if the computer was so busy that the presses came slowly, one by one
 *  (the app may rightly take those for an answer). */
async function hurried(p, act, before) {
  for (let k = 0; ; k++) {
    await before()
    await p.ev('__rv.pause()')
    const r = await act()
    if ((await p.ev('__rv.pause()')) < 650 || k === 2) return r
    await p.key('Escape')
    await sleep(200)
  }
}
/** Opens the menu so that its "delete" is right at `to`. */
async function deleteAt(p, to) {
  let pt = { x: to.x - 25, y: to.y - 70 }
  for (let k = 0; k < 5; k++) {
    await p.rightClick(pt)
    const m = await p.ev('__rv.menuAt("削除")')
    if (m && Math.abs(m.y - to.y) < 4) return m
    pt = { x: pt.x, y: pt.y + (m ? to.y - m.y : 40) }
    await p.key('Escape')
  }
  return null
}

export const fileCases = {
  // Pressed again and again without reading: nothing is deleted for good. The menu item
  // is right where a button of the question will be (each of the two places).
  async filesmenu(p) {
    const out = []
    await sleep(600)
    const s = await p.state()
    await p.rightClick(await at(p, s.visibleNames[2]))
    await p.click(await p.ev('__rv.menuAt("削除")'))
    await sleep(200)
    const q = await p.ev('__rv.ask()')
    const [r1, r2] = [await p.ev('__rv.rectOf("ask-ok")'), await p.ev('__rv.rectOf("ask-no")')]
    await p.key('Escape')
    await sleep(100)
    const mid = (r) => ({ x: Math.round((r.left + r.right) / 2), y: Math.round((r.top + r.bottom) / 2) })
    for (const [where, r] of [['ok', r1], ['no', r2]]) {
      for (const [count, gap] of [[2, 80], [2, 250], [2, 450], [14, 130]]) {
        let m = null
        await hurried(p, () => m && p.burst(m, count, gap), async () => (m = await deleteAt(p, mid(r))))
        if (!m) {
          out.push({ name: 'files: the menu could be put there', ok: false, detail: j({ where, r }) })
          continue
        }
        await sleep(200)
        const [ask, now] = [await p.ev('__rv.ask()'), await p.ev('__rv.rectOf("ask-ok")')]
        out.push({ name: `files: no trash: "delete" pressed ${count} times (${gap} ms), over the ${where} button: only asked, the button is elsewhere`, ok: !(await ran(p)).length && ask?.forever && ask.focus === 'ask-no' && !inside(now, m), detail: j({ m, now, ask: !!ask, ran: await ran(p) }) })
        await p.key('Escape')
        await sleep(100)
      }
    }
    out.push({ name: 'files: deleting for good: its button is on the other side than usual, the first choice is "no"', ok: q.forever && q.focus === 'ask-no' && r1.right < r2.left, detail: j({ r1, r2, focus: q.focus }) })
    // Read and pressed: done.
    await p.rightClick(await at(p, s.visibleNames[2]))
    await p.click(await p.ev('__rv.menuAt("削除")'))
    await sleep(200)
    await p.shot('ask-wait')
    await press(p)
    await sleep(400)
    out.push({ name: 'files: ...pressed after a moment: deleted', ok: (await ran(p)).length === 1, detail: j(await ran(p)) })
    return out
  },

  // "To the trash" pressed twice, the trash refuses: the next question is not answered.
  async filestwice(p) {
    const out = []
    await sleep(600)
    const s = await p.state()
    for (const [k, [part, count, gap]] of [[0.1, 2, 250], [0.5, 2, 80], [0.95, 2, 250], [0.95, 2, 450], [0.5, 14, 130]].entries()) {
      let [pt, n] = [null, 0]
      await hurried(p, () => p.burst(pt, count, gap), async () => {
        await p.ev('__rv.again()') // (refused at first again)
        await p.rightClick(await at(p, s.visibleNames[k]))
        await p.click(await p.ev('__rv.menuAt("削除")'))
        await sleep(200)
        await calm(p)
        const r = await p.ev('__rv.rectOf("ask-ok")')
        pt = { x: Math.round((r.left + r.right) / 2), y: Math.round(r.top + (r.bottom - r.top) * part) }
        n = (await ran(p)).length
      })
      await sleep(300)
      const [ask, now, did] = [await p.ev('__rv.ask()'), await p.ev('__rv.rectOf("ask-ok")'), (await ran(p)).slice(n).map((x) => x[0])]
      out.push({ name: `files: "to the trash" pressed ${count} times (${gap} ms, at ${part} of its height): the second question stays`, ok: j(did) === j(['trash']) && ask?.forever && !inside(now, pt), detail: j({ pt, now, did, ask: !!ask }) })
      await p.key('Escape')
      await sleep(150)
    }
    return out
  },

  // The same with the keyboard, and for moving.
  async fileskeys(p) {
    const out = []
    await sleep(600)
    const s = await p.state()
    const d = await tree(p, 'd')
    const asks = {
      'delete for good': async () => {
        await p.rightClick(await at(p, s.visibleNames[1]))
        await p.click(await p.ev('__rv.menuAt("削除")'))
      },
      move: async () => {
        await p.drag(await at(p, s.visibleNames[1]), d)
        await p.drop(d)
      },
    }
    for (const [what, ask] of Object.entries(asks)) {
      for (const key of ['Enter', ' ']) {
        const k = key === ' ' ? 'space' : key
        let focus = null
        const early = await hurried(
          p,
          async () => {
            await ask()
            await sleep(100)
            focus = (await p.ev('__rv.ask()'))?.focus
            await p.hold(key, 0)
            await p.hold(key, 0)
            await sleep(100)
            return !!(await p.ev('__rv.ask()'))
          },
          () => {},
        )
        out.push({ name: `files: ${what}: "no" is chosen first; ${k} at once is not an answer`, ok: focus === 'ask-no' && early && !(await ran(p)).length, detail: j({ focus, early, ran: await ran(p) }) })
        // On the other button, and held down from before it could be pressed.
        if (!early) await ask()
        await sleep(100)
        await p.key('Tab')
        const on = (await p.ev('__rv.ask()'))?.focus
        await p.hold(key, 2200)
        await sleep(200)
        out.push({ name: `files: ${what}: ${k} held down does not go through`, ok: on === 'ask-ok' && !(await ran(p)).length && !!(await p.ev('__rv.ask()')), detail: j({ on, ran: await ran(p) }) })
        await p.key('Escape')
        await sleep(100)
      }
    }
    // The move question, clicked in a hurry where its button is.
    await hurried(p, async () => p.burst(await p.ev('__rv.btnAt("ask-ok")'), 6, 120), async () => {
      await asks.move()
      await sleep(100)
    })
    await sleep(100)
    out.push({ name: 'files: move: clicks in a hurry are not an answer', ok: !(await ran(p)).length && !!(await p.ev('__rv.ask()')), detail: j(await ran(p)) })
    // And after a moment Enter on the button does it.
    await calm(p)
    await p.ev('document.getElementById("ask-ok").focus()')
    await p.key('Enter')
    await sleep(400)
    out.push({ name: 'files: ...after a moment, Enter on the button moves it', ok: (await ran(p)).length === 1, detail: j(await ran(p)) })
    return out
  },

  // The tree is scrolled with the wheel while a photo is held over it.
  async fileswheel(p) {
    const out = []
    await sleep(600)
    const s = await p.state()
    const to = await tree(p, 'f10')
    const under = () => p.ev(`document.elementFromPoint(${to.x},${to.y})?.closest('.node')?.title.split('/').pop()`)
    await p.drag(await at(p, s.visibleNames[2]), to)
    const before = [await p.ev('__rv.lit()'), await under()]
    await p.mouse('mouseWheel', to.x, to.y, { deltaX: 0, deltaY: 150, buttons: 1 })
    await sleep(400)
    const now = [await p.ev('__rv.lit()'), await under()]
    await p.drop(to)
    await sleep(300)
    const q = await p.ev('__rv.ask()')
    out.push({ name: 'files: the wheel over the folders while dragging: the one under the pointer lights up and is asked about', ok: j(before) === j([['f10'], 'f10']) && now[1] !== 'f10' && now[0][0] === now[1] && q.title.includes(`「${now[1]}」`), detail: j({ before, now, q: q?.title }) })
    await p.key('Escape')
    // Scrolled by something else in the very moment it is let go.
    await sleep(100)
    const x = await tree(p, 'f10')
    await p.drag(await at(p, s.visibleNames[2]), x)
    await p.ev(`(addEventListener('pointerup', () => (document.getElementById('tree').scrollTop += 150), { capture: true, once: true }), 0)`)
    await p.drop(x)
    await sleep(300)
    const t = (await p.ev('__rv.ask()'))?.title ?? null
    out.push({ name: 'files: let go where another folder has just come: never the one that was there before', ok: t === null || !t.includes('「f10」'), detail: String(t) })
    return out
  },

  // Folders of the same name: the question says which.
  async filesnames(p) {
    await sleep(600)
    const s = await p.state()
    await p.ev(`[...document.querySelectorAll('#tree .node')].find((e) => e.title.endsWith('/2024')).querySelector('.tw').click()`)
    await sleep(300)
    const to = await tree(p, '2024/trip')
    await p.drag(await at(p, s.visibleNames[2]), to)
    await p.drop(to)
    await sleep(200)
    const q = await p.ev('__rv.ask()')
    await p.shot('ask-names')
    return [{ name: 'files: two folders of one name: the question says where it is', ok: /2024 › trip/.test(q.lines) && !/2023/.test(q.lines), detail: j(q) }]
  },

  // The video is in the trash already, the photo is refused, and the answer is "no".
  async fileshalf(p) {
    const out = []
    await sleep(600)
    const s = await p.state()
    const x = s.visibleNames.find((n) => n.endsWith('p005.jpg'))
    const video = x.slice(2).replace('.jpg', '.mov')
    await p.rightClick(await at(p, x))
    await p.click(await p.ev('__rv.menuAt("削除")'))
    await sleep(200)
    await press(p)
    await sleep(300)
    const q = await p.ev('__rv.ask()')
    await p.shot('ask-half')
    await p.key('Escape')
    await sleep(200)
    const t = await p.ev('__rv.toast()')
    out.push({ name: 'files: half of a Live Photo in the trash: the second question says so', ok: q.forever && q.lines.includes(`「${video}」`) && q.files.length === 1, detail: j(q) })
    out.push({ name: 'files: ...and after "no" it is said what is where', ok: !!t && t.includes(`「${video}」`) && t.includes(`「${x.slice(2)}」`) && t.includes('ゴミ箱に入れました'), detail: String(t) })
    return out
  },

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
    await press(p)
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
    await press(p)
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
    await press(p)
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
    await press(p)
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
    await calm(p)
    await p.key('Enter')
    await sleep(150)
    out.push({ name: 'files: delete: asked with the name, Enter means no', ok: q.ok === 'ゴミ箱に入れる' && !q.forever && q.focus === 'ask-no' && j(q.files) === j([x.slice(2)]) && (await p.ev('__rv.ask()')) === null && !(await ran(p)).length, detail: j(q) })
    // The trash refuses: nothing deleted; another question, which says "for good".
    await p.rightClick(await at(p, x))
    await p.click(await p.ev('__rv.menuAt("削除")'))
    await sleep(200)
    await press(p)
    await sleep(300)
    q = await p.ev('__rv.ask()')
    await p.shot('ask-forever')
    const still = await p.ev('__rv.inFolder("c")')
    out.push({ name: 'files: the trash refuses: nothing deleted, a question of its own for deleting for good', ok: q?.forever && q.title.includes('元に戻せません') && q.ok === '完全に消す' && q.focus === 'ask-no' && still === 48 && j(await ran(p)) === j([['trash', [x.slice(2)], null]]), detail: j({ q, still }) })
    await p.key('Escape')
    await sleep(150)
    const kept = [await p.ev('__rv.inFolder("c")'), (await ran(p)).length]
    out.push({ name: 'files: ...no: it stays', ok: j(kept) === j([48, 1]) && (await p.state()).visibleNames.includes(x), detail: j(kept) })
    // Asked later: the trash first again. Then yes: gone, the next photo is selected and shown.
    await p.rightClick(await at(p, x))
    await p.click(await p.ev('__rv.menuAt("削除")'))
    await sleep(200)
    q = await p.ev('__rv.ask()')
    out.push({ name: 'files: ...deleting it later: the trash is asked first again', ok: !q?.forever && q?.ok === 'ゴミ箱に入れる', detail: j(q) })
    await press(p)
    await sleep(300)
    await press(p)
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
    await p.ev('__rv.viewerUp()')
    await sleep(200)
    const stage = { x: 600, y: 350 }
    await p.rightClick(stage)
    await p.click(await p.ev('__rv.menuAt("削除")'))
    await sleep(200)
    const q = await p.ev('__rv.ask()')
    await press(p)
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
    await press(p)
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
    await press(p)
    await sleep(700)
    const t = await p.ev('__rv.toast()')
    await p.click(await p.ev('__rv.btnAt("toast-do")'))
    await sleep(500)
    const after = await p.ev('__rv.toast()')
    return [{ name: 'files: a long copy shows how far it is and can be stopped', ok: /\d+%/.test(t) && after.includes('途中でやめました') && (await p.state()).visibleNames.includes(x) && (await p.ev('__rv.inFolder("d")')) === 30, detail: j({ t, after }) }]
  },
}
