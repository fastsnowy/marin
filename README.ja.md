# marin

[English](README.md) | 日本語

![Rust 1.100](https://img.shields.io/badge/Rust-1.100-000000?style=flat-square&logo=rust&logoColor=white)
![GPUI](https://img.shields.io/badge/UI-GPUI-084CCF?style=flat-square)
![FFmpeg 9.1](https://img.shields.io/badge/FFmpeg-9.1-007808?style=flat-square&logo=ffmpeg&logoColor=white)
![Plugins: JS / TS](https://img.shields.io/badge/Plugins-JS%20%2F%20TS-3178C6?style=flat-square&logo=typescript&logoColor=white)
![macOS | Windows](https://img.shields.io/badge/platform-macOS%20%7C%20Windows-555555?style=flat-square)
[![CI](https://img.shields.io/github/actions/workflow/status/howamun-day/marin/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/howamun-day/marin/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/howamun-day/marin?style=flat-square)](https://github.com/howamun-day/marin/releases)

Mirakurun のテレビを見ながら、放送ストリームからアニメのフレームをコマ単位でキャプチャするデスクトップアプリです。キャプチャ中も再生は止まりません。

> [!NOTE]
> marin は視聴アプリです。チューナー付きの Mirakurun サーバーが同じネットワークに必要です。録画できるのは視聴中のチャンネルだけで、予約録画はありません。macOS 版は Ad-hoc 署名のみで、公証は受けていません。

| 項目 | 実装 |
|---|---|
| 再生 | FFmpeg でデコード、`bwdif` で 59.94p にデインターレース、`cpal` の音声クロックで A/V 同期。ストリーム開始から約 0.2〜0.6 秒で最初の映像を表示 |
| ソース | Mirakurun の REST、TS ストリーム、SSE イベント（`reqwest`、rustls + ring） |
| タイムシフト | 512 MB〜4 GB のディスクリングバッファと PTS / TOT インデックス。ライブ中に巻き戻せる |
| キャプチャ | バッファ上の別ウィンドウ、フィルムストリップで 1 フィールド単位に移動、BT.709 リミテッドレンジから RGB、Lanczos で 1920×1080、iTXt メタデータ付き PNG または JPEG、クリップボードへコピー |
| 録画 | 録画ボタン（または `R`）で、画面に映っているフレームから停止かチャンネル切替までの MPEG-TS を `.ts` ファイルに保存。タイムシフトバッファからコピーするので、チューナーのストリームを追加で使わない。保存先は `~/Movies/marin`（macOS）か `~/Videos/marin`、ファイル名は `YYYY-MM-DD HHMM <放送局> <番組名>.ts`。設定の「キャプチャ」→「番組終了で録画を停止」をオンにすると、開始時に放送中だった番組の終了で止まる |
| 番組表 | 地デジ / BS / CS、SSE で随時更新、プリセット（放送中・アニメ・新番組）、ジャンル絞り込み、IME 対応検索 |
| UI | GPUI、枠なしの全面映像、ホバーで出る操作バー。マウス中心で、キーボードショートカットもあり |
| プラグイン | `.js` か `.ts` のファイル 1 つを組み込みの QuickJS で実行。画像処理・番組情報補完・送信・オーバーレイ・パネル。権限はマニフェストで宣言。URL・zip・ドラッグ＆ドロップで追加 |
| 対応環境 | macOS（Apple Silicon）、Windows（x86_64）。FFmpeg ライブラリ同梱 |

## クイックスタート

1. [Releases](https://github.com/howamun-day/marin/releases) から環境に合ったパッケージをダウンロードします。
   - **macOS:** `marin-v<version>-macos-arm64.dmg` を開き、`marin.app` を `Applications` フォルダにドラッグします。Gatekeeper に止められたら、右クリック →「開く」か、`xattr -dr com.apple.quarantine /Applications/marin.app` を実行します。
   - **Windows:** `marin-v<version>-windows-x86_64.zip` を展開し、`marin.exe` を起動します。
2. 画面下部の歯車アイコンから設定ウィンドウを開き、**接続** に Mirakurun の URL（例: `http://192.168.1.10:40772`）を入れて「接続を適用」を押します。
3. 必要なら **プラグイン** の URL 欄に `https://github.com/howamun-day/marin/releases` を貼り付け、「URL から追加」で同梱プラグインを入れます。

ダウンロードしたファイルは `SHA256SUMS.txt` で検証できます。

コマンドラインからも起動できます。

```bash
marin --mirakurun http://192.168.1.10:40772   # Mirakurun に接続
marin path/to/recording.ts                    # ローカルの MPEG-TS を再生
```

### キー操作

操作はすべてマウスでできます。映像の上でマウスを動かすと操作バーが出ます。

| キー | 動作 |
|---|---|
| `Space` | 再生 / 一時停止 |
| `↑` / `↓` | チャンネル切替 |
| `C` | キャプチャウィンドウを開く（再生は続く） |
| `R` | 録画を開始 / 停止 |
| `G` | 番組表を開く / 閉じる（`/` 検索、`Tab` 放送波切替、`Home` 現在時刻） |
| `←` / `→` | キャプチャ時に 1 フィールド移動（`PgUp` / `PgDn` で ±1 秒、`Enter` で保存＆コピー） |
| `Esc` | パネル・設定・キャプチャウィンドウを閉じる |

## プラグイン

設定ウィンドウの **プラグイン** から追加します。GitHub のリンク（`owner/repo`、`tree` / `blob` のリンク、`/releases`）か `.zip`・`.js`・`.ts` への直接リンクを貼る、ファイルを選ぶ、プレーヤーか設定ウィンドウにドロップする、のどれかです。見つかったプラグインと要求する権限が一覧に出て、確定するまで何もインストールされません。同じ ID のプラグインは上書き更新され、設定は引き継がれます。

| プラグイン | 種別 | 内容 |
|---|---|---|
| `syobocal-enricher` | 番組情報 | しょぼいカレンダーから作品名・話数・タグを補完 |
| `episode-enricher` | 番組情報 | 番組名から話数を抽出（オフライン） |
| `lgd-delogo` | 画像処理 | AviUtl の `.lgd` / `.lgd2` で半透明の局ロゴを除去 |
| `frame-filters` | 画像処理 | サンプルのフィルタ（反転・黒い矩形） |
| `eagle-sink` | 送信 | キャプチャを Eagle に登録 |
| `program-hud` | オーバーレイ | 番組名・放送局・経過時間を映像の隅に表示 |

自作するならファイルを 1 つ書くだけで、ツールチェーンは要りません。[docs/plugins.md](docs/plugins.md)（英語）を参照してください。

## ソースからのビルド

Rust 1.100.1（`rust-toolchain.toml` で固定）と FFmpeg 9.1 が必要です。macOS では `brew install ffmpeg pkg-config` を先に実行します。開発には Homebrew の FFmpeg で足ります。リリース版と同じ LGPL の FFmpeg でビルドするときは、`scripts/build-ffmpeg.sh macos <prefix>` を実行して `PKG_CONFIG_PATH=<prefix>/lib/pkgconfig` を設定します。

```bash
cargo build --release -p marin-app   # アプリ本体
scripts/build-plugins.sh             # 同梱プラグインを plugins/dist/ にまとめる
scripts/make-fixture.sh fixtures/sample.ts
scripts/make-tot-fixture.sh fixtures/sample.ts fixtures/sample_tot.ts
cargo test --workspace               # 上で作ったフィクスチャを使う
```

## ドキュメント

ドキュメントは英語で書かれています。

| ガイド | 内容 |
|---|---|
| [Plugins](docs/plugins.md) | 拡張ポイント、ホスト API、マニフェストと権限、TypeScript、インストールと配布 |
| [Plan](docs/plan.md) | 各スライスで確かめたことと、その確認方法 |
| [Decisions](docs/decisions.tsv) | 設計判断とその根拠の記録（日付付き） |
| [Evidence](docs/evidence/) | 判断の根拠になった計測とスクリーンショット |

## ライセンス

marin のソースコードは [MIT License](LICENSE) で公開しています。

リリース版のアーカイブには FFmpeg 9.1 の共有ライブラリも入っています。これは [`scripts/build-ffmpeg.sh`](scripts/build-ffmpeg.sh) で `--disable-gpl --disable-nonfree` を指定し、外部ライブラリなしでビルドしたものです。そのため同梱の FFmpeg は LGPL-2.1-or-later で、自分でビルドしたライブラリに差し替えられます。ライセンス文書は各アーカイブの `licenses/`（macOS では `marin.app/Contents/Resources/licenses`）にあります。marin のライセンス、FFmpeg のライセンスとソース tarball の URL・SHA-256、marin に組み込まれた Rust クレートなどサードパーティコードの通知が含まれます。

`crates/marin-app/assets/icons` の Lucide アイコンは [ISC License](crates/marin-app/assets/icons/LICENSE) です。同梱の sucrase については [`crates/marin-plugin-host/vendor/README.md`](crates/marin-plugin-host/vendor/README.md) を参照してください。
