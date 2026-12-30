// One picture on screen at a time: the preview and the large view.
//
// The picture before stays until the next one is read AND decoded; then they change
// places in one step. No coarse picture first, nothing blank in between, and nothing
// that arrives late is shown (only what is wanted now gets in). Which photo is coming is
// plain at once from the texts around the picture; if it takes longer than `BUSY_MS`, a
// small note in a corner says so, with the photo's thumbnail in it.
// The photos before and after are read ahead (one at a time, after the one wanted).
//
// While the picture before is still there, nothing may be done with "the photo seen":
// `face` first puts the one meant on screen (its thumbnail, if the picture is not there).

export type Photo = { path: string; size: number | null; mtime: number | null; state: number; video: boolean }

export type PictureEnv<F extends Photo> = {
  /** the address of a picture of at most `max` pixels; ch "n": read ahead */
  url(f: F, max: number, ch: string): string
  thumb(f: F): string
  /** pixels needed for the box now */
  need(): number
  /** the backend is on its way to another folder (a picture asked for now is refused) */
  busy(): Promise<void> | null
  /** the photos to read ahead now, the likeliest first */
  ahead(f: F): F[]
  /** its name in the note (where it is not beside the picture anyway) */
  name?(f: F): string
  /** said when it cannot be shown */
  failed(f: F): string
  /** shown on top of the picture (the mark of a video) */
  mark?(f: F): HTMLElement | null
  /** a read is not wanted any more, and no other replaces it */
  stop(ch: string): void
  /** a picture (or the text instead) has just come on screen */
  shown?(f: F): void
}

/** Longer than this, and it is said that a picture is being read. */
export const BUSY_MS = 400
/** Photos passed quicker than this are not read one by one (`settle`). */
const QUICK_MS = 250
const SETTLE_MS = 120

/** Longest wait for a picture that is read to be decoded. */
const DECODE_MS = 300

type Read = { key: string; max: number; img: HTMLImageElement; ch: string; ready: boolean; failed: boolean; done: Promise<boolean> }

export const keyOf = (f: Photo) => `${f.path}|${f.size}|${f.mtime}`

export class PictureBox<F extends Photo> {
  /** wanted now */
  f: F | null = null
  /** on screen: the photo and the size it was made for (0: a text or a small picture
   *  instead; `face`: only until its picture comes) */
  private on: { key: string; max: number; read: Read | null; face?: boolean } | null = null
  private reading: Read | null = null
  private near = new Map<string, Read>()
  private token = 0
  private timer = 0
  private busyTimer = 0
  private asked = -1e9
  private note: HTMLDivElement
  private box: HTMLElement
  private ch: string
  private env: PictureEnv<F>
  /** settle: photos passed quickly are not read (the preview, while an arrow key is held) */
  private settle: boolean
  /** ms from asking to showing the last picture (self test) */
  tookMs = 0
  private since = 0

  constructor(box: HTMLElement, ch: string, env: PictureEnv<F>, settle: boolean) {
    this.box = box
    this.ch = ch
    this.env = env
    this.settle = settle
    this.note = document.createElement('div')
    this.note.className = 'pic-note'
    this.note.hidden = true
    this.note.append(document.createElement('i'), document.createElement('span'))
    this.note.lastElementChild!.textContent = '読み込み中…'
    box.append(this.note)
  }

  /** Is the photo wanted the one on screen (sharp, or the text that it cannot be shown)? */
  get settled() {
    return this.faced && !this.on!.face
  }

  /** Is it this photo that is seen, sharp or not? */
  private get faced() {
    return !!this.f && this.on?.key === keyOf(this.f)
  }

  /** Something is about to be done with the photo seen, or the one before is gone: the
   *  one wanted has to be on screen now, if not sharp then small, or a text. */
  async face(): Promise<void> {
    const f = this.f
    if (!f || this.faced) return
    const key = keyOf(f)
    let el: HTMLElement | null = null
    if (f.state === 1) {
      const img = new Image()
      img.draggable = false
      img.decoding = 'sync'
      img.src = this.env.thumb(f)
      const late = new Promise<boolean>((r) => setTimeout(() => r(false), DECODE_MS))
      if (await Promise.race([img.decode().then(() => true, () => false), late])) el = img
      if (!this.f || keyOf(this.f) !== key) return this.face()
      if (this.faced) return
    }
    this.on = { key, max: 0, read: null, face: true }
    this.put([el ?? this.text('読み込み中…')])
  }

