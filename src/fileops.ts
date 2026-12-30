// What is asked and said when photos are moved or deleted (the work itself is in
// the backend, ops.rs). Only texts here.

export type Role = 'photo' | 'video' | 'edits' | 'raw'
export type Plan = {
  id: number
  files: { name: string; role: Role }[]
  /** same name, not taken along */
  left: string[]
  /** RAW files of the same name, taken along only if the user says so */
  raws: string[]
  /** ...of these, those whose name is taken at the destination */
  raws_taken: string[]
  /** deleting: for good, there is no trash here */
  forever: boolean
  /** ...because the trash has just refused these; the others go there if it takes them */
  refused: string[]
}
export type Trouble = { code: string; names: string[]; detail: string }
export type Outcome = {
  trouble: Trouble | null
  moved: [string, string][]
  both: [string, string][]
  removed: string[]
  /** ...those of them that are in the trash */
  trashed: string[]
  kept: string[]
  undo: boolean
}
export type Question = {
  title: string
  lines: string[]
  files: string[]
  /** the button that does it */
  ok: string
  /** red */
  danger: boolean
  /** nothing to decide: one button, with this text */
  only?: string
  /** something to tick (never ticked beforehand), and what it is about */
  choice?: { text: string; note: string; files: string[]; off: boolean }
}

const ROLE: Record<Role, string> = { photo: '写真', video: '動画', edits: '編集の記録', raw: 'RAW' }
const base = (p: string) => p.slice(Math.max(p.lastIndexOf('/'), p.lastIndexOf('\\')) + 1)
const listed = (names: string[]) => names.map((n) => `「${n}」`).join('、')

/** "写真1枚", "動画1本", "Live Photos 1枚（写真と動画の2ファイル）" */
export function countText(files: Plan['files']): string {
  const has = (r: Role) => files.some((f) => f.role === r)
  if (has('photo') && has('video')) return `Live Photos 1枚（${files.map((f) => ROLE[f.role]).join('と')}の${files.length}ファイル）`
  const what = has('photo') ? '写真1枚' : has('raw') ? 'RAW 1枚' : '動画1本'
  const more = [has('edits') && ROLE.edits, has('photo') && has('raw') && ROLE.raw].filter(Boolean)
  return more.length ? `${what}（${more.join('と')}も合わせて${files.length}ファイル）` : what
}

/** The plan with the RAW files of the same name, once the user has said so. */
export const withRaws = (p: Plan): Plan => ({ ...p, files: [...p.files, ...p.raws.map((name) => ({ name, role: 'raw' as const }))], raws: [] })

/** RAW files beside the photo: always said, and never taken along unless ticked. */
function rawChoice(p: Plan, doing: string): Pick<Question, 'choice'> {
  if (!p.raws.length) return {}
  const text = `同じ名前のRAW${listed(p.raws)}も${doing}`
  const off = p.raws_taken.length > 0
  const note = off
    ? `移動先に同じ名前の${listed(p.raws_taken)}があるので、RAWは一緒に移動できません。RAWは今のフォルダに残ります。`
    : '同じ名前のRAWが横にあります。チェックしなければ、RAWは今のフォルダに残ります。'
  return { choice: { text, note, files: p.raws.map((n) => `${n}（RAW）`), off } }
}

function common(p: Plan): Pick<Question, 'files'> & { extra: string[] } {
  const one = p.files.length === 1
  return {
    files: p.files.map((f) => (one ? f.name : `${f.name}（${ROLE[f.role]}）`)),
    extra: p.left.length ? p.files[0]?.role === 'raw' ? [`同じ名前の${listed(p.left)}は、そのまま残します。`] : [`同じ名前の${listed(p.left)}は、組になったファイルと確かめられないので、そのまま残します。`] : [],
  }
}

/** Where a folder is, from the folder opened down: "写真 › 2024 › 旅行". */
export function placeText(path: string, root: string | null): string {
  const cut = (p: string) => p.split(/[\\/]/).filter(Boolean)
  const [all, top] = [cut(path), cut(root ?? '')]
  const inRoot = top.length > 0 && top.every((x, i) => x === all[i])
  return (inRoot ? all.slice(top.length - 1) : all).join(' › ')
}

export function moveQuestion(p: Plan, dest: string, place: string): Question {
  const { files, extra } = common(p)
  return { title: `「${dest}」へ移動しますか？`, lines: [`${countText(p.files)}を移動します。実際のファイルが動きます。`, `移動先：${place}`, ...extra], files, ok: '移動する', danger: false, ...rawChoice(p, '一緒に移動する') }
}

/** A part went to the trash before the trash refused the rest. */
export const halfText = (trashed: string[]) => (trashed.length ? `${listed(trashed)}はゴミ箱に入れました。` : '')
export const stayText = (p: Plan) => `${listed(p.files.map((f) => f.name))}は消さずに残しました。`

