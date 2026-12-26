# ブラゲランチャー 技術的透明性・非干渉ポリシー＆免責事項

ブラゲランチャー（旧名 PlayCockpit、exe 名 `browser-game-launcher`）は、PC アプリゲームおよびブラウザゲームを **整理・起動・表示・録画・高画質化するための非公式統合ランチャー＆プレイヤー** です。  
ここでは、「絶対にしないこと」と「快適性・機能実現のために実際に行う技術的処理」を隠さず正確に開示します。

---

## 1. しないこと（禁止・非実装方針）

- **DRM・認証・年齢確認の回避や改ざん**：各プラットフォームの DRM 解除、ログイン認証のバイパス、環境情報の偽装は一切行いません（PC 版ゲームの題名の取得だけは年齢確認の Cookie を送ります。3 章の表を参照）。
- **ゲームロジック・進行データ・プロセス内部メモリの改変**：DLL インジェクション、ゲーム側プロセスメモリの読み書き、ゲーム内の数値・WebAssembly・ネイティブコードの書き換えは行いません。例外として、使えるメモリの上限が決まっているゲームでは、ゲームが使っているメモリの量（MB の数字）と、止まったかどうかの印だけをページの中で読み、上限が近いときに知らせます（読むだけで、書き換えません）。
- **本体通信ペイロードの改ざん・自動操作**：ゲームサーバーへの POST 等本体通信の改ざん・リプレイ、自動クリック／マクロ／ボット機能は持ちません。
- **未署名実行ファイルの自動ダウンロード実行**：GitHub Releases から更新案内のみを行い、アプリ自身による `.exe` 自動差し替えは行いません。
- **認証情報・操作内容の外部収集**：ログイン情報やローカルファイルを開発者や外部へ収集・送信することはありません。

---

## 2. すること（技術的動作の誠実な開示）

### A. PC アプリ版ゲームに対して行うこと
- **正規起動**：
  1. ローカル `.exe` の直接起動（ユーザー指定の引数・任意の管理者昇格）
  2. 公式スキーム起動（`dmmgameplayer://play/<ACL|GCL>/<productId>`・Steam は `steam://rungameid/<番号>`・Epic Games は `com.epicgames.launcher://apps/<AppName>?action=launch&silent=true`）
  3. ユーザーが明示指定した外部コマンドへの引数受け渡し
- **ローカル構成ファイル参照**：`%APPDATA%\dmmgameplayer5\dmmgame.cnf` 等を読み取り専用で参照し、登録補助にのみ使用します。Steam（レジストリの `HKCU\Software\Valve\Steam\SteamPath`、`steamapps\libraryfolders.vdf`・`appmanifest_*.acf`）と Epic Games（`%ProgramData%\Epic\EpicGamesLauncher\Data\Manifests\*.item`）のインストール済み一覧も同じく読み取り専用で参照します（書き換え・ログイン情報の参照はしません）。
- **プロセス監視・管理**：登録済み `.exe` の稼働検出（`CreateToolhelp32Snapshot`）、ウィンドウ位置取得・復元（`SetWindowPos`）、通常終了要求（`WM_CLOSE`）、ユーザー確認後の強制終了（`TerminateProcess`）を行います。
- **優先度ブースト（既定 OFF・任意オプトイン）**：設定を有効にしたタイトルに限り、`OpenProcess` + `SetPriorityClass` + Power Throttling 解除を適用します（※アンチチート搭載ゲームでは OFF 推奨）。
- **画面超解像・録画**：Windows Graphics Capture + Direct3D 11 オーバーレイおよび WASAPI ループバック録音をウィンドウの外側から適用します。