  /** Shows this photo as soon as it is ready. Also for new data of the same photo.
   *  gone: the one on screen does not exist any more. */
  show(f: F, gone = false) {
    this.want(f)
    if (gone) this.face()
  }

  private want(f: F) {
    const same = !!this.f && keyOf(this.f) === keyOf(f)
    this.f = f
    if (same && (this.settled || this.reading || this.timer)) {
      this.tellBusy()
      return
    }
    this.start()
  }

  /** Another text or nothing instead of a picture, at once. */
  clear(el: HTMLElement | null = null) {
    this.cancel()
    this.f = null
    this.on = null
    this.dropNear()
    this.put(el ? [el] : [])
  }

  /** The box changed size: a sharper picture, if the one there (or coming) is too small. */
  resized() {
    if (!this.f) return
    const have = this.reading?.max ?? (this.settled ? this.on!.max : 0)
    if (!have || this.env.need() <= have) return
    // (No `cancel`: its "stop", sent just before the new request, could arrive after it.)
    this.start()
  }

  /** Stops reading (what is on screen stays). */
  cancel() {
    this.token++
    clearTimeout(this.timer)
    clearTimeout(this.busyTimer)
    this.timer = this.busyTimer = 0
    this.note.hidden = true
    const r = this.reading
    this.reading = null
    if (r && !r.ready) this.drop(r, true)
  }

  /** Goes on where `cancel` stopped. */
  resume() {
    if (this.f && !this.settled && !this.reading && !this.timer) this.start()
  }

  /** Nothing is read ahead any more, and what was is let go. */
  dropNear() {
    for (const r of this.near.values()) if (!r.ready) this.drop(r, true)
    this.near.clear()
  }

  private start() {
    const f = this.f!
    const key = keyOf(f)
    const max = this.env.need()
    const before = this.reading
    this.token++
    clearTimeout(this.timer)
    this.timer = 0
    this.reading = null
    const now = performance.now()
    const quick = now - this.asked < QUICK_MS
    this.asked = now
    this.since = now
    // Back to the one on screen.
    if (this.settled && (this.on!.max >= max || !this.on!.max)) {
      if (before && !before.ready) this.drop(before, true)
      this.arrived()
      return
    }
    const near = this.near.get(key)
    this.near.delete(key)
    if (near && !near.failed && near.max >= max) {
      if (before && !before.ready) this.drop(before, true)
      if (near.ready) this.swap(near)
      else this.wait(near)
      this.tellBusy()
      return
    }
    if (near && !near.ready && !near.failed) this.drop(near, true)
    this.tellBusy()
    if (f.size === null) {
      if (before && !before.ready) this.drop(before, true)
      // Names only so far: the size comes with its thumbnail (`show` again then). None
      // will come for one that could not even be opened.
      if (f.state === 2) this.instead(f, this.token)
      return
    }
    // (The new request stops the older one's read by itself.)
    if (before && !before.ready) this.drop(before, before.ch !== this.ch || (this.settle && quick))
    if (this.settle && quick) this.timer = window.setTimeout(() => ((this.timer = 0), this.load()), SETTLE_MS)
    else this.load()
  }

  private load() {
    const f = this.f!
    const t = this.token
    const moving = this.env.busy()
    if (moving) {
      this.timer = -1 // (on its way)
      moving.then(() => t === this.token && ((this.timer = 0), this.load()))
      return
    }
    this.wait(this.read(f, this.env.need(), this.ch))
  }

  private read(f: F, max: number, ch: string): Read {
    const img = new Image()
    img.draggable = false
    // (Decoded before it is put on the page, and painted together with the page: never
    // an empty frame first.)
    img.decoding = 'sync'
    const r: Read = { key: keyOf(f), max, img, ch, ready: false, failed: false, done: Promise.resolve(false) }
    r.done = new Promise<boolean>((resolve) => {
      img.onload = () => {
        const ok = () => resolve((r.ready = true))
        // (A window that is not drawn, e.g. hidden behind others, may not decode either:
        // not waited for without end. It is then decoded when it is painted.)
        const late = window.setTimeout(ok, DECODE_MS)
        img.decode().then(ok, () => (clearTimeout(late), resolve(false)))
      }
      img.onerror = () => resolve(false)
    })
    img.src = this.env.url(f, max, ch)
    return r
  }

