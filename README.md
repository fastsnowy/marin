<p align="center">
  <img src="docs/assets/banner.png" alt="marin" width="100%">
</p>

<p align="center">
  <a href="https://github.com/fastsnowy/marin/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/fastsnowy/marin/ci.yml?branch=main&style=flat-square&label=CI" alt="CI"></a>
  <a href="https://github.com/fastsnowy/marin/releases"><img src="https://img.shields.io/github/v/release/fastsnowy/marin?style=flat-square" alt="Release"></a>
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Windows-555555?style=flat-square" alt="macOS | Windows">
  <img src="https://img.shields.io/badge/Rust-1.100-000000?style=flat-square&logo=rust&logoColor=white" alt="Rust 1.100">
  <img src="https://img.shields.io/badge/UI-Native%20Shell-084CCF?style=flat-square" alt="Native Shell">
  <img src="https://img.shields.io/badge/FFmpeg-9.1-007808?style=flat-square&logo=ffmpeg&logoColor=white" alt="FFmpeg 9.1">
  <img src="https://img.shields.io/badge/Plugins-TSX-3178C6?style=flat-square&logo=typescript&logoColor=white" alt="Plugins: TSX">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-blue?style=flat-square" alt="License: MIT"></a>
</p>

<p align="center">
  日本語 | <a href="README.en.md">English</a>
</p>

