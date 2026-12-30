// What is asked and said when the photos of the album are copied (the work itself is in
// the backend, ops/album.rs). Only texts here.
import { troubleText, type Question, type Trouble } from './fileops.ts'

export type CopyPlan = {
  id: number
  photos: number
  files: number
  bytes: number
  /** names that change there: [from, to] */
  renamed: [string, string][]
  already: number
  raws: string[]
  raw_bytes: number
  free: number | null
}
export type CopyState = 'copied' | 'already' | 'failed' | 'left'
export type CopyDone = {
  trouble: Trouble | null
  items: {
    id: number
    state: CopyState
    names: [string, string][]
    trouble: Trouble | null
    /** names there that stay although it failed (their original went away meanwhile) */
    stays: string[]
    /** what is not as it was when it was ticked */
    notes: { code: string; names: string[] }[]
  }[]
  files: number
}

export function sizeText(bytes: number): string {
  const [k, m, g] = [1024, 1024 ** 2, 1024 ** 3]
  if (bytes >= g) return `${(bytes / g).toFixed(1)} GB`
  if (bytes >= m) return `${bytes >= 100 * m ? Math.round(bytes / m) : (bytes / m).toFixed(1)} MB`
  return bytes ? `${Math.max(1, Math.round(bytes / k))} KB` : '0 KB'
}

/** Names that would be long lists are cut. */
const MOST = 100
const some = (list: string[]) => (list.length > MOST ? [...list.slice(0, MOST), `…ほか${list.length - MOST}件`] : list)
const count = (photos: number, files: number) => (files === photos ? `${photos}枚` : `${photos}枚（${files}ファイル）`)

/** Not enough space for these. */
export const tooFull = (p: CopyPlan, place: string) =>
  p.free !== null && p.bytes > p.free ? `コピーしませんでした：「${place}」の空きが足りません（必要 ${sizeText(p.bytes)}、空き ${sizeText(p.free)}）。空きを作るか、別の場所を選んでください。` : null

export function copyQuestion(p: CopyPlan, dest: string, place: string): Question {
  if (!p.files && !p.raws.length) {
    // By size and date only: it is compared before that is said.
    return {
      title: `もう全部「${place}」にあるようです`,
      lines: ['大きさと日付が同じファイルがあります。中身を比べて確かめます。', '中身が違う物があれば、上書きせず、番号を付けてコピーします。元の写真はそのまま残ります。', `コピー先：${dest}`],
      files: [],
      ok: '比べて確かめる',
      danger: false,
    }
  }
  const lines = [p.files ? `${count(p.photos, p.files)}、${sizeText(p.bytes)}をコピーします。元の写真はそのまま残ります。` : 'アルバムの写真は、もう全部そこにあるようです。中身を比べて、違う物があれば番号を付けてコピーします。', `コピー先：${dest}`]
  if (p.files && p.already) lines.push(`${p.already}枚は、もう同じ物がそこにあるようです。中身を比べて、同じならコピーしません。`)
  if (p.renamed.length) lines.push('同じ名前の物があるので、上書きせず、次の名前にします。')
  const q: Question = { title: `「${place}」へコピーしますか？`, lines, files: some(p.renamed.map(([a, b]) => `${a} → ${b}`)), ok: 'コピーする', danger: false }
  if (p.raws.length) {
    const off = p.free !== null && p.bytes + p.raw_bytes > p.free
    q.choice = {
      text: `同じ名前のRAW ${p.raws.length}枚（${sizeText(p.raw_bytes)}）も一緒にコピーする`,
      note: off
        ? `同じ名前のRAWが横にある写真があります。RAWも入れると空きが足りないので、一緒にコピーできません（空き ${sizeText(p.free!)}）。`
        : '同じ名前のRAWが横にある写真があります。チェックしなければ、アルバムに入れた物だけをコピーします。',
      files: some(p.raws.map((n) => `${n}（RAW）`)),
      off,
    }
  }
  return q
}