export function deleteQuestion(p: Plan, trashed: string[] = []): Question {
  const { files, extra } = common(p)
  if (!p.forever) return { title: 'ゴミ箱に入れますか？', lines: [`${countText(p.files)}をゴミ箱に入れます。`, ...extra], files, ok: 'ゴミ箱に入れる', danger: true, ...rawChoice(p, '一緒にゴミ箱に入れる') }
  const others = p.refused.length > 0 && (p.raws.length > 0 || p.files.some((f) => !p.refused.includes(f.name)))
  return {
    title: '完全に消えて、元に戻せません',
    lines: [
      p.refused.length ? `${halfText(trashed)}${listed(p.refused)}はゴミ箱に入れられませんでした。` : 'この場所（ルーターにつないだHDDなど）ではゴミ箱が使えません。',
      `「完全に消す」を押すと、${countText(p.files)}のファイルそのものが消えます。元に戻す方法はありません。`,
      ...(others ? ['ゴミ箱に入れられるファイルがあれば、それは消さずにゴミ箱に入れます。'] : []),
      ...extra,
    ],
    files,
    ok: '完全に消す',
    danger: true,
    ...rawChoice(p, '一緒に完全に消す'),
  }
}

/** Why it was not done. */
export function troubleText(t: Trouble): string {
  const n = listed(t.names)
  switch (t.code) {
    case 'gone':
      return `${n}はもうありません（ほかで移動か削除されたようです）。`
    case 'changed':
      return `${n}は、一覧に出した後で変わっています。`
    case 'exists':
      return `移動先に同じ名前の${n}があります。`
    case 'differs':
      return `${n}のコピーが元と同じになりませんでした。`
    case 'cancelled':
      return '途中でやめました。'
    case 'away':
      return `フォルダ${n}につながりません。`.replace('フォルダ「', '「')
    case 'outside':
      return '開いているフォルダの外なので、操作できません（そのフォルダを開くとできます）。'
    case 'same':
      return 'もうそのフォルダにあります。'
    case 'kind':
      return '写真と動画だけを操作できます。'
    case 'busy':
      return 'ほかの移動・削除・コピーが終わるまでお待ちください。'
    case 'full':
      return '移動先の空きが足りません。'
    case 'date':
      return `移動先のディスクでは、${n}の日付を残せません（古すぎるか、新しすぎる日付です）。`
    case 'too-big':
      return `${n}は、移動先のディスクには大きすぎます。`
    case 'expired':
      return '確認した内容が古くなりました。もう一度やり直してください。'
    case 'no-bin':
      return `${n || 'このファイル'}はゴミ箱に入れられませんでした。`
    case 'nothing':
      return '元に戻せる移動はありません。'
    default:
      return `${n}でエラーが起きました${t.detail ? `（${t.detail}）` : ''}。`
  }
}

/** Nothing was done at all. */
export const notDone = (what: 'move' | 'undo' | 'delete', t: Trouble) =>
  `${{ move: '移動しませんでした', undo: '元に戻しませんでした', delete: '削除しませんでした' }[what]}：${troubleText(t)}`

/** The result, said once it is over. */
export function outcomeText(what: 'move' | 'undo' | 'delete', o: Outcome, plan: Plan | null, dest: string): string {
  const files = plan ? countText(plan.files) : `${o.moved.length}ファイル`
  const t = o.trouble
  if (what === 'delete') {
    // By what became of each file, not by what was planned.
    const erased = o.removed.filter((x) => !o.trashed.includes(x)).map(base)
    if (!t && !erased.length) return `${files}をゴミ箱に入れました。`
    if (!t && !o.trashed.length) return `${files}を完全に消しました。`
    if (t && !o.removed.length) return notDone(what, t)
    const did = `${erased.length ? `${listed(erased)}を完全に消しました。` : ''}${halfText(o.trashed.map(base))}`
    return t ? `一部だけ終わりました：${did}${listed(o.kept.map(base))}は残っています。${troubleText(t)}` : did
  }
  if (!t) return what === 'undo' ? '移動を元に戻しました。' : `${files}を「${dest}」へ移動しました。`
  if (o.both.length) {
    const from = listed(o.both.map((x) => base(x[0])))
    return `移動先には全部そろっていますが、元のフォルダの${from}を消せず、両方にあります。${troubleText(t)}`
  }
  if (o.moved.length && !o.kept.length) return `${listed(o.moved.map((x) => base(x[1])))}は移動先にあります。${troubleText(t)}`
  if (o.moved.length) {
    return `途中で止まり、別々のフォルダに分かれました。移動先：${listed(o.moved.map((x) => base(x[1])))}、元のまま：${listed(o.kept.map(base))}。${troubleText(t)}`
  }
  return notDone(what, t)
}
