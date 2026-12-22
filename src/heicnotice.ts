// Windows without Microsoft's HEIF / HEVC extensions cannot make HEIC thumbnails.
// The app does not read those files then (no network traffic); this decides the
// one-time notice that tells which extension to install.

/** From the backend command `heic_support`. */
export type HeicStatus =
  | 'ok'
  | 'missing_heif'
  | 'missing_hevc'
  /** the check failed with "initialisation failed" while making the decoder: probably HEIF (or HEVC) missing */
  | 'maybe_missing'
  /** the same, while getting the pixels: perhaps HEVC missing */
  | 'maybe_hevc'
  | 'failed'
  | 'unsupported'
export type HeicSupport = { status: HeicStatus; detail: string; code: string }
export type StoreProduct = 'heif' | 'hevc'
export type HeicNotice = { text: string; stores: StoreProduct[] }

/** Same extensions the backend treats as HEIC (`listing::image_kind`). */
export const isHeic = (name: string) => /\.(heic|heif|hif)$/i.test(name)

export const storeFailedText = 'Microsoft Store を開けませんでした。Store アプリで拡張機能の名前を検索してください。'

export const storeLabel: Record<StoreProduct, string> = {
  heif: 'HEIF 画像拡張機能',
  hevc: 'HEVC ビデオ拡張機能',
}

/** The notice to show for a folder with these file names, or null. */
export function heicNotice(support: HeicSupport, names: string[]): HeicNotice | null {
  const { status, detail, code } = support
  // 'unsupported': a system with nothing to install (not macOS / Windows).
  if (status === 'ok' || status === 'unsupported' || !names.some(isHeic)) return null
  const after = 'を Microsoft Store から入れて、このアプリを開き直してください。'
  switch (status) {
    case 'missing_heif':
      return {
        text: `HEIC（iPhone の写真）のサムネイルを出すには、「${storeLabel.heif}」と「${storeLabel.hevc}」${after}`,
        stores: ['heif', 'hevc'],
      }
    case 'missing_hevc':
      return {
        text: `HEIC（iPhone の写真）のサムネイルを出すには、「${storeLabel.hevc}」${after}`,
        stores: ['hevc'],
      }
    case 'maybe_missing':
      return {
        text:
          `HEIC（iPhone の写真）のサムネイルを作れませんでした。「${storeLabel.heif}」（無料）か「${storeLabel.hevc}」が入っていないかもしれません。` +
          `まず「${storeLabel.heif}」を入れて、アプリを開き直してください（${code || detail}）。`,
        stores: ['heif', 'hevc'],
      }
    case 'maybe_hevc':
      return {
        text: `HEIC（iPhone の写真）のサムネイルを作れませんでした。「${storeLabel.hevc}」が入っていないかもしれません（${code || detail}）。`,
        stores: ['hevc'],
      }
    case 'failed':
      // Not blamed on an extension: the cause is unknown, so no Store button.
      return {
        text: `この Windows では HEIC（iPhone の写真）のサムネイルを作れませんでした（${detail || '原因不明'}）。`,
        stores: [],
      }
  }
}
