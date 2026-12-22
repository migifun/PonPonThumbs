// Run: npm test
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { heicNotice, isHeic, type HeicStatus } from './heicnotice.ts'

const st = (status: HeicStatus, detail = '') => ({ status, detail })

const withHeic = ['IMG_0001.JPG', 'IMG_0002.HEIC', 'clip.mov']

test('no notice when HEIC works or the folder has none', () => {
  assert.equal(heicNotice(st('ok'), withHeic), null)
  assert.equal(heicNotice(st('unsupported'), withHeic), null)
  assert.equal(heicNotice(st('missing_heif'), ['a.jpg', 'b.png', 'c.mov']), null)
  assert.equal(heicNotice(st('missing_hevc'), []), null)
})

test('tells which extension is missing', () => {
  const both = heicNotice(st('missing_heif'), withHeic)
  assert.deepEqual(both?.stores, ['heif', 'hevc'])
  assert.match(both!.text, /HEIF 画像拡張機能/)
  assert.match(both!.text, /HEVC ビデオ拡張機能/)
  const hevc = heicNotice(st('missing_hevc'), withHeic)
  assert.deepEqual(hevc?.stores, ['hevc'])
  assert.doesNotMatch(hevc!.text, /HEIF 画像/)
  const failed = heicNotice(st('failed', 'WIC Pixels: 0x8007000E'), withHeic)
  assert.deepEqual(failed?.stores, [])
  assert.match(failed!.text, /0x8007000E/)
  assert.doesNotMatch(failed!.text, /拡張機能/)
})

test('HEIC names', () => {
  assert.ok(isHeic('a.heic') && isHeic('B.HEIF') && isHeic('c.HeIc') && isHeic('D.HIF'))
  assert.ok(!isHeic('heic.jpg') && !isHeic('a.heics'))
})

test('a folder of .hif files gets the notice too', () => {
  assert.ok(heicNotice(st('missing_hevc'), ['DSC0001.HIF']))
})