/** Why a photo was not copied. */
function why(t: Trouble): string {
  switch (t.code) {
    case 'gone':
      return '元のファイルがもうありません'
    case 'away':
      return `元のフォルダ「${t.names[0] ?? ''}」が見つかりません（ドライブが外れたか、フォルダが動かされています）`
    case 'changed':
      return 'コピーしている間に、元のファイルが変わりました'
    case 'differs':
      return 'コピーが元と同じになりませんでした'
    case 'date':
      return 'コピー先のディスクでは、このファイルの日付を残せません（古すぎるか、新しすぎる日付です）'
    case 'exists':
      return 'コピー先で空いている名前が見つかりません'
    case 'too-big':
      return 'コピー先のディスクには大きすぎるファイルです'
    case 'full':
      return 'コピー先の空きが足りません'
    case 'dest-away':
      return 'コピー先につながりません'
    default:
      return `エラーが起きました${t.detail ? `（${t.detail}）` : ''}`
  }
}
const list = (names: string[]) => names.map((n) => `「${n}」`).join('、')
/** What was different from when it was ticked. */
function noted(n: { code: string; names: string[] }, copied: boolean): string {
  const what = list(n.names)
  const rest = copied ? '残りをコピーしました' : '残りは、もうコピー先にあります'
  switch (n.code) {
    case 'changed':
      return `${what}は、アルバムに入れた後で変わっていました。今の物をコピーしました`
    case 'added':
      return `${what}が、アルバムに入れた後で増えていました。一緒にコピーしました`
    case 'raw':
      return `RAWの${what}が、アルバムに入れた後で増えていました。RAWはコピーしていません`
    case 'apart':
      return `${what}は、アルバムに入れた後で変わり、写真と組ではなくなっていたので、コピーしていません`
    case 'gone':
      return `${what}は、アルバムに入れた後でなくなっていました。${rest}`
    default:
      return `RAWの${what}は、もうありませんでした。${rest}`
  }
}
const stopped = (t: Trouble, place: string): string => {
  switch (t.code) {
    case 'cancelled':
      return '途中でやめました。'
    case 'full':
      return `「${place}」の空きがなくなったので、途中で止まりました。`
    case 'dest-away':
      return `「${place}」につながらなくなったので、途中で止まりました。`
    default:
      return `「${place}」に書き込めないので、途中で止まりました${t.detail ? `（${t.detail}）` : ''}。`
  }
}

/** The result: a line if all went as said, else a list to read (`files`). */
export function copyResult(d: CopyDone, place: string): { title: string; text: string; files: string[]; bad: boolean } {
  const of = (s: CopyState) => d.items.filter((i) => i.state === s)
  const [copied, already, failed, left] = [of('copied'), of('already'), of('failed'), of('left')]
  const parts: string[] = []
  if (d.trouble) parts.push(stopped(d.trouble, place))
  if (copied.length) parts.push(`${count(copied.length, d.files)}を「${place}」へコピーしました。`)
  else if (!already.length) parts.push('1枚もコピーしていません。')
  if (already.length) parts.push(`${already.length}枚は、もう同じ物があったのでコピーしていません。`)
  if (failed.length) parts.push(`${failed.length}枚はコピーできませんでした。`)
  if (left.length) parts.push(`${left.length}枚はまだコピーしていません。`)
  const stays = failed.flatMap((i) => i.stays)
  if (stays.length) parts.push(`${list(stays)}は、コピーの途中で元のファイルがなくなったので、コピーした物をコピー先に残しました（中身は確かめてあります）。`)
  if (failed.length || left.length) parts.push(`${stays.length ? 'ほかに' : ''}作りかけのファイルは残していません。もう一度「ダウンロード」で同じフォルダを選ぶと、残りだけをコピーします。`)
  const files = [
    ...failed.map((i) => `✕ ${i.names.map((n) => n[0]).join('、')}：${why(i.trouble!)}`),
    ...left.map((i) => `－ ${i.names.map((n) => n[0]).join('、')}：まだです`),
    ...copied.flatMap((i) => i.notes.map((n) => `！ ${noted(n, true)}`)),
    ...already.flatMap((i) => i.notes.filter((n) => n.code !== 'changed' && n.code !== 'added').map((n) => `！ ${noted(n, false)}`)),
    ...copied.flatMap((i) => i.names.filter(([a, b]) => a !== b).map(([a, b]) => `${a} → ${b}`)),
  ]
  // ("nothing is left" cannot be said of a drive that is not there)
  if (d.trouble?.code === 'dest-away') parts[parts.length - 1] = '作りかけのファイルが残っていれば、つなぎ直してからの次の操作で片付けます。'
  const bad = !!d.trouble || failed.length > 0
  const title = bad ? 'コピーできなかった写真があります' : copied.length ? 'コピーしました' : 'もう同じ物がありました'
  return { title, text: parts.join(''), files: some(files), bad }
}

export const notCopied = (t: Trouble): string => {
  if (t.code === 'away') return 'コピーしませんでした：コピー先のフォルダにつながりません。'
  return `コピーしませんでした：${troubleText(t)}`
}
export const notPicked = (name: string, t: Trouble): string => `「${name}」を一時アルバムに入れられませんでした：${troubleText(t)}`