  private drop(r: Read, stop: boolean) {
    r.img.onload = r.img.onerror = null
    r.img.src = ''
    // Dropping the image does not stop the read behind it: said, unless a newer request does it.
    if (stop) this.env.stop(r.ch)
  }

  private wait(r: Read) {
    const t = this.token
    const f = this.f!
    this.reading = r
    r.done.then((ok) => {
      if (t !== this.token) return
      this.reading = null
      if (ok) return this.swap(r)
      // One read ahead may have been stopped: asked for properly now.
      if (r.ch !== this.ch) return this.load()
      this.instead(f, t)
    })
  }

  /** It cannot be shown: its thumbnail, if there is one, else said so. */
  private async instead(f: F, t: number) {
    if (f.state === 1) {
      const img = new Image()
      img.draggable = false
      img.decoding = 'sync'
      img.src = this.env.thumb(f)
      const ok = await img.decode().then(() => true, () => false)
      if (t !== this.token) return
      if (ok) return this.change({ key: keyOf(f), max: 0, read: null }, img)
    }
    this.change({ key: keyOf(f), max: 0, read: null }, this.text(this.env.failed(f)))
  }

  private text(t: string) {
    const el = document.createElement('div')
    el.className = 'pic-text'
    el.textContent = t
    return el
  }

  private swap(r: Read) {
    // The one that goes may be the next one wanted.
    const old = this.on?.read
    this.change({ key: r.key, max: r.max, read: r }, r.img)
    if (old && old.key !== r.key) this.near.set(old.key, old)
    this.readAhead()
  }

  private change(on: NonNullable<typeof this.on>, el: HTMLElement) {
    this.on = on
    const mark = this.env.mark?.(this.f!)
    this.put(mark ? [el, mark] : [el])
    this.arrived()
  }

  /** Everything at once: one change on screen. */
  private put(els: HTMLElement[]) {
    this.box.replaceChildren(...els, this.note)
  }

  private arrived() {
    clearTimeout(this.busyTimer)
    this.busyTimer = 0
    this.note.hidden = true
    this.tookMs = Math.round(performance.now() - this.since)
    if (this.f) this.env.shown?.(this.f)
  }

  /** The note: only once nothing has come for a while (not anew for each photo passed). */
  private tellBusy() {
    if (this.settled) return
    this.note.lastElementChild!.textContent = `読み込み中… ${this.env.name?.(this.f!) ?? ''}`.trim()
    const pic = this.note.firstElementChild as HTMLElement
    const src = this.f!.state === 1 ? `url("${this.env.thumb(this.f!)}")` : ''
    if (pic.dataset.src !== src) {
      pic.dataset.src = src
      pic.style.backgroundImage = src
      pic.hidden = !src
    }
    if (this.busyTimer) return
    this.busyTimer = window.setTimeout(() => (this.note.hidden = false), BUSY_MS)
  }

  /** The neighbours, one after another, while nothing else is wanted. */
  readAhead() {
    if (!this.settled || !this.f) return
    const t = this.token
    const max = this.env.need()
    const list = this.env.ahead(this.f)
    const keep = new Set(list.map(keyOf))
    let stop = false
    for (const [k, r] of this.near) {
      if (keep.has(k) && (r.failed || r.max >= max)) continue
      if (!r.ready) {
        this.drop(r, false)
        stop = true
      }
      this.near.delete(k)
    }
    const moving = this.env.busy()
    const next = moving ? undefined : list.find((f) => f.size !== null && !this.near.has(keyOf(f)))
    // (Not said before a new request: it could arrive after it, and stop that one.)
    if (stop && !next) this.env.stop('n')
    moving?.then(() => t === this.token && this.readAhead())
    if (!next) return
    const r = this.read(next, max, 'n')
    this.near.set(r.key, r)
    r.done.then((ok) => {
      if (!ok) r.failed = true // (not tried again; asked for properly when it is wanted)
      if (t === this.token) this.readAhead()
    })
  }
}
