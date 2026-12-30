import test from 'node:test'
import assert from 'node:assert/strict'
import { countText, deleteQuestion, moveQuestion, halfText, notDone, outcomeText, placeText, withRaws, type Outcome, type Plan } from './fileops.ts'

const live: Plan = { id: 1, files: [{ name: 'A.HEIC', role: 'photo' }, { name: 'A.MOV', role: 'video' }], left: [], raws: [], raws_taken: [], forever: false, refused: [] }
const one: Plan = { id: 2, files: [{ name: 'B.JPG', role: 'photo' }], left: ['B.MOV'], raws: [], raws_taken: [], forever: false, refused: [] }
const out = (o: Partial<Outcome>): Outcome => ({ trouble: null, moved: [], both: [], removed: [], trashed: [], kept: [], undo: false, ...o })

test('how many files, and that a Live Photo is two', () => {
  assert.equal(countText(live.files), 'Live Photos 1枚（写真と動画の2ファイル）')
  assert.equal(countText(one.files), '写真1枚')
  assert.equal(countText([{ name: 'v.mov', role: 'video' }]), '動画1本')
  assert.equal(countText([...live.files, { name: 'A.AAE', role: 'edits' }]), 'Live Photos 1枚（写真と動画と編集の記録の3ファイル）')
})

test('every file is named before anything happens, and what stays is said', () => {
  const q = moveQuestion(live, '旅行', '写真 › 2024 › 旅行')
  assert.match(q.title, /「旅行」へ移動/)
  assert.ok(q.lines.includes('移動先：写真 › 2024 › 旅行'))
  assert.deepEqual(q.files, ['A.HEIC（写真）', 'A.MOV（動画）'])
  assert.match(deleteQuestion(one).lines.join(), /「B\.MOV」.*残します/)
})

test('deleting for good is said plainly, and never looks like the trash', () => {
  const trash = deleteQuestion(live)
  const forever = deleteQuestion({ ...live, forever: true })
  assert.ok(trash.ok === 'ゴミ箱に入れる' && !/完全/.test(trash.title + trash.lines.join()))
  assert.equal(forever.title, '完全に消えて、元に戻せません')
  assert.equal(forever.ok, '完全に消す')
  assert.match(deleteQuestion({ ...live, forever: true, refused: ['A.MOV'] }).lines[0], /^「A\.MOV」はゴミ箱に入れられませんでした/)
})

test('results: done, half done, not done', () => {
  const t = { code: 'exists', names: ['A.MOV'], detail: '' }
  assert.match(outcomeText('move', out({ moved: [['/a/A.HEIC', '/b/A.HEIC']] }), live, '旅行'), /「旅行」へ移動しました/)
  assert.match(outcomeText('move', out({ trouble: t, kept: ['/a/A.HEIC'] }), live, 'x'), /^移動しませんでした：移動先に同じ名前の「A\.MOV」/)
  assert.match(outcomeText('move', out({ trouble: t, moved: [['/a/A.HEIC', '/b/A.HEIC']], kept: ['/a/A.MOV'] }), live, 'x'), /移動先：「A\.HEIC」、元のまま：「A\.MOV」/)
  assert.match(outcomeText('move', out({ trouble: t, both: [['C:\\a\\A.MOV', 'C:\\b\\A.MOV']] }), live, 'x'), /「A\.MOV」を消せず、両方/)
  assert.match(outcomeText('delete', out({ removed: ['/a/A.MOV'], trashed: ['/a/A.MOV'], kept: ['/a/A.HEIC'], trouble: { code: 'io', names: ['A.HEIC'], detail: 'x' } }), live, ''), /一部だけ終わりました：「A\.MOV」はゴミ箱に入れました。「A\.HEIC」は残っています/)
  assert.match(outcomeText('delete', out({ removed: ['/a/B.JPG'] }), { ...one, forever: true }, ''), /完全に消しました/)
  assert.match(notDone('undo', { code: 'away', names: ['旅行'], detail: '' }), /元に戻しませんでした：「旅行」につながりません/)
})

test('two folders of the same name can be told apart', () => {
  assert.equal(placeText('/Volumes/hdd/写真/2024/旅行', '/Volumes/hdd/写真'), '写真 › 2024 › 旅行')
  assert.equal(placeText('/Volumes/hdd/写真', '/Volumes/hdd/写真'), '写真')
  assert.equal(placeText('D:\\写真\\2024\\旅行', 'D:\\'), 'D: › 写真 › 2024 › 旅行')
  assert.equal(placeText('\\\\nas\\p\\2024\\旅行', '\\\\nas\\p'), 'p › 2024 › 旅行')
})

