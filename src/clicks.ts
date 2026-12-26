/**
 * Decides whether a double click opens what it landed on. Only when both of its
 * clicks hit the same item: a click that opened a folder (the second click then
 * lands on a tile of the new folder) or a click on another photo after scrolling
 * must not open anything.
 */
export class ClickPairs {
  private prev: string | null = null
  private last: string | null = null

  /** A click on `key` (null: on nothing that can be opened, e.g. a folder). */
  click(key: string | null) {
    this.prev = this.last
    this.last = key
  }

  /** The tiles under the pointer changed (another folder): forget earlier clicks. */
  reset() {
    this.prev = this.last = null
  }

  /** A double click on `key`: open it? */
  opens(key: string): boolean {
    return this.prev === key && this.last === key
  }
}