フレーム単位でシークしてキャプチャ可能なデスクトップ向け DTV アプリです。[Mirakurun](https://github.com/Chinachu/Mirakurun) または [EDCB](https://github.com/xtne6f/EDCB)（実機での動作は未確認）に接続して、地デジ・BS・CS を視聴します。

![ライブ視聴、巻き戻し、1 フレーム単位のキャプチャ、番組表、ライブラリ、プラグインの操作](docs/assets/demo.webp)

<details>
<summary>BGM 付きの全編を見る（35 秒）</summary>

https://github.com/user-attachments/assets/755b466d-95f8-4222-881b-e85fb5a431cb

</details>

## 機能

| 特徴 | 内容 |
|---|---|
| **タイムシフト・1 フレーム単位キャプチャ** | タイムシフトをシークし、1 フレーム単位で選んで PNG / JPEG で保存・コピー（字幕焼き込み対応） |
| **Plugin-first** | TSX [プラグイン](#プラグイン)で拡張可能（パネル・オーバーレイ・映像フィルタ・チャプター連携まで追加） |
| **ネイティブ UI** | macOS は AppKit + Metal、Windows は Win32 + Direct2D で描画 |

| 機能 | 内容 |
|---|---|
| 視聴 | ライブ放送、ローカルの `.ts` ファイル、EPGStation / KonomiTV の録画番組を再生 |
| タイムシフト | ライブ視聴中の一時停止・巻き戻し |
| 字幕 | ARIB 字幕表示、音声・字幕トラック切替 |
| 録画 | 視聴中のチャンネルを表示位置から `.ts` 保存（追加チューナー不要、番組終了で自動停止可能） |
| キャプチャ | タイムシフトをシークして 1 フレーム単位で選択、PNG / JPEG 保存・コピー（字幕焼き込み対応） |
| 番組表 | 地デジ / BS / CS の別ウィンドウ表示、プリセット・ジャンル絞り込み・検索、EPGStation / KonomiTV への録画予約 |
| ライブラリ | 録画（ローカル / EPGStation / KonomiTV）とキャプチャのシリーズ別一覧 |
| チャプター | KonomiTV の CM 区間やローカル `.ts` 同名のチャプターファイル（OGM / `.edl` 等）から作成、CM スキップ |
| プラグイン | TSX による機能拡張、GitHub リポジトリからのインストール・更新 |
| アップデート | 新しいリリースを確認・更新 |

| 番組表 | キャプチャ |
|---|---|
| ![番組表](docs/assets/screenshots/guide.png) | ![キャプチャ](docs/assets/screenshots/capture.png) |
| **ライブラリ** | **設定** |
| ![ライブラリ](docs/assets/screenshots/library.png) | ![設定](docs/assets/screenshots/settings.png) |

> [!NOTE]
> 冒頭の動画に映る放送局と番組は架空のものです。スクリーンショットは実際の Mirakurun に接続して撮影したものです（設定画面のアドレスは例です）。

## 必要なもの

- **必須:** チューナー付きの [Mirakurun](https://github.com/Chinachu/Mirakurun) サーバー、または [EDCB](https://github.com/xtne6f/EDCB)（xtne6f 版、実機での動作は未確認）の EpgTimerSrv（同一ネットワーク上）
- **対応 OS:** macOS（Apple Silicon）または Windows（x86_64）
- **任意（録画連携）:** [EPGStation](https://github.com/l3tnun/EPGStation) v2 または [KonomiTV](https://github.com/tsukumijima/KonomiTV)（録画番組の再生・録画予約を使う場合）

> [!IMPORTANT]
> marin 自体に予約録画機能はありません。marin で録画できるのは視聴中のチャンネルのみです。予約は EPGStation または KonomiTV（EDCB バックエンドのみ）に登録します。

## クイックスタート

### 1. インストール

**macOS (Apple Silicon) — Homebrew**

```bash
brew install --cask fastsnowy/tap/marin
```

**Windows (x86_64) — Scoop**

```powershell
scoop bucket add marin https://github.com/fastsnowy/scoop-bucket
scoop install marin
```

パッケージマネージャーを使わない場合は、[Releases](https://github.com/fastsnowy/marin/releases) からダウンロードします。

- **macOS:** `marin-v<version>-macos-arm64.dmg` を開き、`marin.app` を `Applications` にドラッグ
- **Windows:** `marin-v<version>-windows-x86_64.zip` を展開し（`marin/` フォルダに展開されます）、`marin\marin.exe` を起動

> [!WARNING]
> macOS 版は Ad-hoc 署名のみで公証を受けていません。DMG から入れて Gatekeeper に止められた場合は、次を実行してください（Homebrew 版はインストール時に解除済みです）。
>
> ```bash
> xattr -dr com.apple.quarantine /Applications/marin.app
> ```
>
> Windows 版も未署名です。SmartScreen の警告が表示された場合は、「詳細情報」→「実行」を選択してください。

> [!TIP]
> ダウンロードしたファイルはリリースに添付された `SHA256SUMS.txt` で検証できます。

### 2. Mirakurun / EDCB に接続

歯車アイコンから設定を開き、**接続・録画サーバー** の「視聴サーバー」で Mirakurun（例: `http://192.168.1.10:40772`）または EDCB（例: `tcp://192.168.1.10:4510`）を選び、URL を入力して「接続テスト＆適用」を実行します（EPGStation / KonomiTV も同ページで設定可能）。

> [!WARNING]
> EDCB への接続は、テスト用の疑似サーバーでのみ確認しており、**実機の EDCB では動作を確認していません**。不具合は [Issues](https://github.com/fastsnowy/marin/issues) で報告してください。

EDCB を使う場合は、先に EDCB 側で次の 3 つを設定してください。

- EpgTimerSrv でネットワーク接続を許可し、marin を動かす PC からのアクセスを許可する（既定のポートは 4510）
- EpgTimerSrv の「視聴に使用するBonDriver」に、視聴に使う BonDriver を設定する
- EpgDataCap_Bon の TCP 送信先に「SrvPipe」を追加する

EDCB では局ロゴは表示されません。番組表は 5 分ごとに読み込みます。

### コマンドラインからの起動

macOS 版は `/Applications/marin.app/Contents/MacOS/marin` から起動できます。Scoop 版は `marin` コマンドがそのまま使えます。

```bash
marin --mirakurun http://192.168.1.10:40772   # Mirakurun に接続
marin --mirakurun tcp://192.168.1.10:4510     # EDCB に接続
marin path/to/recording.ts                    # ローカルの MPEG-TS を再生
marin --no-plugins                            # プラグイン無効で起動（セーフモード）
```

### 保存先

| 種類 | macOS | Windows |
|---|---|---|
| 録画 | `~/Movies/marin` | `~/Videos/marin` |
| キャプチャ | `~/Pictures/marin` | `~/Pictures/marin` |
| 設定・ログ | `~/Library/Application Support/marin` | `%APPDATA%\marin` |

### キー操作

操作はすべてマウスで行えます。映像上でマウスを動かすと操作バーが表示されます。キー割り当ては設定の **ホットキー** から変更できます。

## プラグイン

### 追加方法

設定の **プラグイン** →「プラグインを追加」に `owner/repo`、`owner/repo/<プラグイン名>` または GitHub の URL を入力して追加し、スイッチで有効にします（同梱の `キャプチャ色調補正`（[plugins/capture-tone](plugins/capture-tone)）も同画面で有効化できます）。

> [!WARNING]
> プラグインに署名はなく、marin は中身を検証しません。信頼できるプラグインのみを追加してください。

### プラグインを作る

空のフォルダで AI コーディングエージェント（Claude Code / Codex / Cursor 等）を開き、以下のプロンプトを渡すと SDK の導入から実装・型チェック・ビルド確認まで自動で行われます。

```text
`npx -y skills add fastsnowy/marin --skill marin-plugin-dev -y` でスキルを導入して `.agents/skills/marin-plugin-dev/SKILL.md` を読み、このフォルダに marin のプラグインを新規作成してください（SDK の導入・型チェック・ビルド確認まで実行してください）。

作りたい機能: <ここに作りたいプラグインの内容を書く>
```

作成後は marin の **設定 → プラグイン** で **開発者モード** を有効にし、そのフォルダで `npm run dev`（または `pnpm dev`）を実行して一覧のスイッチを ON にすると反映されます。

もしくは、手動でセットアップする場合：

```bash
pnpm add -D marin-plugin-sdk typescript   # tsconfig.json で marin-plugin-sdk/tsconfig.base.json を extends
pnpm tsc -p .                             # 型チェック
pnpm marin-plugin build . dist            # バンドル
pnpm marin-plugin dev .                   # 変更を監視して開発者モードの marin に反映
```

GitHub Releases での配布手順は [sdk/README.md](sdk/README.md)、API とマニフェスト仕様は [docs/plugins.md](docs/plugins.md)（英語、`marin-plugin-sdk` にも同梱）、サンプルは [plugins/hello](plugins/hello) を参照してください。

## ソースからのビルド

### Prerequisites

- Rust 1.100.1（`rust-toolchain.toml` で固定）
- FFmpeg 9.1 + `pkg-config`（macOS は Homebrew の `ffmpeg`・`pkg-config` など）

```bash
brew install ffmpeg pkg-config        # macOS
cargo build --release -p marin-shell  # アプリ本体（target/release/marin）
scripts/make-fixture.sh fixtures/sample.ts
scripts/make-tot-fixture.sh fixtures/sample.ts fixtures/sample_tot.ts
scripts/make-tracks-fixture.sh fixtures/tracks.ts
cargo test --workspace -- --test-threads=2  # 上で作ったフィクスチャを使用
```

> [!NOTE]
> リリース版と同じ LGPL の FFmpeg でビルドする場合は、`scripts/build-ffmpeg.sh macos <prefix>` を実行し、`PKG_CONFIG_PATH=<prefix>/lib/pkgconfig` を設定してください。

## 謝辞

marin は次のプロジェクトとサービスを利用しています。

**連携するサーバー・サービス**

| プロジェクト | 用途 |
|---|---|
| [Chinachu/Mirakurun](https://github.com/Chinachu/Mirakurun) | チューナーサーバー。放送の受信と番組情報 |
| [l3tnun/EPGStation](https://github.com/l3tnun/EPGStation) | 録画番組の再生、録画予約 |
| [tsukumijima/KonomiTV](https://github.com/tsukumijima/KonomiTV) | 録画番組の再生、CM 区間のチャプター、録画予約 |
| [xtne6f/EDCB](https://github.com/xtne6f/EDCB) | チューナーサーバー（放送の受信と番組情報）、KonomiTV 経由の録画予約のバックエンド |

**ライブラリ・素材**

| プロジェクト | 用途 |
|---|---|
| [longbridge/nsh](https://github.com/longbridge/nsh)（Native Shell） | UI フレームワーク（macOS は AppKit、Windows は Win32）とプラグインの実行 |
| [FFmpeg/FFmpeg](https://github.com/FFmpeg/FFmpeg) / [zmwangx/rust-ffmpeg](https://github.com/zmwangx/rust-ffmpeg) | 映像・音声のデコード（LGPL ビルドを同梱） |
| [bellard/quickjs](https://github.com/bellard/quickjs) / [longbridge/rquickjs](https://github.com/longbridge/rquickjs)（quickjs-jit） | プラグインの JavaScript エンジン |
| [RustAudio/cpal](https://github.com/RustAudio/cpal) | 音声出力 |
| [linebender/resvg](https://github.com/linebender/resvg) | 字幕焼き込みの描画 |
| [lucide-icons/lucide](https://github.com/lucide-icons/lucide) | アイコン（[ISC License](crates/marin-shell/assets/icons/LICENSE)） |

その他の依存クレートのライセンスは、リリースアーカイブ内の `THIRD-PARTY-NOTICES.txt` にあります。