test('half in the trash already: said in the question for the rest', () => {
  const rest: Plan = { id: 3, files: [live.files[0]], left: [], raws: [], raws_taken: [], forever: true, refused: ['A.HEIC'] }
  assert.match(deleteQuestion(rest, ['A.MOV']).lines[0], /^「A\.MOV」はゴミ箱に入れました。「A\.HEIC」はゴミ箱に入れられませんでした/)
  assert.equal(halfText([]), '')
})

test('a copy whose original went away is said to be there', () => {
  const o = out({ moved: [['/a/A.HEIC', '/b/A.HEIC']], trouble: { code: 'gone', names: ['A.HEIC'], detail: '' } })
  assert.match(outcomeText('move', o, live, 'x'), /^「A\.HEIC」は移動先にあります。「A\.HEIC」はもうありません/)
})

test('a RAW file of the same name: named, left where it is unless ticked', () => {
  const p: Plan = { ...one, left: [], raws: ['B.CR3'] }
  const q = moveQuestion(p, '旅行', '写真 › 旅行')
  assert.deepEqual(q.files, ['B.JPG'])
  assert.match(q.choice!.text, /「B\.CR3」も一緒に移動する/)
  assert.match(q.choice!.note, /チェックしなければ、RAWは今のフォルダに残ります/)
  assert.equal(q.choice!.off, false)
  assert.match(deleteQuestion(p).choice!.text, /一緒にゴミ箱に入れる/)
  assert.match(deleteQuestion({ ...p, forever: true }).choice!.text, /一緒に完全に消す/)
  assert.equal(moveQuestion(one, 'x', 'x').choice, undefined)
  const taken = moveQuestion({ ...p, raws_taken: ['B.CR3'] }, '旅行', '写真 › 旅行').choice!
  assert.ok(taken.off && /移動先に同じ名前の「B\.CR3」がある/.test(taken.note))
  assert.equal(countText(withRaws(p).files), '写真1枚（RAWも合わせて2ファイル）')
  assert.equal(countText(withRaws({ ...live, raws: ['A.CR3'] }).files), 'Live Photos 1枚（写真と動画とRAWの3ファイル）')
  // The RAW file itself.
  const raw: Plan = { ...p, files: [{ name: 'B.CR3', role: 'raw' }], raws: [], left: ['B.JPG'] }
  assert.equal(countText(raw.files), 'RAW 1枚')
  assert.match(deleteQuestion(raw).lines.join(), /「B\.JPG」は、そのまま残します/)
})

test('for good: what the trash still takes goes there, and both are said', () => {
  const p: Plan = { ...live, forever: true, refused: ['A.MOV'] }
  assert.match(deleteQuestion(p).lines.join(), /ゴミ箱に入れられるファイルがあれば、それは消さずにゴミ箱に入れます/)
  // Not where there is nothing else, nor where there is no trash at all.
  assert.doesNotMatch(deleteQuestion({ ...one, forever: true, refused: ['B.JPG'] }).lines.join(), /があれば/)
  assert.doesNotMatch(deleteQuestion({ ...live, forever: true }).lines.join(), /があれば/)
  // A RAW file beside a photo that was refused may be taken by the trash.
  assert.match(deleteQuestion({ ...one, forever: true, refused: ['B.JPG'], raws: ['B.CR3'] }).lines.join(), /があれば/)
  assert.equal(outcomeText('delete', out({ removed: ['/a/A.HEIC', '/a/A.MOV'], trashed: ['/a/A.HEIC'] }), p, ''), '「A.MOV」を完全に消しました。「A.HEIC」はゴミ箱に入れました。')
  assert.equal(outcomeText('delete', out({ removed: ['/a/A.HEIC', '/a/A.MOV'], trashed: ['/a/A.HEIC', '/a/A.MOV'] }), p, ''), 'Live Photos 1枚（写真と動画の2ファイル）をゴミ箱に入れました。')
  const t = { code: 'io', names: ['A.MOV'], detail: 'x' }
  assert.match(outcomeText('delete', out({ removed: ['/a/A.HEIC'], trashed: ['/a/A.HEIC'], kept: ['/a/A.MOV'], trouble: t }), p, ''), /^一部だけ終わりました：「A\.HEIC」はゴミ箱に入れました。「A\.MOV」は残っています/)
})

test('only the RAW file refused by the trash: it stays, and how to delete it', () => {
  const t = { code: 'no-bin', names: ['B.CR3'], detail: '' }
  const s = outcomeText('delete', out({ removed: ['/a/B.JPG'], trashed: ['/a/B.JPG'], kept: ['/a/B.CR3'], trouble: t }), withRaws({ ...one, raws: ['B.CR3'] }), '')
  assert.match(s, /「B\.JPG」はゴミ箱に入れました。「B\.CR3」は残っています。「B\.CR3」はゴミ箱に入れられませんでした/)
  assert.doesNotMatch(s, /完全に/)
})
