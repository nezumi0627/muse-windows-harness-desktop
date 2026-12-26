# muse-windows-harness-desktop

Muse Windows Harness のデスクトップアプリ。純 Rust + [GPUI](https://github.com/zed-industries/gpui)（`gpui 0.3.0`、Apache-2.0）で作られている。Tauri・Electrobun・Web フロントエンドは使っていない。バージョン 0.3.0。

Python 製ハーネス `muse-windows-harness` のローカル API（`muse-win-harness api`）と HTTP で通信し、チャット・serve 制御・YOLO 切替・アクティビティ表示を行う。

## 機能

- チャット画面（Muse と送受信、IME 入力対応）
- チャット一覧の自動スクロール（新着メッセージが来たら最下部へ。ただし過去のメッセージを読んでいる最中はスクロールしない）
- メッセージの差分取得（初回のみ全件取得し、以後は `since` で新着分だけ取得）
- サイドチャット切替（サイドバーから「＋ 新規チャット」で作成、クリックで切替）。セッション一覧と現在のセッション、テーマはローカルに保存され、再起動後も復元される
- 送信失敗時の再送ボタン（サイドバーに失敗したメッセージと「再送する」ボタンを表示）
- ダークモード切替（サイドバーの「テーマ」ボタンでライト／ダークを切替。選択は保存される）
- serve の開始・停止ボタン
- YOLO 切替（有効化時は確認ダイアログを表示）
- アクティビティログ表示（Muse が実行したコマンドと結果）
- 接続・ペアリング状態の表示（2 秒ごとに `/api/status` をポーリング）
- 通話（音声通話・ビデオ通話の開始／終了、通話中バッジと経過時間表示）。`muse-win-harness call` を子プロセスとして起動し、終了時は `/quit` で丁寧に終える。通話はハーネス側の専用セッションを使うため serve と並行できる
- 堅牢化: API 切断時は自動で復帰を試みる（自動起動の再試行・再接続表示）、切断・失敗時に回数と最終確認時刻つきのエラー表示、API ヘルス表示、時刻つきのイベントログ（API の切断・再接続、通話の開始・終了、送信失敗など）

## 構成

```
src/
  main.rs        エントリポイント（ウィンドウ生成、入力フォーカス）
  app.rs         メイン画面（サイドバー / チャット / アクティビティ、テーマ、差分取得、自動スクロール、再送、通話、堅牢化）
  api.rs         ローカル API クライアント（ureq、トークン認証、API 自動起動）
  call.rs        通話管理（`muse-win-harness call` 子プロセスの起動・終了・状態・出力ログ）
  eventlog.rs    時刻つきイベントログ（リングバッファ、経過時間の整形）
  state.rs       ローカル永続化（テーマ / セッション一覧 / 現在のセッションの保存と復元）
  text_input.rs  IME 対応の 1 行テキスト入力（GPUI examples/input.rs を基に改変）
```

デザインはフラットな単色＋アクセント 1 色、システムフォント、ネイティブ風リスト。グラデーション・ガラス・グロー・絵文字装飾なし。

ライトテーマ：背景 `#ffffff` / パネル `#f5f5f5` / アクセント `#2563eb`。
ダークテーマ：背景 `#1e1e1e` / パネル `#252526` / アクセント `#3b82f6`（暗い背景でも読みやすいようライト側より明るい青）。

## ローカルに保存されるもの

セッション一覧・現在のセッション・テーマの選択は次のファイルに JSON で保存され、
アプリ再起動時に復元される。

- Windows: `%LOCALAPPDATA%\MuseHarnessDesktop\state.json`
- Linux / macOS（開発時）: `~/.config/muse-harness/desktop-state.json`

ファイルが壊れていたり無かったりした場合は初期状態（ライトテーマ、セッション `main` のみ）で起動する。保存に失敗しても起動は妨げない。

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

### setup.bat でまとめてセットアップする（推奨）

ハーネス側のリポジトリにある `setup.bat` が、ハーネスのインストール、デスクトップアプリの clone＋ビルド、API の起動と health 確認までを 1 コマンドで行います。

```bat
git clone https://github.com/nezumi0627/muse-windows-harness.git
cd muse-windows-harness
setup.bat
```

ビルドしたバイナリは `..\muse-windows-harness-desktop\target\release\muse-windows-harness-desktop.exe` です。API は別ウィンドウで起動したままになるので、そのままアプリを起動できます。

- Python 3.11 以上（`py` ランチャー）が必要です。無い場合は setup.bat がどこで止まったか分かるエラーを出します。
- Rust（cargo）が無い場合はデスクトップアプリのビルドだけスキップして警告を出します。後から https://rustup.rs/ で Rust を入れて `setup.bat` をもう一度実行してください。
- ペアリングがまだの場合は警告だけ出して続行します（chat / serve / call を使うには先に `muse-windows-pairing` でペアリングが必要です）。

### 手動でビルドする（代替手順）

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

推奨はハーネス側の `setup.bat`（上の「インストール」参照）です。手動の場合は次の通りです。

1. Rust をインストールする（`rustup`）。
2. このリポジトリを clone する。
3. `cargo build --release` を実行する。
4. `target\release\muse-windows-harness-desktop.exe` を実行する。

## API 未起動時の挙動

- 起動直後のポーリングで API に接続できない場合、アプリは PATH から
  `muse-win-harness api` を子プロセスとして起動しようとする。
- 起動に成功すれば、10 秒以内に API が応答するのを待ってからトークンを読み直し、
  そのまま利用できる。
- API が後から落ちた場合も、ポーリングは 2 秒ごとに再接続を試み、自動起動も
  30 秒ごとに再試行する。サイドバーには「API: 未接続・再接続中（n回目）」と
  最終確認時刻が表示され、復旧時はログに「APIに再接続しました」と記録される。
- `muse-win-harness` が見つからない場合や API が応答しない場合は、
  サイドバーに「APIに接続できません。`muse-win-harness api` が起動していません。」
  と表示される。その場合は手動で `muse-win-harness api` を起動すること。

## 通話

サイドバーの「通話」から音声通話・ビデオ通話を開始できる。

- 音声通話は `muse-win-harness call --voice`、ビデオ通話は
  `muse-win-harness call --video --video-player auto` を子プロセスとして起動する。
  ビデオ通話は mpv / ffplay がインストールされている場合に映像が表示される。
  プレイヤーが無い場合、映像は受信するだけで表示されない（ハーネス側の仕様）。
- 通話はハーネス側の専用セッション（デバイス登録なし）を使うため、
  serve の稼働中でも serve の登録を奪わず、通話と PC 操作を並行して使える。
- 通話中はサイドバーに「通話中: 音声通話（MM:SS）」のバッジと経過時間が表示される。
- 「通話を終了」を押すと子プロセスの標準入力に `/quit` を送って丁寧に終える。
  8 秒以内に終了しなかった場合は強制終了する。
- 通話プロセスが予期せず終了した場合は、終了コードつきのエラーがサイドバーに
  表示される（マイク／スピーカーや VM への接続を確認すること）。
- 通話の開始・終了・異常終了と、子プロセスの出力（発言の書き起こしなど）は
  アクティビティパネル下部の「ログ」に時刻つきで記録される。

## トラブルシューティング

| 症状 | 対処 |
| --- | --- |
| 「APIに接続できません」と表示される | `muse-win-harness api` を手動で起動する。`http://127.0.0.1:8765/api/health` にブラウザでアクセスして確認する。アプリは 30 秒ごとに自動起動も再試行する |
| 「APIトークンが無効です」と表示される | `%LOCALAPPDATA%\MuseGadgetPair\api-token.txt` が API 起動時のものと一致しているか確認する。API を再起動したらアプリも再起動する（トークンを読み直す） |
| 通話が開始できない | サイドバーのエラーを確認する。`muse-win-harness` が PATH にあるか、`muse-win-harness call --voice` をターミナルで直接実行して確認する |
| 通話がすぐ切れる | サイドバーの通話エラー（終了コード）とログを確認する。マイク／スピーカーの接続と VM への接続を確認する。ビデオ通話で映像が出ない場合は mpv / ffplay がインストールされているか確認する |
| チャットが送信できない | サイドバーのエラーを確認する。serve が停止していると Muse は応答しないため、まず「serve を開始」を押す。送信に失敗した場合はサイドバーの「再送する」ボタンで同じメッセージを再送できる |
| 日本語入力ができない | 入力欄を一度クリックしてフォーカスしてから入力する。IME の変換中表示（下線）に対応している |
| セッション一覧やテーマが復元されない | 上記の state.json が読める場所にあるか確認する。ファイルが壊れている場合は初期状態で起動する |

## 開発環境での検証について

この VM（Linux）では `cargo check` / `cargo build` まで検証している。
Windows 用バイナリはこの VM では作れないため、Windows での実行・表示は
彼の PC での実機確認が必要（未検証）。

Linux でビルドする場合、GPUI のシステム依存関係が必要:

```sh
sudo apt-get install libxkbcommon-x11-dev libxcb-xfixes0-dev
```

## 既知の制限・残りの課題

- API が返す `session_id` は送信時に使っていない（ローカルで生成したセッション ID をそのまま使う）。
- 送信失敗時の再送は、失敗したメッセージをそのまま同じセッションへ送り直す。再送中にもう一度失敗した場合は、再度「再送する」ボタンが出る。
- チャット一覧の自動スクロールは、表示がすでに最下部付近にあるときだけ動く。過去のメッセージをスクロールして読んでいる最中は、新着が来ても位置を維持する。
- Windows での実機表示・IME 動作は未検証。
- 通話（音声・ビデオ）の実機動作は未検証。Linux の開発 VM にはマイク・スピーカー・VM が無いため、子プロセスの起動・終了はフェイクスクリプト相手のテストでのみ確認している。
- YOLO の警告はアプリ内の確認表示のみ。OS 側の追加の保護はない。

## ライセンス

MIT
