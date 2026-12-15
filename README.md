# ブラゲランチャー（BrowserGame Launcher for DMM）

旧名 PlayCockpit。exe 名は `browser-game-launcher.exe`、データ保存先は `%LOCALAPPDATA%\BrowserGameLauncher` です。PlayCockpit から更新した場合は、最初の起動で旧 `%LOCALAPPDATA%\PlayCockpit` の中身を写します（旧フォルダは残します）。

> **English Summary:** BrowserGame Launcher for DMM (formerly PlayCockpit) is an unofficial, open-source native Windows launcher and multi-view cockpit for local PC games (`.exe`) and `https://` browser games, built with Rust, Direct2D, Direct3D 11, WebView2, and Media Foundation. It integrates per-game D3D11 GPU upscaling, WASAPI + MP4 recording, multi-window layouts, and optional platform scheme launching. Provided as-is under the MIT License; all trademarks belong to their respective owners.

> **非公式・個人開発ソフトウェアに関するご注意**  
> 本ソフトウェアは個人開発のオープンソースツールであり、各種ゲーム配信プラットフォーム（DMM / FANZA 等）や各ゲームタイトル、Discord 等の開発・運営元とは一切関係のない非公式ソフトウェアです。各プラットフォームおよびゲームの利用規約への適合性は、利用者ご自身の責任でご確認ください。

**PC アプリ版ゲーム**（任意のローカル `.exe` ／ `dmmgame.cnf` 読み取り対応）と **ブラウザゲーム**（任意の `https://` Web URL ／ DMM・FANZA 対応）をひとつのネイティブコックピット画面で整理・起動し、**音声付き MP4 録画**・**Direct3D 11 GPU 超解像**・**マルチビュー同時管理**までまとめて扱える Windows 用統合ランチャーです。

```mermaid
flowchart LR
    PC["🖥️ PC アプリゲーム\n(任意 .exe / ローカル検出)"] --> Cockpit["ブラゲランチャー\n(Direct2D Native UI)"]
    Web["🌐 ブラウザゲーム\n(任意 https:// URL 等)"] --> Cockpit
    Cockpit --> Launch["正規起動\n(直接 .exe / 公式スキーム / 任意外部コマンド)"]
    Cockpit --> Multi["全体管理ビュー\n(マルチビュー・分離窓)"]
    Cockpit --> GPU["D3D11 GPU 超解像\n(Anime4K CNN / FSR1 / CAS / MagpieFX)"]
    Cockpit --> Rec["音声付き MP4 録画\n(Media Foundation / WASAPI / リプレイバッファ)"]
```

---

## スクリーンショット

> ※ 画面内のゲームタイトル・アイコンは公開用の架空サンプルデータです（成人向け画像・第三者著作物素材は一切含みません）。

### PC 版ゲームランチャー（`🖥️ PC版ゲーム` タブ）

![PC 版ゲームランチャー](docs/images/launcher-pc.png)

### ブラウザゲーム一覧（`ブラウザ` タブ）

![ブラウザゲーム一覧](docs/images/launcher-web.png)

### F9 設定画面（画質・GPU 超解像・表示・音声）

![F9 設定画面](docs/images/settings-f9.png)

---

## ⚠️ 重要な注意事項（アンチチート・セキュリティ・利用範囲）

- **アンチチート搭載 PC ゲームでのご注意**：
  - 本アプリは PC ゲームに対してウィンドウ位置保存・WGC キャプチャ／D3D11 オーバーレイ描画・（任意設定時のみ）プロセス優先度変更等を行います。
  - カーネルモード・アンチチート（GameGuard, Easy Anti-Cheat, XIGNCODE3, Vanguard, BattlEye 等）を搭載したオンラインゲームでは、外部プロセスからの `OpenProcess` やオーバーレイが誤検知・強制終了・規約違反と判定される可能性があります。
  - **「⚡ 優先度ブースト」は既定 OFF** としています。アンチチート搭載ゲームでは優先度変更やオーバーレイ機能を有効化せず、各ゲーム規約をご確認のうえ自己責任でご利用ください。
