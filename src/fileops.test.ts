import test from 'node:test'
import assert from 'node:assert/strict'
import { countText, deleteQuestion, moveQuestion, notDone, outcomeText, type Outcome, type Plan } from './fileops.ts'

const live: Plan = { id: 1, files: [{ name: 'A.HEIC', role: 'photo' }, { name: 'A.MOV', role: 'video' }], left: [], forever: false }
const one: Plan = { id: 2, files: [{ name: 'B.JPG', role: 'photo' }], left: ['B.MOV'], forever: false }
const out = (o: Partial<Outcome>): Outcome => ({ trouble: null, moved: [], both: [], removed: [], kept: [], undo: false, ...o })

test('how many files, and that a Live Photo is two', () => {
  assert.equal(countText(live.files), 'Live Photos 1枚（写真と動画の2ファイル）')
  assert.equal(countText(one.files), '写真1枚')
  assert.equal(countText([{ name: 'v.mov', role: 'video' }]), '動画1本')
  assert.equal(countText([...live.files, { name: 'A.AAE', role: 'edits' }]), 'Live Photos 1枚（写真と動画と編集の記録の3ファイル）')
})

test('every file is named before anything happens, and what stays is said', () => {
  const q = moveQuestion(live, '旅行')
  assert.match(q.title, /「旅行」へ移動/)
  assert.deepEqual(q.files, ['A.HEIC（写真）', 'A.MOV（動画）'])
  assert.match(deleteQuestion(one).lines.join(), /「B\.MOV」.*残します/)
})

test('deleting for good is said plainly, and never looks like the trash', () => {
  const trash = deleteQuestion(live)
  const forever = deleteQuestion({ ...live, forever: true })
  assert.ok(trash.ok === 'ゴミ箱に入れる' && !/完全/.test(trash.title + trash.lines.join()))
  assert.equal(forever.title, '完全に消えて、元に戻せません')
  assert.equal(forever.ok, '完全に消す')
  assert.match(deleteQuestion({ ...live, forever: true }, true).lines[0], /ゴミ箱に入れられませんでした/)
})

test('results: done, half done, not done', () => {
  const t = { code: 'exists', names: ['A.MOV'], detail: '' }
  assert.match(outcomeText('move', out({ moved: [['/a/A.HEIC', '/b/A.HEIC']] }), live, '旅行'), /「旅行」へ移動しました/)
  assert.match(outcomeText('move', out({ trouble: t, kept: ['/a/A.HEIC'] }), live, 'x'), /^移動しませんでした：移動先に同じ名前の「A\.MOV」/)
  assert.match(outcomeText('move', out({ trouble: t, moved: [['/a/A.HEIC', '/b/A.HEIC']], kept: ['/a/A.MOV'] }), live, 'x'), /移動先：「A\.HEIC」、元のまま：「A\.MOV」/)
  assert.match(outcomeText('move', out({ trouble: t, both: [['C:\\a\\A.MOV', 'C:\\b\\A.MOV']] }), live, 'x'), /「A\.MOV」を消せず、両方/)
  assert.match(outcomeText('delete', out({ removed: ['/a/A.MOV'], kept: ['/a/A.HEIC'], trouble: { code: 'io', names: ['A.HEIC'], detail: 'x' } }), live, ''), /一部だけゴミ箱に入れました：「A\.MOV」。「A\.HEIC」は残っています/)
  assert.match(outcomeText('delete', out({ removed: ['/a/B.JPG'] }), { ...one, forever: true }, ''), /完全に消しました/)
  assert.match(notDone('undo', { code: 'away', names: ['旅行'], detail: '' }), /元に戻しませんでした：「旅行」につながりません/)
})
