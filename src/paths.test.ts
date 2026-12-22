// Run: npm test
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { baseName, isUnder, join, looksLikeMediaFile, parentOf } from './paths.ts'

test('mac paths', () => {
  assert.equal(join('/Volumes/photos', 'a'), '/Volumes/photos/a')
  assert.equal(join('/', 'Volumes'), '/Volumes')
  assert.equal(baseName('/Volumes/photos/album/'), 'album')
  assert.equal(parentOf('/Volumes/photos/album'), '/Volumes/photos')
  assert.equal(parentOf('/Volumes'), '/')
  assert.equal(parentOf('/'), null)
  assert.ok(isUnder('/Volumes/photos/a', '/Volumes/photos'))
  assert.ok(!isUnder('/Volumes/photos2', '/Volumes/photos'))
})

test('windows drive paths', () => {
  assert.equal(join('C:\\', 'photos'), 'C:\\photos')
  assert.equal(join('C:\\photos', 'a'), 'C:\\photos\\a')
  assert.equal(baseName('C:\\photos\\album'), 'album')
  assert.equal(parentOf('C:\\photos\\album'), 'C:\\photos')
  assert.equal(parentOf('C:\\photos'), 'C:\\')
  assert.equal(parentOf('C:\\'), null)
  assert.equal(parentOf('C:'), null)
  assert.ok(isUnder('C:\\photos\\a', 'C:\\'))
  assert.ok(isUnder('C:\\photos\\a', 'C:\\photos'))
})

test('windows network share (UNC) paths', () => {
  assert.equal(parentOf('\\\\nas\\photos\\album\\2'), '\\\\nas\\photos\\album')
  assert.equal(parentOf('\\\\nas\\photos\\album'), '\\\\nas\\photos')
  // `\\nas` alone is not a folder that can be listed: the share is the top.
  assert.equal(parentOf('\\\\nas\\photos'), null)
  assert.equal(parentOf('\\\\nas\\photos\\'), null)
  assert.equal(parentOf('\\\\nas'), null)
  assert.equal(parentOf('\\\\nas\\'), null)
  assert.equal(baseName('\\\\nas\\photos\\album'), 'album')
  assert.equal(join('\\\\nas\\photos', 'album'), '\\\\nas\\photos\\album')
  assert.ok(isUnder('\\\\nas\\photos\\album', '\\\\nas\\photos'))
})

test('dropped files open their folder', () => {
  assert.ok(looksLikeMediaFile('C:\\p\\IMG_0001.HEIC'))
  assert.ok(looksLikeMediaFile('/p/clip.MOV'))
  assert.ok(looksLikeMediaFile('/p/clip.mp4'))
  assert.ok(!looksLikeMediaFile('/p/album'))
})
