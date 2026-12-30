// UI checks with real mouse input: photos ticked in several folders wait in the album at
// the bottom and are copied together. Run by mouse.mjs (stand-in: review.js).
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
const j = JSON.stringify
const at = (p, rel) => p.ev(`__rv.at(${j(rel.split('/').pop())})`)
const album = (p) => p.ev('__rv.album()')
const ask = (p) => p.ev('__rv.ask()')
const btn = async (p, id) => p.click(await p.ev(`__rv.btnAt(${j(id)})`))
const tick = async (p, name) => {
  await p.click(await p.ev(`__rv.tickAt(${j(name)})`))
  await sleep(40)
}
async function press(p) {
  for (let k = 0; k < 100 && (await p.ev('document.getElementById("ask").classList.contains("wait")')); k++) await sleep(50)
  await btn(p, 'ask-ok')
}
const until = async (p, expr, ms = 5000) => {
  for (const t = Date.now(); Date.now() - t < ms; await sleep(40)) if (await p.ev(expr)) return true
  return false
}
const maker = (out) => (name, ok, detail) => out.push({ name: `album: ${name}`, ok: !!ok, detail: typeof detail === 'string' ? detail : j(detail) })

export const albumCases = {
  async album(p) {
    const out = []
    const check = maker(out)
    await sleep(600)
    let a = await album(p)
    check('empty at first: a line that says what it is for', a.empty && a.height === 30 && !a.items.length, a)
    // The selection and the tick are two things.
    await p.click(await at(p, 'c-p001.jpg'))
    await tick(p, 'c-p002.jpg')
    await tick(p, 'c-p003.jpg')
    await sleep(300)
    a = await album(p)
    let s = await p.state()
    await p.shot('album-two')
    check('two ticked: in the album with their size; the selection is as it was, nothing opened', j(a.items) === j(['c-p002.jpg', 'c-p003.jpg']) && a.count.includes('2枚') && a.count.includes('2.0 MB') && s.sel === 'c/c-p001.jpg' && !s.viewer && j(a.picked) === j(['c/c-p002.jpg', 'c/c-p003.jpg']), { a, sel: s.sel })
    await tick(p, 'c-p003.jpg')
    a = await album(p)
    check('ticked again: out', j(a.items) === j(['c-p002.jpg']) && j(a.picked) === j(['c/c-p002.jpg']), a)
    const t = await p.ev('__rv.tickAt("c-p004.jpg")')
    await p.click(t, 2, 60)
    await sleep(200)
    s = await p.state()
    check('a double click on the tick opens nothing', !s.viewer && (await album(p)).items.length === 1, { viewer: s.viewer })
    // Holding the tick and moving is not a drag of the photo.
    const d = await p.ev('__rv.treeAt("d")')
    await p.drag(t, d)
    const ghost = await p.ev('__rv.ghost()')
    await p.drop(d)
    await sleep(200)
    check('the tick held and pulled to a folder: nothing is moved', ghost === null && (await ask(p)) === null, { ghost })
    // A Live Photo is one, whichever half is ticked; both at once as well.
    // (The backend has not answered about the first one yet.)
    await p.ev('__rv.holdLooks(true)')
    await tick(p, 'c-p005.mov')
    await tick(p, 'c-p005.jpg')
    const both = (await album(p)).items
    await p.ev('__rv.holdLooks(false)')
    await until(p, `__rv.album().items.length === 2 && !__rv.album().count.includes('…')`)
    check('both halves ticked quickly: two until it is known that they belong together', both.length === 3, both)
    a = await album(p)
    s = await p.state()
    check('a Live Photo is one photo with two files; both of its tiles are ticked', a.items.length === 2 && a.marks[1] === 'LIVE' && a.items[1] === 'c-p005.jpg' && a.count.includes('2枚') && a.count.includes('3.0 MB') && a.picked.includes('c/c-p005.jpg') && a.picked.includes('c/c-p005.mov'), a)
    // Another folder; back again: still there.
    await p.click(await p.ev('__rv.treeAt("a")'))
    await sleep(500)
    await tick(p, 'a-p000.jpg')
    await sleep(200)
    a = await album(p)
    check('from another folder, too', j(a.items) === j(['c-p002.jpg', 'c-p005.jpg', 'a-p000.jpg']), a.items)
    // Its picture leads back to it.
    await p.click(await p.ev('__rv.itemAt("c-p002.jpg")'))
    await sleep(600)
    s = await p.state()
    check('a click on a small picture shows that photo in its folder', s.sel === 'c/c-p002.jpg' && (await album(p)).items.length === 3, { sel: s.sel, tree: s.tree })
    check('...where it is still ticked', (await album(p)).picked.includes('c/c-p002.jpg'), '')
    // Moved here: still in the album. Deleted: not any more.
    await p.drag(await at(p, 'c-p002.jpg'), d)
    await p.drop(d)
    await sleep(250)
    await press(p)
    await sleep(400)
    a = await album(p)
    const where = await p.ev(`[...document.querySelectorAll('.al-item')][0].dataset.path`)
    check('a photo moved to another folder stays in the album', a.items.length === 3 && where === '/lib/d/c-p002.jpg', { where })
    await p.click(await p.ev('__rv.treeAt("c")'))
    await sleep(300)
    await p.rightClick(await at(p, 'c-p005.jpg'))
    await p.click(await p.ev('__rv.menuAt("削除")'))
    await sleep(250)
    await press(p)
    await sleep(400)
    a = await album(p)
    check('a photo deleted is not in it any more', j(a.items) === j(['c-p002.jpg', 'a-p000.jpg']), a.items)
    // The menu does the same as the tick.
    await p.rightClick(await at(p, 'c-p007.jpg'))
    await p.click(await p.ev('__rv.menuAt("一時アルバムに入れる")'))
    await sleep(200)
    check('put in from the menu', (await album(p)).items.includes('c-p007.jpg'), '')
    await p.click(await p.ev('__rv.itemAt("a-p000.jpg", ".x")'))
    await sleep(100)
    a = await album(p)
    check('taken out with its ×: only that one', j(a.items) === j(['c-p002.jpg', 'c-p007.jpg']), a.items)
    // Empty, and back.
    await btn(p, 'al-clear')
    await sleep(100)
    a = await album(p)
    check('emptied', a.empty && !a.items.length && !a.picked.length, a)
    await btn(p, 'toast-do')
    await sleep(200)
    a = await album(p)
    check('...and taken back', j(a.items) === j(['c-p002.jpg', 'c-p007.jpg']) && a.picked.includes('c/c-p007.jpg'), a)
    check('nothing was copied by all this', !(await p.ev('__rv.copied()')).length, '')
    return out
  },

  async albumcopy(p) {
    const out = []
    const check = maker(out)
    await sleep(600)
    for (const n of ['c-p000.jpg', 'c-p001.jpg', 'c-p003.CR3']) await tick(p, n)
    await sleep(200)
    // The folder dialog closed without choosing.
    await p.ev('__rv.setCopy(null)')
    await btn(p, 'al-save')
    await sleep(200)
    check('no folder chosen: nothing happens', (await ask(p)) === null && (await album(p)).items.length === 3, '')
    // No room.
    await p.ev('__rv.setCopy("/copies/trip", 1000)')
    await btn(p, 'al-save')
    await sleep(200)
    check('no room: said with both sizes, nothing copied', (await ask(p)) === null && (await p.ev('__rv.toast()'))?.includes('空きが足りません'), await p.ev('__rv.toast()'))
    // For real. Folder c has RAW files beside: offered, not ticked.
    await p.ev('__rv.setCopy("/copies/trip")')
    await btn(p, 'al-save')
    await sleep(250)
    let q = await ask(p)
    await p.shot('album-ask')
    check('the question: how many, how much, where; the RAW file beside is offered, not ticked', q?.lines.includes('3枚') && q.lines.includes('3.0 MB') && q.lines.includes('/copies/trip') && q.choice && !q.choice.on && q.choice.text.includes('1枚'), q)
    await press(p)
    await sleep(500)
    let a = await album(p)
    await p.shot('album-busy')
    check('while copying: how far it is, and a button to stop', /コピー中 \d \/ 3枚・\d+%/.test(a.busy ?? ''), a.busy)
    // Meanwhile the list still works.
    await p.click(await at(p, 'c-p004.jpg'))
    check('...the list can be used meanwhile', (await p.state()).sel === 'c/c-p004.jpg', '')
    await until(p, '__rv.album().busy === null')
    await sleep(150)
    a = await album(p)
    check('done: said; the album is as it was', (await p.ev('__rv.toast()'))?.includes('3枚を「trip」へコピーしました') && a.items.length === 3 && a.busy === null, { toast: await p.ev('__rv.toast()'), a })
    check('...only what was ticked was copied', j(await p.ev('__rv.copied()')) === j([['/copies/trip', ['c-p000.jpg', 'c-p001.jpg', 'c-p003.CR3']]]), await p.ev('__rv.copied()'))
    // The same names once more, one original gone meanwhile, with the RAW file.
    await p.ev('__rv.lose("c/c-p001.jpg")')
    await btn(p, 'al-save')
    await sleep(250)
    q = await ask(p)
    check('names that are taken: each new name is shown before', q.files.includes('c-p000.jpg → c-p000 (2).jpg') && q.files.length === 3, q)
    await btn(p, 'ask-tick')
    await press(p)
    await until(p, '!!__rv.ask()')
    q = await ask(p)
    a = await album(p)
    await p.shot('album-result')
    check('one failed: the result names it and why, and the new names; it is marked in the album', q?.files.some((f) => f.includes('c-p001.jpg') && f.includes('もうありません')) && q.files.includes('c-p000.CR3 → c-p000 (2).CR3') && j(a.bad) === j(['c-p001.jpg']) && a.items.length === 3, { q, bad: a.bad })
    await p.key('Tab')
    const f1 = (await ask(p)).focus
    await sleep(600)
    await p.key('Enter')
    await sleep(100)
    check('...closed with Enter', f1 === 'ask-no' && (await ask(p)) === null && (await p.ev('document.getElementById("ask-no").textContent')) === '閉じる', { f1 })
    // All there by size and date: not claimed before it is compared.
    const c0 = (await p.ev('__rv.copied()')).length
    await p.ev('__rv.back("c/c-p001.jpg")')
    await p.ev('__rv.setThere(0)')
    await btn(p, 'al-save')
    await sleep(250)
    q = await ask(p)
    await p.shot('album-there')
    check('all there already: only "seems", and what comparing would do', (await p.ev('__rv.toast()')) === null && q?.lines.includes('中身を比べて確かめます') && q.ok === '比べて確かめる' && !(await p.ev('__rv.copied()'))[c0], q)
    await press(p)
    await until(p, '__rv.album().busy === null && !!__rv.toast()')
    let told = await p.ev('__rv.toast()')
    check('...compared: said then', told?.includes('もう同じ物があったのでコピーしていません') && !told.includes('ようです'), told)
    await p.ev('__rv.setThere(1)')
    await btn(p, 'al-save')
    await sleep(250)
    await press(p)
    await until(p, '!!__rv.ask()')
    q = await ask(p)
    check('...one differs: copied under a number, and named', q?.lines.includes('1枚を「trip」へコピーしました') && q.lines.includes('もう同じ物') && q.files.some((f) => f.includes(' → ')), q)
    await sleep(500)
    await p.key('Escape')
    await p.ev('__rv.setThere(null)')
    // The drive does not answer about one just ticked: said, and it can be given up.
    await p.ev('__rv.holdLooks(true)')
    await tick(p, 'c-p006.jpg')
    await btn(p, 'al-save')
    await sleep(700)
    told = await p.ev('__rv.toast()')
    await btn(p, 'toast-do')
    await sleep(100)
    check('one just ticked is still looked at: said, with a way out', told?.includes('確かめています') && (await ask(p)) === null, told)
    await p.ev('__rv.holdLooks(false)')
    await sleep(200)
    await p.click(await p.ev('__rv.itemAt("c-p006.jpg", ".x")'))
    await sleep(100)
    // Stopped.
    const n = (await p.ev('__rv.copied()')).length
    await btn(p, 'al-save')
    await sleep(250)
    await press(p)
    await sleep(700)
    await btn(p, 'al-stop')
    await until(p, '!!__rv.ask()')
    q = await ask(p)
    check('stopped: says what was copied and what was not', q?.lines.includes('途中でやめました') && q.lines.includes('まだコピーしていません') && q.files.some((f) => f.startsWith('－')) && (await p.ev('__rv.copied()')).length === n + 1, q)
    await sleep(500)
    await p.key('Escape')
    await sleep(100)
    // RAW files hidden: one ticked before is still in the album, to be seen there.
    await btn(p, 'raw')
    await sleep(200)
    a = await album(p)
    check('RAW files hidden: one that is in the album stays, with its mark', a.items.includes('c-p003.CR3') && a.marks.includes('RAW'), a)
    // The question has the wording for moving again afterwards.
    await p.drag(await at(p, 'c-p004.jpg'), await p.ev('__rv.treeAt("d")'))
    await p.drop(await p.ev('__rv.treeAt("d")'))
    await sleep(250)
    q = await ask(p)
    check('the question for moving is as before', q?.ok === '移動する' && q.focus === 'ask-no' && (await p.ev('document.getElementById("ask-no").textContent')) === 'やめる' && !(await p.ev('document.getElementById("ask-ok").hidden')), q)
    return out
  },

  // In the large view.
  async albumview(p) {
    const out = []
    const check = maker(out)
    await sleep(500)
    await p.click(await at(p, 'pic20-p001.jpg'), 2)
    await p.ev('__rv.viewerUp()')
    await btn(p, 'vw-pick')
    await sleep(100)
    const on = await p.ev('document.getElementById("vw-pick").getAttribute("aria-pressed")')
    await p.key('ArrowRight')
    await sleep(200)
    const next = await p.ev('document.getElementById("vw-pick").getAttribute("aria-pressed")')
    const s = await p.state()
    await p.key('Escape')
    await sleep(200)
    const a = await album(p)
    check('put in from the large view; the arrows go on, and the button is about the photo shown', on === 'true' && next === 'false' && s.viewer && s.vwName === 'pic20-p002.jpg' && j(a.items) === j(['pic20-p001.jpg']) && j(a.picked) === j(['pic20/pic20-p001.jpg']), { on, next, a, name: s.vwName })
    return out
  },
}