- **WebView2 のセキュリティ方針**：Chromium の Site Isolation（オリジン分離）は無効化しません。
- **データ保存先の完全分離**：設定・ゲーム一覧・録画・ログイン保持（DPAPI 暗号化）はすべて `%LOCALAPPDATA%\BrowserGameLauncher`（ポータブルモード時は `exe` と同じフォルダの `data\`）に保存され、別アプリとは完全に分離されています。

---

## 主な特徴

### 1. PC ゲーム統合ランチャー（`🖥️ PC版ゲーム` タブ）
- **手動登録＆ローカル構成スキャン**：任意の PC ゲーム・ツールを `.exe` 指定で手動登録できるほか、DMM Game Player 導入環境では `%APPDATA%\dmmgameplayer5\dmmgame.cnf` を読み取り専用でスキャンして一覧化できます（DRM 回避や認証バイパスは一切行いません）。
- **ゲームごとに選べる 3 つの起動方式**：
  1. **直接 `.exe` 起動**：任意のコマンドライン引数指定・管理者権限（`runas`）昇格に対応
  2. **公式スキーム起動**：`dmmgameplayer://play/<ACL|GCL>/<productId>/cl/win` で正規起動
  3. **外部コマンド連携**：ユーザーが明示指定した任意の外部ツール／ラッパーへ `{product_id}` / `{game_type}` / `{exe}` / `{dir}` / `{args}` テンプレート引数を渡して起動
- **引数のプリセット**：「起動引数」「外部連携引数」「外部コマンド連携設定」の欄の「📋 プリセット」から、Unity・Unreal Engine 製ゲーム向けの起動引数（ウィンドウ／全画面・解像度・モニター・描画方式など）や、外部ランチャーへ渡す引数の形を説明つきの一覧で選んで足せます
- **プロセス監視・プレイ時間・ショートカット・起動グループ**：
  - 稼働中プロセスを監視し、累計／本日プレイ時間を自動記録（優先度ブーストは既定 OFF・任意オプトイン）
  - ウィンドウ位置・サイズを記憶して次回起動時に自動復元・前面復帰
  - 通常終了（`WM_CLOSE` 送信）と確認付き強制終了（`TerminateProcess`）を分離
  - `.exe` アイコン付きデスクトップショートカット（`--pc-game=<id>`）を 1 クリック作成
  - 複数 PC ゲームを指定間隔（1 / 2 / 3 / 5 秒）で順送り起動する **PC 起動グループ**
  - **稼働中の PC ゲームウィンドウへ D3D11 GPU 超解像オーバーレイや MP4 録画を適用**でき、Discord Rich Presence にも反映