### B. ブラウザゲーム（WebView2）に対して行うこと
ゲームの進行ロジック・数値・通信ペイロードおよび認証／決済ページ（`accounts.dmm.*`, `recaptcha`, `google.com`, `challenges.cloudflare.com`, `payment` 等）には触れませんが、表示整理・省資源化・音量/FPS 制御のため、ブラウザ層で以下の制御を行います（設定で無効化可能）：
- **DOM / CSS による表示枠整理**（`F9` → 動作と省メモリで切替可）：
  - ゲーム枠（`#game_frame` 等）以外の外枠 DOM 非表示（`display:none`）、外部の広告 iframe の `about:blank` 化（DMM 自社ドメインの枠は対象外）、2 階層目フレームのスクロール抑止 CSS 注入（課金・購入確認ダイアログ検知時は自動で通常表示へ復帰）。
- **ブラウザ層 JavaScript フック**（`F9` 設定・ゲーム別設定で切替可）：
  - 非アクティブ継続のため、`Document.prototype.hidden` / `visibilityState` / `hasFocus` の上書きおよび `blur` / `pagehide` / `visibilitychange` の伝播抑止
  - 個別音量・オートノーマライザーのための `AudioContext` / `AudioNode.prototype.connect` / `HTMLMediaElement.prototype.volume` ラップ
  - フレームレート上限（15 / 30 / 60 FPS）と Multi-View FPS 計測のための `requestAnimationFrame` ラップ
- **広告・トラッキング通信の遮断（既定 ON）**：v0.6.7 から、広告ブロック付きのブラウザと同じように、広告・計測だけの通信を WebView2 の `WebResourceRequested` で止めます（v0.6.0〜v0.6.6 は止めていませんでした）。
  - 外部の広告・計測ホスト：既定で止めます。起動オプション `--no-block` で、すべての遮断を無効にできます。
  - DMM 自社の広告・計測（`ad.dmm.*`, `beacon.dmm.*` 等）：既定で止めます。`F9` の「DMM 外枠の不要なサブ枠・広告計測を止める」で切り替えられます。
  - ログイン・ロボット確認・決済・ゲーム本体の通信は、一覧より先に必ず通します。止める相手の一覧は `src/adblock_rules.rs` で公開しています。
- **隠している外枠の画像は読み込みません**：外枠を隠している間は、画面に出ないほかのゲームのアイコン等を、ブラウザ標準の遅延読み込み（`loading="lazy"`）で読み込まずにおきます。外枠を表示すると、ふつうに読み込まれます。
- **ボタンの反応を速くする（既定 ON・v0.6.7 から）**：ゲームの通信の前にブラウザが毎回送る「確認の通信」（CORS のプリフライト）について、サーバーが返した答えを PC に覚え、2 回目からはアプリがその答えを返します。
  - 返すのはサーバーの答えそのままです（足すのは有効時間だけ）。ゲーム本体の通信（POST 等）は、書き換えずにそのままサーバーへ送ります。
  - **安全面の注意**：この機能が ON の間は、サイトごとにプロセスを分ける Chromium の保護（Site Isolation）を切ります（`--disable-site-isolation-trials`）。ゲームの枠と外枠のページが同じプロセスで動くため、悪意のあるページを開いたときの守りが 1 段弱くなります。信頼できるゲームのページだけを登録してください。
  - 同じく ON の間は、外枠のページで先につないだゲームのサーバーへの接続と、名前引き（DNS）の結果を、ゲームの枠でも使い回します（Chromium がサイトの組ごとに接続を分ける仕切り `PartitionConnectionsByNetworkIsolationKey` / `SplitHostCacheByNetworkIsolationKey` を切ります）。枠ごとにつなぎ直す待ちが減ります。
  - `F9` の「ボタンの反応を速くする」を OFF にして再起動すると、保護は元に戻ります。ゲームごとの設定で 1 つでも ON にしている間は切れたままです。
