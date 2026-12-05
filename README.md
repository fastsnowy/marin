# marin

[![Release](https://img.shields.io/github/v/release/howamun-day/marin?style=flat-square)](https://github.com/howamun-day/marin/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/howamun-day/marin/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/howamun-day/marin/actions/workflows/ci.yml)
[![Platform](https://img.shields.io/badge/platform-macOS%20%7C%20Windows-blue?style=flat-square)](#インストールと使い方)
[![Rust](https://img.shields.io/badge/rust-1.100.1-orange?style=flat-square)](rust-toolchain.toml)
[![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-lightgrey?style=flat-square)](#)

macOS / Windows 対応の Mirakurun TV 視聴・アニメフレームキャプチャアプリです。Rust・GPUI・FFmpeg で実装し、プラグインは組み込みの QuickJS で動かしています。

## 主な機能

- **59.94p ライブ視聴 & タイムシフト**: FFmpeg (`bwdif`) デインターレース、音声クロック同期、リングバッファによる追っかけ再生（バッファ容量は 512 MB〜4 GB で設定可能）。
- **別ウィンドウ＆タイムラインキャプチャ**: TV 再生を止めずに専用ウィンドウでフレーム選択。フィルムストリップ上のマウスドラッグ／ホイールで 1 フィールド単位の微調整ができ、BT.709 / Lanczos 1920×1080 PNG（iTXt メタデータ付き）・JPEG 保存およびクリップボードコピーに対応。
- **番組表 (EPG)**: 地デジ / BS / CS 切替、SSE リアルタイム更新、プリセット（放送中・アニメ・新番組）、ジャンル絞り込み、IME 対応検索。
- **JavaScript / TypeScript プラグイン**: macOS / Windows 共通の `.js` / `.ts` ファイル 1 つで、透過ロゴ除去・番組情報補完・外部保存先連携・映像オーバーレイ／サイドパネルを追加できます。ビルドは不要です。

---

## インストールと使い方

[GitHub Releases](https://github.com/howamun-day/marin/releases) から環境に合ったアーカイブをダウンロードします。

### macOS (Apple Silicon)

1. `marin-macos-arm64.tar.gz` をダウンロードして展開し、`marin.app` を `/Applications` に移動します（必要な FFmpeg ライブラリを同梱・Ad-hoc 署名済み）。
2. `marin.app` を起動します。

> [!NOTE]
> Apple Developer ID による公証を行っていないため、初回起動時に Gatekeeper の警告が出る場合は右クリック →「開く」または `xattr -dr com.apple.quarantine /Applications/marin.app` を実行してください。配布物は GitHub Artifact Attestation と `SHA256SUMS.txt` で検証できます。

### Windows (x86_64)

1. `marin-windows-x86_64.zip` をダウンロードして任意のフォルダに展開します（必要な FFmpeg DLL を同梱しています）。
2. `marin.exe` を起動します。

### 初期設定・起動オプション

- 起動後、画面下部にマウスを合わせて歯車アイコンから設定を開き、**「接続」タブ** に Mirakurun の URL（例: `http://192.168.1.10:40772`）を入力して「接続を適用」を押します。
- コマンドラインから直接指定して起動することもできます。
  ```bash
  # Mirakurun に接続して起動
  marin --mirakurun http://192.168.1.10:40772

  # ローカルの MPEG-TS ファイルを再生
  marin path/to/recording.ts
  ```

### 操作方法

基本操作はすべてマウスで行えます（映像上でマウスを動かすと上下バーが表示されます）。キーボードショートカットも利用可能です。

| キー | 動作 |
| :--- | :--- |
| `Space` | 再生 / 一時停止 |
| `↑` / `↓` | チャンネル切替 |
| `C` | キャプチャウィンドウを開く（再生は継続） |
| `G` | 番組表を開く / 閉じる（番組表内: `/` 検索、`Tab` 放送波切替、`Home` 現在時刻） |
| `←` / `→` | キャプチャ時 1 フィールド移動（`PgUp` / `PgDn` で ±1 秒、`Enter` 保存＆コピー） |
| `Esc` | パネル・設定・キャプチャウィンドウを閉じる |

---

## プラグインの追加手順

1. アプリの **設定 →「プラグイン」タブ** を開きます。
2. 次のどれかで追加します。追加前に、見つかったプラグインと要求する権限（通信先など）が一覧表示されます。
   - **URL から追加**: GitHub のリポジトリ（`owner/repo` でも可）、フォルダ（tree）、ファイル（blob）、Releases の URL、または `.zip` / `.js` / `.ts` への直接リンク。同梱プラグイン一式なら `https://github.com/howamun-day/marin/releases` を貼り付けます。
   - **ファイルから追加**: `.zip`・`.js`・`.ts`・フォルダを選択。ウィンドウへのドラッグ＆ドロップでも追加できます。
   - **フォルダを開く**: プラグインフォルダを開き、手でコピー・削除します（macOS: `~/Library/Application Support/marin/plugins/`、Windows: `%APPDATA%\marin\plugins\`）。
3. 一覧で「インストール」を押し、使いたい拡張のスイッチを ON にします。同じ ID のプラグインは上書き更新され、設定は引き継がれます。
   - 個別設定があるプラグインはカード内の「設定」から編集できます（`lgd-delogo` はファイルダイアログから `.lgd` / `.lgd2` を選択可能）。

### 同梱プラグイン

| プラグイン | 種別 | 概要 |
| :--- | :--- | :--- |
| `syobocal-enricher` | 番組情報 | しょぼいカレンダー API から作品名・話数・タグを補完 |
| `lgd-delogo` | 画像処理 | AviUtl `.lgd` / `.lgd2` による YUV420p 透過ロゴ除去 |
| `eagle-sink` | 送信 | 保存したキャプチャを Eagle へ自動登録 |
| `program-hud` | オーバーレイ | 番組名・放送局・経過時間を映像コーナーに表示 |
| `episode-enricher` | 番組情報 | 番組タイトル文字列から話数を抽出（オフライン動作） |
| `frame-filters` | 画像処理 | サンプル画像フィルタ（反転・矩形マスク） |

自作プラグインは `.js` か `.ts` のファイルを 1 つ書けば動きます。仕様と作成方法は [docs/plugins.md](docs/plugins.md) を参照してください。

---

## ソースからのビルド

```bash
# アプリ本体（macOS は事前に `brew install ffmpeg pkg-config` が必要）
cargo build --release -p marin-app

# 同梱プラグインをインストール用フォルダにまとめる（plugins/dist/ に出力）
scripts/build-plugins.sh
```