### 2. ブラウザゲーム・マルチビュー統合（`Ctrl+M`・`F7`）
- **任意 `https://` Web ゲーム対応**：初期状態は空からスタートし、任意の `https://` URL の登録、外部カタログ JSON（`catalog.json`）の取り込み、DMM / FANZA URL 登録に対応しています。
- **全体管理ビュー（Multi-View / `Ctrl+M`）**：複数ゲームを 1 画面に並べて同時監視・操作（`自動格子 / 2列 / 3列 / 主画面+一覧` レイアウト、選択／非選択タイルの独立 FPS 上限、ドラッグで別ウィンドウへ分離＆タブ合体、ワークスペース保存）。
- **D3D11 GPU アップスケーラー（`F9` → 画質・表示・音声）**：`Anime4K-v3.2-Upscale-CNN-x2-M`・`FSR 1.0`・`CAS`・MagpieFX v4 外部シェーダー（`%LOCALAPPDATA%\BrowserGameLauncher\shaders\`）に対応。いつでも `F6` で原画質へ戻せます。
- **音声付き MP4 録画＆リプレイバッファ（`Shift+F10` / `Ctrl+Shift+F10` / `Alt+F10`）**：Windows 標準 Direct3D 11＋Media Foundation＋WASAPI Process Loopback による単体動作（AV1 / H.264 自動選択、外部 `ffmpeg.exe` 連携可）。
- **省メモリ＆固まり監視・サイドパネル**：WebView2 レンダラー分離、DXGI VRAM 監視、タイマー・スタミナ・デイリー・周回集計・戦略メモオーバーレイ・コマンドパレット（`Ctrl+K`）を搭載。

---

## 動作環境・インストール・SmartScreen 警告・ビルド

### 動作環境
- **OS**: Windows 10 / 11（64bit）
- **ランタイム**: Microsoft Edge WebView2 ランタイム（Windows 11 は標準搭載）
- **GPU**: Direct3D 11 対応 GPU（GPU 超解像・ハードウェア動画録画利用時）

### 配布バイナリを使う場合
1. [GitHub Releases](https://github.com/hhurt21/dmm-browse-game/releases) から `browser-game-launcher-vX.Y.Z-setup.exe`（インストーラー）と `browser-game-launcher-vX.Y.Z-setup.exe.sha256` をダウンロードします。
2. インストーラーを実行します。管理者の権限は要りません（`%LOCALAPPDATA%\Programs\BrowserGameLauncher` に入ります）。更新のときも新しいインストーラーを実行すれば上書きされます。
3. アンインストールは Windows の「設定 → アプリ」から行えます。そのとき、設定などのデータ（`%LOCALAPPDATA%\BrowserGameLauncher`）も消すかを聞かれます（既定は残す）。
4. ポータブル運用したい場合は、インストール先の `browser-game-launcher.exe` を任意のフォルダへ写し、同じフォルダに空ファイル `portable.flag` を置くと設定類が `data\` に保存されます。

#### Windows SmartScreen 警告・AV 誤検知・SHA-256 検証について
本アプリは個人開発の **未署名バイナリ** のため、初回実行時に「Windows によって PC が保護されました（SmartScreen）」と表示されたり、一部のウイルス対策ソフトで警告が出たりする場合があります。安全性を確認するには以下をご利用ください：

1. **SHA-256 ハッシュ検証（PowerShell）**：
   ```powershell
   Get-FileHash .\browser-game-launcher-vX.Y.Z-setup.exe -Algorithm SHA256
   Get-Content .\browser-game-launcher-vX.Y.Z-setup.exe.sha256
   ```
2. **ビルド来歴（Build Provenance）とソースコードからの自前ビルド**：
   ```powershell
   cargo clippy --all-targets -- -D warnings
   cargo test --release
   cargo build --release        # target\release\browser-game-launcher.exe を生成
   # または
   pwsh tools\release.ps1       # target\release\browser-game-launcher-vX.Y.Z.exe と .sha256 を生成
   ```
   ※ 自己検証のうえで SmartScreen を通過する場合は「詳細情報」→「実行」を選択してください。アプリ内からの未署名 `.exe` 自動ダウンロード・自己置換は行いません。

---

## 主なショートカットキー（`F1` で一覧）

| キー | 動作 |
| :--- | :--- |
| `F1` | キー一覧（ヘルプ）を開閉 |
| `F2` / `F3` / `F4` | ゲーム枠フィット切替 / 常に最前面 / 消音 (`Alt+F4` で終了) |
| `F5` / `Shift+F5` | 再読込 / スーパーリロード |
| `F6` / `F7` | 原画質へ戻す / ランチャーへ戻る（ゲームは裏で継続） |
| `F9` / `F11` | 設定メニュー / フルスクリーン |
| `F10` / `Ctrl+F10` | PNG スクショ / 軽量 GIF クリップ（`%LOCALAPPDATA%\BrowserGameLauncher\clips\`） |
| `Shift+F10` | MP4 動画録画 開始・停止 |
| `Ctrl+Shift+F10` / `Alt+F10` | リプレイ待機 ON/OFF / リプレイ即保存 |
| `Ctrl+M` / `Ctrl+K` | 全体管理ビュー切替 / コマンドパレット |
| `Ctrl+Shift+B` / `Ctrl+Shift+T` | ボスキー（即時消音＋トレイ退避） / クリック透過 |

## 主な起動オプション

| オプション | 動作 |
| :--- | :--- |
| `--pc-game=<id>` | 指定の PC 版ゲームを直接起動（ショートカットで自動付与） |
| `--game=<id または URL>` | 指定のブラウザゲームを直接起動 |
| `--profile=<名>` | 別アカウント用プロファイルで起動 |
| `--workspace=<名前>` | 保存したワークスペース配置で起動 |
| `--benchmark=60` | `browser-game-launcher.exe --benchmark=60` で 4 本負荷計測（`logs\benchmark-日時.csv` 保存後終了） |
| `--mute` / `--minimized` | 消音開始 / 最小化（トレイ設定時はトレイ）開始 |

---

## ドキュメント・セキュリティ・ライセンス

- [導入・使い方ガイド (docs/USER_GUIDE.md)](docs/USER_GUIDE.md)
- [技術的透明性ポリシー・免責事項 (docs/POLICY.md)](docs/POLICY.md)
- [セキュリティポリシー (SECURITY.md)](SECURITY.md)
- [サードパーティライセンス一覧 (THIRD_PARTY_LICENSES.md)](THIRD_PARTY_LICENSES.md)
- **本体ライセンス**：[MIT License](LICENSE)
- **サードパーティ謝辞・商標**：
  - 内蔵 AI 超解像シェーダー（`src/anime4k_cnn.hlsl`）は [bloc97/Anime4K](https://github.com/bloc97/Anime4K) の `Anime4K_Upscale_CNN_x2_M`（MIT License）を Direct3D 11 HLSL へ移植して利用しています。
  - 記載されているサービス名・製品名・ゲームタイトル等は各権利者の商標または登録商標です。
