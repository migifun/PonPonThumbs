import test from 'node:test'
import assert from 'node:assert/strict'
import { copyQuestion, copyResult, sizeText, tooFull, type CopyDone, type CopyPlan } from './albumtext.ts'

const plan = (p: Partial<CopyPlan> = {}): CopyPlan => ({ id: 1, photos: 3, files: 4, bytes: 5 * 1024 ** 2, renamed: [], already: 0, raws: [], raw_bytes: 0, free: 1e12, ...p })
const item = (state: CopyDone['items'][0]['state'], names: [string, string][], code?: string) => ({ id: 1, state, names, trouble: code ? { code, names: [], detail: '' } : null, stays: [] as string[], notes: [] as { code: string; names: string[] }[] })

test('sizes', () => {
  assert.deepEqual([0, 10, 2048, 5.25 * 1024 ** 2, 345 * 1024 ** 2, 2.5 * 1024 ** 3].map(sizeText), ['0 KB', '1 KB', '2 KB', '5.3 MB', '345 MB', '2.5 GB'])
})

test('the question says how much, where, and every name that changes', () => {
  const q = copyQuestion(plan({ renamed: [['a.jpg', 'a (2).jpg']], already: 1 }), '/x/旅行', '旅行')
  assert.match(q.lines[0], /3枚（4ファイル）、5\.0 MB.*元の写真はそのまま/)
  assert.ok(q.lines.includes('コピー先：/x/旅行'))
  assert.deepEqual(q.files, ['a.jpg → a (2).jpg'])
  assert.equal(q.lines.length, 4)
  assert.equal(q.choice, undefined)
  assert.equal(q.danger, false)
})

test('RAW files beside: offered, or not if there is no room for them', () => {
  assert.equal(copyQuestion(plan({ raws: ['a.CR3'], raw_bytes: 10 }), '/x', 'x').choice!.off, false)
  const q = copyQuestion(plan({ raws: ['a.CR3'], raw_bytes: 10 * 1024 ** 2, free: 6 * 1024 ** 2 }), '/x', 'x')
  assert.equal(q.choice!.off, true)
  assert.match(q.choice!.note, /空き/)
})

test('no room', () => {
  assert.equal(tooFull(plan(), 'x'), null)
  assert.equal(tooFull(plan({ free: null }), 'x'), null)
  assert.match(tooFull(plan({ free: 1024 }), 'x')!, /必要 5\.0 MB、空き 1 KB/)
})

test('the result: what was copied, what not and why, new names', () => {
  const good = copyResult({ trouble: null, files: 2, items: [item('copied', [['a.jpg', 'a.jpg']]), item('copied', [['b.jpg', 'b.jpg']])] }, '旅行')
  assert.deepEqual(good, { title: 'コピーしました', text: '2枚を「旅行」へコピーしました。', files: [], bad: false })
  const r = copyResult(
    {
      trouble: { code: 'full', names: [], detail: '' },
      files: 1,
      items: [item('copied', [['a.jpg', 'a (2).jpg']]), item('already', [['b.jpg', 'b.jpg']]), item('failed', [['c.jpg', 'c.jpg'], ['c.mov', 'c.mov']], 'full'), item('left', [['d.jpg', 'd.jpg']])],
    },
    '旅行',
  )
  assert.equal(r.bad, true)
  for (const x of ['空きがなくなった', '1枚を「旅行」へ', '1枚は、もう同じ物', '1枚はコピーできません', '1枚はまだ', '残していません']) assert.ok(r.text.includes(x), x)
  assert.deepEqual(r.files, ['✕ c.jpg、c.mov：コピー先の空きが足りません', '－ d.jpg：まだです', 'a.jpg → a (2).jpg'])
  // Unplugged: not claimed that nothing is left there.
  const off = copyResult({ trouble: { code: 'dest-away', names: [], detail: '' }, files: 0, items: [item('failed', [['c.jpg', 'c.jpg']], 'dest-away')] }, '旅行')
  assert.ok(!off.text.includes('残していません') && off.text.includes('片付けます'))
})

test('all there by size and date: said as such, and compared if asked', () => {
  const q = copyQuestion(plan({ photos: 0, files: 0, bytes: 0, already: 3 }), '/x/旅行', '旅行')
  assert.match(q.title, /あるようです/)
  assert.match(q.lines.join(), /中身を比べて確かめます.*番号を付けてコピー/)
  assert.equal(q.ok, '比べて確かめる')
})

test('what had changed since it was ticked, and a half that stays there', () => {
  const one = { ...item('copied', [['a.jpg', 'a.jpg']]), notes: [{ code: 'changed', names: ['a.jpg'] }, { code: 'raw', names: ['a.CR3'] }] }
  const r = copyResult({ trouble: null, files: 1, items: [one] }, 'x')
  assert.equal(r.bad, false)
  assert.equal(r.files.length, 2)
  assert.match(r.files[0], /「a\.jpg」は、アルバムに入れた後で変わっていました/)
  assert.match(r.files[1], /RAWの「a\.CR3」が.*コピーしていません/)
  // A part that is not there any more: also said if the rest was there already.
  const notes = [{ code: 'gone', names: ['L.MOV'] }, { code: 'apart', names: ['L.AAE'] }, { code: 'raw-gone', names: ['L.CR3'] }]
  for (const [state, rest] of [['copied', '残りをコピーしました'], ['already', '残りは、もうコピー先にあります']] as const) {
    const r = copyResult({ trouble: null, files: 1, items: [{ ...item(state, [['L.JPG', 'L.JPG']]), notes }] }, 'x')
    const f = r.files
    assert.equal(r.title, state === 'copied' ? 'コピーしました' : 'もう同じ物がありました') // (not "copied" if nothing was)
    assert.equal(f.length, 3)
    assert.ok(f[0].includes('「L.MOV」は、アルバムに入れた後でなくなっていました') && f[0].endsWith(rest), f[0])
    assert.match(f[1], /「L\.AAE」は.*組ではなくなっていたので、コピーしていません/)
    assert.ok(f[2].startsWith('！ RAWの「L.CR3」は、もうありませんでした') && f[2].endsWith(rest), f[2])
  }
  const half = copyResult({ trouble: null, files: 0, items: [{ ...item('failed', [['L.JPG', 'L.JPG'], ['L.MOV', 'L.MOV']], 'gone'), stays: ['L.JPG'] }] }, 'x')
  assert.match(half.text, /「L\.JPG」は、コピーの途中で元のファイルがなくなったので、コピーした物をコピー先に残しました.*ほかに作りかけ/)
})
