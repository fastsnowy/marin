<p align="center">
  <img src="docs/assets/banner.png" alt="marin" width="100%">
</p>

<p align="center">
  <a href="https://github.com/fastsnowy/marin/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/fastsnowy/marin/ci.yml?branch=main&style=flat-square&label=CI" alt="CI"></a>
  <a href="https://github.com/fastsnowy/marin/releases"><img src="https://img.shields.io/github/v/release/fastsnowy/marin?style=flat-square" alt="Release"></a>
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Windows-555555?style=flat-square" alt="macOS | Windows">
  <img src="https://img.shields.io/badge/Rust-1.100-000000?style=flat-square&logo=rust&logoColor=white" alt="Rust 1.100">
  <img src="https://img.shields.io/badge/UI-GPUI-084CCF?style=flat-square" alt="GPUI">
  <img src="https://img.shields.io/badge/FFmpeg-9.1-007808?style=flat-square&logo=ffmpeg&logoColor=white" alt="FFmpeg 9.1">
  <img src="https://img.shields.io/badge/Plugins-JS%20%2F%20TS-3178C6?style=flat-square&logo=typescript&logoColor=white" alt="Plugins: JS / TS">
</p>

<p align="center">
  日本語 | <a href="README.en.md">English</a>
</p>

[Mirakurun](https://github.com/Chinachu/Mirakurun) サーバーにつないで地デジ・BS・CS を見る、デスクトップ向けの DTV アプリです。

![プレーヤー](docs/assets/screenshots/player.png)

## 機能

| 機能 | 内容 |
|---|---|
| 視聴 | ライブ放送、ローカルの `.ts` ファイル、EPGStation / KonomiTV の録画番組 |
| タイムシフト | ライブ中の一時停止・巻き戻し |
| 字幕 | ARIB 字幕の表示。音声・字幕トラックの切替 |
| 録画 | 視聴中のチャンネルを、画面に映っている位置から `.ts` に保存。チューナーを追加で使わない。番組終了で自動停止できる |
| キャプチャ | 再生を止めずに 1 フィールド単位でフレームを選び、PNG / JPEG で保存・コピー。字幕の焼き込みに対応 |
| 番組表 | 地デジ / BS / CS を別ウィンドウで表示。プリセット・ジャンル絞り込み・検索。EPGStation / KonomiTV への録画予約 |
| ライブラリ | 録画（ローカル / EPGStation / KonomiTV）とキャプチャをシリーズごとに一覧 |
| チャプター | KonomiTV の CM 区間、またはローカル `.ts` と同名のチャプターファイル（OGM / `.edl` など）から作成。CM スキップ |
| プラグイン | TypeScript / JavaScript で機能を追加。npm パッケージも使える。URL・zip・ドラッグ＆ドロップでインストール |

| 番組表 | キャプチャ |
|---|---|
| ![番組表](docs/assets/screenshots/guide.png) | ![キャプチャ](docs/assets/screenshots/capture.png) |
| **ライブラリ** | **設定** |
| ![ライブラリ](docs/assets/screenshots/library.png) | ![設定](docs/assets/screenshots/settings.png) |

> [!NOTE]
> スクリーンショットは実際の Mirakurun に接続して撮影したものです。放送映像にはモザイクをかけています。

## 必要なもの

- チューナー付きの [Mirakurun](https://github.com/Chinachu/Mirakurun) サーバー（同じネットワーク上）
- macOS（Apple Silicon）または Windows（x86_64）
- 録画番組の再生・録画予約を使う場合は [EPGStation](https://github.com/l3tnun/EPGStation) v2 か [KonomiTV](https://github.com/tsukumijima/KonomiTV)

> [!IMPORTANT]
> marin 自体に予約録画の機能はありません。marin で録画できるのは視聴中のチャンネルだけです。予約は EPGStation か KonomiTV（EDCB バックエンドのみ）に登録します。

## クイックスタート

1. [Releases](https://github.com/fastsnowy/marin/releases) からパッケージをダウンロードします。
   - **macOS:** `marin-v<version>-macos-arm64.dmg` を開き、`marin.app` を `Applications` にドラッグ
   - **Windows:** `marin-v<version>-windows-x86_64.zip` を展開し、`marin.exe` を起動
2. 歯車アイコンから設定を開き、**接続・録画サーバー** に Mirakurun の URL（例: `http://192.168.1.10:40772`）を入れ、「接続テスト＆適用」を押します。EPGStation / KonomiTV も同じページで設定します。
3. 必要なら **プラグイン** の URL 欄に `https://github.com/fastsnowy/marin/releases` を貼り、「GitHub から追加」で同梱プラグインを入れます。

> [!WARNING]
> macOS 版は Ad-hoc 署名のみで、公証を受けていません。Gatekeeper に止められたら、右クリック →「開く」か、次を実行します。
>
> ```bash
> xattr -dr com.apple.quarantine /Applications/marin.app
> ```

> [!TIP]
> ダウンロードしたファイルは `SHA256SUMS.txt` で検証できます。

コマンドラインからも起動できます。

```bash
marin --mirakurun http://192.168.1.10:40772   # Mirakurun に接続
marin path/to/recording.ts                    # ローカルの MPEG-TS を再生
```

| 保存先 | macOS | Windows |
|---|---|---|
| 録画 | `~/Movies/marin` | `~/Videos/marin` |

### キー操作

操作はすべてマウスでできます。映像の上でマウスを動かすと操作バーが出ます。キーは設定の **ホットキー** で変更できます。

| キー | 動作 |
|---|---|
| `Space` | 再生 / 一時停止 |
| `↑` / `↓` | チャンネル切替 |
| `G` | 番組表（`/` 検索、`Tab` 放送波切替、`Home` 現在時刻） |
| `L` | ライブラリ |
| `C` | キャプチャ（`←` / `→` 1 フィールド、`PgUp` / `PgDn` ±1 秒、`Enter` 保存） |
| `R` | 録画を開始 / 停止 |
| `I` | 番組情報 |
| `[` / `]` | 前 / 次のチャプター |
| `T` | 最前面に固定 |
| `Cmd+O` / `Ctrl+O` | TS ファイルを開く |
| `Esc` | パネル・ウィンドウを閉じる |

## プラグイン

設定の **プラグイン** から、GitHub のリンク（`owner/repo`、`tree`、`/releases`）、`.zip` への直接リンク、ファイル選択、ドラッグ＆ドロップのいずれかで追加し、スイッチで有効にします。

> [!NOTE]
> インストール前に、見つかったプラグインと要求する権限が一覧に出ます。同じ ID のプラグインは上書き更新され、設定は引き継がれます。

| プラグイン | 種別 | 内容 |
|---|---|---|
| `syobocal-enricher` | 番組情報 | しょぼいカレンダーから作品名・話数・タグを補完 |
| `lgd-delogo` | 画像処理 | AviUtl の `.lgd` / `.lgd2` で半透明の局ロゴを除去 |
| `eagle-sink` | 送信 | キャプチャを Eagle に登録 |

自作するときは `npx marin-plugin-sdk init <id>` でプロジェクトを作成し、`npm install && npm run install-dev` でビルド済みの marin にリンクして検証できます（marin のソースコードや Rust 環境は不要です。ビルドなしの `--template minimal` もあります）。[docs/plugins.md](docs/plugins.md)（英語）を参照してください。

## ソースからのビルド

Rust 1.100.1（`rust-toolchain.toml` で固定）と FFmpeg 9.1 が必要です。

```bash
brew install ffmpeg pkg-config        # macOS
cargo build --release -p marin-app    # アプリ本体
scripts/build-plugins.sh              # 同梱プラグインを plugins/dist/ にまとめる
scripts/make-fixture.sh fixtures/sample.ts
scripts/make-tot-fixture.sh fixtures/sample.ts fixtures/sample_tot.ts
cargo test --workspace                # 上で作ったフィクスチャを使う
```

> [!TIP]
> 開発には Homebrew の FFmpeg で足ります。リリース版と同じ LGPL の FFmpeg でビルドするときは `scripts/build-ffmpeg.sh macos <prefix>` を実行し、`PKG_CONFIG_PATH=<prefix>/lib/pkgconfig` を設定します。

## ドキュメント

ドキュメントは英語です。

| ガイド | 内容 |
|---|---|
| [Plugins](docs/plugins.md) | 拡張ポイント、ホスト API、マニフェストと権限、TypeScript、インストールと配布 |
| [Plan](docs/plan.md) | 各スライスで確かめたことと、その確認方法 |
| [Decisions](docs/decisions.tsv) | 設計判断とその根拠（日付付き） |
| [Evidence](docs/evidence/) | 判断の根拠になった計測とスクリーンショット |

## 謝辞

marin は次のプロジェクトとサービスを利用しています。

**連携するサーバー・サービス**

| プロジェクト | 用途 |
|---|---|
| [Chinachu/Mirakurun](https://github.com/Chinachu/Mirakurun) | チューナーサーバー。放送の受信と番組情報 |
| [l3tnun/EPGStation](https://github.com/l3tnun/EPGStation) | 録画番組の再生、録画予約 |
| [tsukumijima/KonomiTV](https://github.com/tsukumijima/KonomiTV) | 録画番組の再生、CM 区間のチャプター、録画予約 |
| [xtne6f/EDCB](https://github.com/xtne6f/EDCB) | KonomiTV 経由の録画予約のバックエンド |
| [しょぼいカレンダー](https://cal.syoboi.jp/) | `syobocal-enricher` の番組情報 |
| [Eagle](https://eagle.cool/) | `eagle-sink` の送信先 |

**ライブラリ・素材**

| プロジェクト | 用途 |
|---|---|
| [zed-industries/zed](https://github.com/zed-industries/zed/tree/main/crates/gpui)（GPUI） | UI フレームワーク |
| [FFmpeg/FFmpeg](https://github.com/FFmpeg/FFmpeg) / [zmwangx/rust-ffmpeg](https://github.com/zmwangx/rust-ffmpeg) | 映像・音声のデコード（LGPL ビルドを同梱） |
| [bellard/quickjs](https://github.com/bellard/quickjs) / [DelSkayn/rquickjs](https://github.com/DelSkayn/rquickjs) | プラグインの実行 |
| [alangpierce/sucrase](https://github.com/alangpierce/sucrase) | TypeScript プラグインの変換（[同梱](crates/marin-plugin-host/vendor/README.md)） |
| [RustAudio/cpal](https://github.com/RustAudio/cpal) | 音声出力 |
| [linebender/resvg](https://github.com/linebender/resvg) | 字幕焼き込みの描画 |
| [lucide-icons/lucide](https://github.com/lucide-icons/lucide) | アイコン（[ISC License](crates/marin-app/assets/icons/LICENSE)） |

その他の依存クレートのライセンスは、リリースアーカイブ内の `THIRD-PARTY-NOTICES.txt` にあります。