- **名前引き（DNS）は Windows の設定に従います**：ブラウザ部品（WebView2）が自動で Google の暗号化された DNS に切り替えるのを止めています（遠いサーバーにつながり、画像の読み込みが遅くなることがあるため）。そのため、ゲーム画面の名前引きは暗号化されません。Windows の設定で DNS の暗号化を選んでいるときは、アプリは何も変えません。
- **接続の先回り（読み込みを速くするため）**：ゲームのページを開いたとき、これから使うゲームのサーバーへの接続だけを先に済ませます（ブラウザ標準の `preconnect`）。先回りで送るデータや、通信の中身の変更はありません。つなぐ相手の名前（最大 2 件）を、ゲームのページのブラウザ内保存領域（`localStorage` の `__dfp_preconnect`）に覚えます。

---

## 3. 外部通信先とローカル保存データ

### 調べるための記録（この PC の中だけ）

ゲームが止まった原因を調べるため、ゲームのページで起きたエラーの文と、上のメモリの量を `logs` フォルダに残します。`F8` を押すと、最後に終わった通信の相手・場所・かかった時間（中身は残しません）と、そのときのゲーム画面 1 枚（新しい 10 枚まで）も残します。外へは送りません。

### 外部通信先一覧

| 通信先 | 送信・取得する内容 | 発生するタイミング |
| :--- | :--- | :--- |
| ユーザーが登録したゲーム URL | 通常のゲーム画面・通信（WebView2 標準） | ゲーム起動・閲覧時 |
| 登録ページの `og:image` / `favicon` / 詳細ページ | タイトル・アイコン画像取得（`User-Agent: BrowserGameLauncher/0.1`、追加 Cookie なし） | ゲーム登録・再取得時 |
| `games.dmm.com` / `games.dmm.co.jp` の PC ゲーム一覧と作品ページ | PC 版ゲームの題名の取得（`User-Agent: BrowserGameLauncher/0.1`。FANZA の題名も取れるように、年齢確認の Cookie `age_check_done=1` を付けて送ります。使うのは題名だけで、ページは表示しません。ログイン情報は送りません） | PC 版ゲームの検出時（自動で付けた名前のままのゲームがある場合） |
| `https://api.github.com/repos/hhurt21/dmm-browse-game/releases/latest` | 最新版タグと Releases URL の JSON 取得のみ | 起動時（`check_updates` ON 時）または手動確認時 |
| `https://raw.githubusercontent.com/Blinue/Magpie/<固定コミット>/src/Effects/...` | 外部シェーダー（`.hlsl`）取得＋SHA-256 照合 | `F9` でユーザーが明示的に取得操作をした時のみ |
| Discord ローカル Named Pipe (`\\.\pipe\discord-ipc-0..9`) | 起動中ゲーム名等のステータス表示（ローカル PC 内通信） | Discord RPC を ON にした時のみ |
| `https://discord.com/api/webhooks/...` | ユーザーが設定したアラート通知文（JSON POST） | アラート発火＋Webhook URL 設定時のみ |

### ローカル保存先一覧

| データ種別 | 通常時の保存先 | ポータブルモード時（`portable.flag` 配置） |
| :--- | :--- | :--- |
| 設定・ゲーム一覧・PC ゲーム登録・メモ・ログ・録画 | `%LOCALAPPDATA%\BrowserGameLauncher` | `exe` と同じフォルダの `data\` |
| ログイン Cookie（WebView2 セッション保持） | `%LOCALAPPDATA%\DmmSharedAuth\cookies.dpapi` | `exe` と同じフォルダの `data\cookies.dpapi` |

> **DPAPI 暗号化についての補足**：`cookies.dpapi` は Windows DPAPI（現在ユーザー専用暗号化）で保護されます。配布用 `.exe` や診断レポートには含まれませんが、同一 Windows ユーザー権限で動作する別プログラムからの隔離を完全に保証するものではないため、信頼できないソフトと同一環境を共有しないでください。

---

## 4. 免責事項

- 本ソフトウェアは [MIT License](LICENSE) のもと無保証（AS IS）で提供されます。
- 各ゲーム・配信プラットフォーム・外部ツールの利用規約への適合性（特にアンチチート搭載ゲームでの使用、録画・スクリーンショット・外部シェーダーのライセンス順守）については、利用者ご自身の責任でご確認ください。
