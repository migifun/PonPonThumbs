// Run: npm test
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { heicNotice, isHeic } from './heicnotice.ts'

const withHeic = ['IMG_0001.JPG', 'IMG_0002.HEIC', 'clip.mov']

test('no notice when HEIC works or the folder has none', () => {
  assert.equal(heicNotice('ok', withHeic), null)
  assert.equal(heicNotice('unsupported', withHeic), null)
  assert.equal(heicNotice('missing_heif', ['a.jpg', 'b.png', 'c.mov']), null)
  assert.equal(heicNotice('missing_hevc', []), null)
})

test('tells which extension is missing', () => {
  const both = heicNotice('missing_heif', withHeic)
  assert.deepEqual(both?.stores, ['heif', 'hevc'])
  assert.match(both!.text, /HEIF 画像拡張機能/)
  assert.match(both!.text, /HEVC ビデオ拡張機能/)
  const hevc = heicNotice('missing_hevc', withHeic)
  assert.deepEqual(hevc?.stores, ['hevc'])
  assert.doesNotMatch(hevc!.text, /HEIF 画像/)
  assert.deepEqual(heicNotice('failed', withHeic)?.stores, [])
})

test('HEIC names', () => {
  assert.ok(isHeic('a.heic') && isHeic('B.HEIF') && isHeic('c.HeIc'))
  assert.ok(!isHeic('heic.jpg') && !isHeic('a.heics'))
})
