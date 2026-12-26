# muse-windows-harness-desktop

Muse Windows Harness のデスクトップアプリ。純 Rust + [GPUI](https://github.com/zed-industries/gpui)（`gpui 0.3.0`、Apache-2.0）で作られている。Tauri・Electrobun・Web フロントエンドは使っていない。

Python 製ハーネス `muse-windows-harness` のローカル API（`muse-win-harness api`）と HTTP で通信し、チャット・serve 制御・YOLO 切替・アクティビティ表示を行う。

## 機能

- チャット画面（Muse と送受信、IME 入力対応）
- サイドチャット切替（サイドバーから「＋ 新規チャット」で作成、クリックで切替）
- serve の開始・停止ボタン
- YOLO 切替（有効化時は確認ダイアログを表示）
- アクティビティログ表示（Muse が実行したコマンドと結果）
- 接続・ペアリング状態の表示（2 秒ごとに `/api/status` をポーリング）

## 構成

```
src/
  main.rs        エントリポイント（ウィンドウ生成、入力フォーカス）
  app.rs         メイン画面（サイドバー / チャット / アクティビティ）
  api.rs         ローカル API クライアント（ureq、トークン認証、API 自動起動）
  text_input.rs  IME 対応の 1 行テキスト入力（GPUI examples/input.rs を基に改変）
```

デザインはフラットな単色＋アクセント 1 色（青 `#2563eb`）、システムフォント、ネイティブ風リスト。グラデーション・ガラス・グロー・絵文字装飾なし。

## 連携する API（契約）

ベース URL: `http://127.0.0.1:8765`（環境変数 `MUSE_HARNESS_API_URL` で変更可）。
全リクエストに `X-Harness-Token: <token>` ヘッダが必須。トークンは
`%LOCALAPPDATA%\MuseGadgetPair\api-token.txt` から読む（Linux/macOS での開発時は
`MUSE_HARNESS_TOKEN` 環境変数または `~/.config/muse-harness/api-token.txt`）。

| メソッド | パス | 内容 |
| --- | --- | --- |
| GET | `/api/health` | `{"ok": true}` |
| GET | `/api/status` | ペアリング / VM 接続 / serve / YOLO / バージョン |
| POST | `/api/chat` | `{"message", "session"}` → `{"message_id", "session_id"}` |
| GET | `/api/messages?session=<id>&since=<任意>` | メッセージ一覧 |
| POST | `/api/serve/start` | `{"yolo": bool}`（任意） |
| POST | `/api/serve/stop` | — |
| POST | `/api/yolo` | `{"enabled": bool}` |
| GET | `/api/activity` | コマンド実行履歴 |

## インストール（Windows）

前提: Rust（[rustup](https://rustup.rs/) でインストール）と Python 製ハーネス
`muse-windows-harness`（`muse-win-harness` コマンドが PATH にあること）。

```powershell
git clone https://github.com/nezumi0627/muse-windows-harness-desktop.git
cd muse-windows-harness-desktop
cargo build --release
```

ビルドしたバイナリは `target\release\muse-windows-harness-desktop.exe`。

## 起動

```powershell
# 1. API を起動する（初回のみ。アプリが未起動なら自動で起動を試みる）
muse-win-harness api

# 2. デスクトップアプリを起動する
.\target\release\muse-windows-harness-desktop.exe
```

開発モードでの起動（Windows / Linux 共通）:

```powershell
cargo run
```

## Windows でのビルド手順

1. Rust をインストールする（`rustup`）。
2. このリポジトリを clone する。
3. `cargo build --release` を実行する。
4. `target\release\muse-windows-harness-desktop.exe` を実行する。

## API 未起動時の挙動

- 起動直後のポーリングで API に接続できない場合、アプリは PATH から
  `muse-win-harness api` を子プロセスとして起動しようとする。
- 起動に成功すれば、10 秒以内に API が応答するのを待ってからトークンを読み直し、
  そのまま利用できる。
- `muse-win-harness` が見つからない場合や API が応答しない場合は、
  サイドバーに「APIに接続できません。`muse-win-harness api` が起動していません。」
  と表示される。その場合は手動で `muse-win-harness api` を起動すること。

## トラブルシューティング

| 症状 | 対処 |
| --- | --- |
| 「APIに接続できません」と表示される | `muse-win-harness api` を手動で起動する。`http://127.0.0.1:8765/api/health` にブラウザでアクセスして確認する |
| 「APIトークンが無効です」と表示される | `%LOCALAPPDATA%\MuseGadgetPair\api-token.txt` が API 起動時のものと一致しているか確認する。API を再起動したらアプリも再起動する（トークンを読み直す） |
| チャットが送信できない | サイドバーのエラーを確認する。serve が停止していると Muse は応答しないため、まず「serve を開始」を押す |
| 日本語入力ができない | 入力欄を一度クリックしてフォーカスしてから入力する。IME の変換中表示（下線）に対応している |

## 開発環境での検証について

この VM（Linux）では `cargo check` / `cargo build` まで検証している。
Windows 用バイナリはこの VM では作れないため、Windows での実行・表示は
彼の PC での実機確認が必要（未検証）。

Linux でビルドする場合、GPUI のシステム依存関係が必要:

```sh
sudo apt-get install libxkbcommon-x11-dev libxcb-xfixes0-dev
```

## 既知の制限・残りの課題

- チャット一覧は自動で最下部までスクロールしない（手動でスクロールすること）。
- メッセージ履歴はポーリングのたびに全件取得し直している（`since` による差分取得は未実装）。
- API が返す `session_id` は送信時に使っていない（ローカルで生成したセッション ID をそのまま使う）。
- Windows での実機表示・IME 動作は未検証。
- YOLO の警告はアプリ内の確認表示のみ。OS 側の追加の保護はない。

## ライセンス

MIT
