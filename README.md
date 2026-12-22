# PonPonThumbs（ポンポンサムズ）

<img src="src-tauri/icons/128x128@2x.png" width="128" alt="PonPonThumbs のアイコン">

フォルダの中の写真のサムネイルを、とにかく速く一覧するアプリです。
ルーターに挿したHDDなど、**ネットワーク越しの、1000枚近いフォルダ**で速く動くように作っています。

- 写真のフォルダには**読むだけ**です。書き込み・変更・移動・削除はしません（隠しファイルも作りません）。
- サムネイルはこのパソコンの中（キャッシュ）に保存します。上限は 2GB で、古いものから自動で消えます。
- 写真をクリックすると、OS標準のアプリ（Macならプレビュー、Windowsならフォト）で開きます。

## ダウンロード

[Releases](https://github.com/migifun/PonPonThumbs/releases) の最新版から、使うパソコンに合うファイルを選びます。

| パソコン | ファイル |
|---|---|
| Mac（Apple シリコン・Intel どちらも） | `PonPonThumbs_<版>_mac.dmg` または `…_mac.zip` |
| Windows 10 / 11（64ビット） | `PonPonThumbs_<版>_windows_x64-setup.exe` |

### 初めて開くとき

このアプリは Apple や Microsoft の「署名」をしていないため、初めて開くときに警告が出ます。

まず、dmg を開いて PonPonThumbs を「アプリケーション」フォルダにドラッグします（zip のときはダブルクリックで展開してから移します）。

**Mac（macOS 15 Sequoia 以降）**

右クリック→「開く」では開けません。次の順に進めます。

1. PonPonThumbs をダブルクリックします。「開けません」という警告が出たら、**「完了」**を押します（「ゴミ箱に入れる」は押さないでください）。
2. **システム設定 →「プライバシーとセキュリティ」**を開き、下のほうの「セキュリティ」にある PonPonThumbs の**「このまま開く」**を押します。
3. もう一度確認が出るので**「このまま開く」**を押し、パスワード（または Touch ID）で許可します。

**Mac（macOS 14 Sonoma 以前）**

1. PonPonThumbs を**右クリック（control＋クリック）→「開く」**を選びます。
2. 確認が出たら、もう一度**「開く」**を押します。

どちらも、2回目からは普通にダブルクリックで開けます。

**Windows**

1. `…-setup.exe` をダブルクリックします。
2. 「Windows によって PC が保護されました」（SmartScreen）と出たら、**「詳細情報」→「実行」**を押します。
3. インストールはこのユーザーだけに入り、管理者の権限はいりません。

## 使い方

1. 左上の「フォルダを選ぶ」で、写真の入ったフォルダ（HDDのフォルダなど）を選びます。
   ウィンドウにフォルダをドラッグ＆ドロップしても開けます。
2. 左のツリーや、一覧の中のフォルダをクリックすると、そのフォルダに移ります。「↑」でひとつ上へ。
3. 右上のスライダーでサムネイルの大きさを変えられます。「↻」で読み直します。
4. 上の行に「一覧 ○秒」「サムネイル ○ / ○」「○枚 ✓ ○秒」と、かかった時間が出ます。
5. 動画（MOV / MP4 / M4V、Live Photo の .MOV も）は ▶ と長さのついたマスで出ます。クリックすると QuickTime などで開きます。
   動画の絵は、写真のサムネイルが全部できてから、動画の最初の1コマだけを読んで作ります（1本あたり約0.2〜0.35MB）。
6. フォルダ名の横の丸は、そのフォルダのサムネイルがキャッシュにどれだけあるかです（そのフォルダの写真と動画だけ。サブフォルダは含みません）。
   ● 緑 = 全部キャッシュ済み（すぐ見られる）、◐ 黄 = 一部だけ、○ = まだ。
   前に見たときの状態で、HDDには問い合わせません。左のツリー・一覧の中のフォルダ・上の行（今のフォルダ）に出ます。

Mac で初めてネットワークのドライブを開くとき、macOS が「ネットワーク上のボリュームにあるファイルへのアクセス」を
求めてくることがあります。「許可」を押してください。
Windows では `\\サーバー名\共有名` のネットワークの場所も、ドライブ文字（`Z:` など）をつけたものも開けます。

次に起動したときは、前回のフォルダが開きます。

### Windows 版について

- **HEIC（iPhone の写真）**のサムネイルを出すには、Microsoft Store の「HEIF 画像拡張機能」と「HEVC ビデオ拡張機能」が要ります（パソコンによっては最初から入っています）。
  無いときは HEIC は読まずに形式名のマスにして、HEIC のあるフォルダを開いたときに、どちらを入れればよいかを一度だけ出します。入れたら、アプリを開き直してください。
- **動画の絵**は Windows の復号器で作ります。H.264（Android や古い iPhone の動画）は最初から入っています。HEVC（今の iPhone の動画）には「HEVC ビデオ拡張機能」が要ります。
  無いときは ▶ と長さだけになり、あとで入れれば、次にそのフォルダを開いたときに絵が作られます。
- Windows 版は自動のビルドとテストだけで確かめていて、Windows の実機ではまだ確かめていません。

今後の方針は [DESIGN.md](DESIGN.md) の「Windows 版の方針」にあります。

## 自分でビルドする

必要なもの：Node.js 22.6 以上、Rust（rustup）。
Mac は Xcode のコマンドラインツール、Windows は Visual Studio Build Tools（「C++ によるデスクトップ開発」）も必要です。

```sh
npm install
npm run tauri build -- --bundles app    # Mac → src-tauri/target/release/bundle/macos/PonPonThumbs.app
npm run tauri build -- --bundles nsis   # Windows → src-tauri/target/release/bundle/nsis/PonPonThumbs_<版>_x64-setup.exe
npm run tauri dev                       # 開発用に起動（変更すると自動で作り直す）
```

テスト：

```sh
npm test                       # 画面側
(cd src-tauri && cargo test)   # Rust 側
```

GitHub Actions のテスト（`ci.yml`）は Windows だけで動きます。Mac のテストは、PR を出す前に手元の Mac で上の2つを動かしてください。

### リリースの作り方

1. `src-tauri/tauri.conf.json`・`package.json`・`src-tauri/Cargo.toml` の版をそろえて上げ、PR で main に入れます。
2. main のそのコミットに `v0.3.0` のようなタグをつけて push します。
3. GitHub Actions（`.github/workflows/release.yml`）が、版がそろっていてタグのコミットが main にあるかを確かめます。そのあと Mac（テストのあとにビルド）と Windows のアプリを作り、**下書き**のリリースに3つのファイルを付けます。このワークフローはタグのときだけ動きます。
   - Mac のマシンが空かずに止まったときなど、途中で失敗したときは、その実行の「Re-run failed jobs」を押します（やり直せるのは、最初の実行から30日以内です）。できあがっていた方（Windows など）は作り直さずにそのファイルを使い、同じ下書きにそろえます（公開済みのリリースは変えません）。
   - 3つそろったかは、実行の最後の「The draft has the three files」が通ったかで分かります。手で見るときは次のとおりです。
     ```sh
     gh release view v0.3.0 --json isDraft,assets --jq '.isDraft, .assets[].name'
     ```
     `PonPonThumbs_<版>_mac.dmg`・`_mac.zip`・`_windows_x64-setup.exe` の3つが出れば、そろっています。
4. 下書きの文章（元は `.github/release-notes.md`）を確かめ、「この版でできること」を書き直してから「Publish」を押します。

## 速さを調べるための道具

キャッシュを使わずに、フォルダの一覧とサムネイル作成だけを計る道具です（写真は読むだけ、どこにも書き込みません）。

```sh
cd src-tauri
cargo run --release --example bench -- "/Volumes/photos/album" 4
```

最後の数字は同時に読む数です。ネットワークの遅さをこのMacでまねるときは
`PV_SIMULATE_NET=20,3`（毎秒20MB、待ち時間3ミリ秒）を前につけます。
ルーターのHDDのように「ファイルの大きさを聞くと1枚ごとに待たされる」のをまねるときは `PV_SIMULATE_STAT_MS=40` です。

## キャッシュの場所

- Mac: `~/Library/Caches/fun.migi.ponponthumbs/cache.sqlite3`
- Windows: `%LOCALAPPDATA%\fun.migi.ponponthumbs\cache.sqlite3`
- アプリ左下の「消す」で空にできます（写真そのものは消えません）。

## 対応している形式

| 形式 | サムネイルの作り方 |
|---|---|
| JPEG | 写真に入っている小さなサムネイル（EXIF）を、先頭の32KBほどだけ読んで使う。ないときは全体を読む |
| HEIC（iPhone） | ファイルの中の小さなサムネイル画像だけを読んで（約0.1MB）、OS の仕組み（Mac は ImageIO、Windows は WIC と Microsoft の拡張機能）で開く。ないときは全体を読む |
| PNG / GIF / WebP / BMP / TIFF | 全体を読む（後回しにして、見えているものを優先） |

詳しい作りは [DESIGN.md](DESIGN.md)、技術の選び方は [TECH_SELECTION.md](TECH_SELECTION.md) を見てください。

## ライセンス

MIT License（[LICENSE](LICENSE)）
