// Folder cache-status marks: bookkeeping only (no DOM), so it can be tested on its own.
//
// - A mark keeps showing its last known status while a fresher answer is on its way
//   (no flicker when moving between folders).
// - A folder is asked about at most once at a time, unless a fresher answer is needed.
// - A late answer never overwrites a newer one.

/** none / partial / full / empty, as the cache last saw the folder (never asks the drive) */
export type CacheStatus = 'none' | 'partial' | 'full' | 'empty'

type Entry = { st: CacheStatus; round: number; seq: number }

export class CacheStatusStore {
  private known = new Map<string, Entry>()
  /** paths waiting for the next batch */
  private queued = new Set<string>()
  /** path -> the batch currently asking about it */
  private inflight = new Map<string, { seq: number; round: number }>()
  private round = 0
  private seq = 0
  private timer = false

  private fetch: (paths: string[]) => Promise<CacheStatus[]>
  private onUpdate: (paths: string[]) => void
  private schedule: (f: () => void) => void

  constructor(
    fetch: (paths: string[]) => Promise<CacheStatus[]>,
    onUpdate: (paths: string[]) => void,
    schedule: (f: () => void) => void = (f) => setTimeout(f, 30),
  ) {
    this.fetch = fetch
    this.onUpdate = onUpdate
    this.schedule = schedule
  }

  /** Last known status (possibly from an earlier round); asks for a fresh one if needed. */
  get(path: string): CacheStatus | undefined {
    const e = this.known.get(path)
    if (!e || e.round < this.round) this.want(path, false)
    return e?.st
  }

  /** Everything known may be out of date now (e.g. another folder was opened): marks keep
   *  showing, and are refreshed as they are shown again. */
  newRound() {
    this.round++
  }

  /** Ask again now, even if an answer is already on its way (the status just changed). */
  refresh(path: string) {
    this.want(path, true)
  }

  private want(path: string, force: boolean) {
    if (this.queued.has(path)) return
    // An answer already on its way is good enough, unless it was asked for before
    // the current round (then it may be out of date when it arrives).
    if (!force && this.inflight.get(path)?.round === this.round) return
    this.queued.add(path)
    if (!this.timer) {
      this.timer = true
      this.schedule(() => void this.flush())
    }
  }

  private async flush() {
    this.timer = false
    const paths = [...this.queued]
    this.queued.clear()
    if (!paths.length) return
    const seq = ++this.seq
    const round = this.round
    for (const p of paths) this.inflight.set(p, { seq, round })
    let res: CacheStatus[] | null = null
    try {
      res = await this.fetch(paths)
    } catch {
      res = null
    }
    const updated: string[] = []
    paths.forEach((p, i) => {
      if (this.inflight.get(p)?.seq === seq) this.inflight.delete(p)
      const st = res?.[i]
      if (!st) return
      const old = this.known.get(p)
      if (old && old.seq > seq) return // a newer answer is already here
      this.known.set(p, { st, round, seq })
      if (old?.st !== st) updated.push(p)
    })
    if (updated.length) this.onUpdate(updated)
  }
}
