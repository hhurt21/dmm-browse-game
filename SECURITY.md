# セキュリティポリシー (`SECURITY.md`)

## 脆弱性の報告方法

ブラゲランチャー（旧名 PlayCockpit、exe 名 `browser-game-launcher`）にセキュリティ上の問題・情報漏洩リスク・脆弱性を発見した場合は、公開 Issue へ詳細を投稿する前に、GitHub リポジトリの **Security Advisories（Private vulnerability reporting）** から非公開でご報告ください。

---

## 配布バイナリの検証方法

現在、本プロジェクトの配布バイナリ（`.exe`）は個人開発の未署名バイナリです。実行前に以下の手順で改ざんがないことを確認できます：

1. GitHub Releases から `browser-game-launcher-vX.Y.Z.exe` と `browser-game-launcher-vX.Y.Z.exe.sha256` をダウンロードする
2. PowerShell で SHA-256 ハッシュを照合する：
   ```powershell
   Get-FileHash .\browser-game-launcher-vX.Y.Z.exe -Algorithm SHA256
   Get-Content .\browser-game-launcher-vX.Y.Z.exe.sha256
   ```
3. GitHub Actions で生成されたリリースでは、GitHub Build Provenance Attestation（`gh attestation verify`）も確認できます。
4. 最も確実な方法として、本リポジトリのソースコードからご自身で `cargo build --release` して利用できます。

---

## セキュリティ設計上の主な方針

- **Site Isolation の維持**: WebView2 起動時に Chromium の Site Isolation（オリジン分離）を無効化するフラグは一切付与しません。
- **自動更新（自己置換）の不採用**: 未署名バイナリの自動差し替えによるサプライチェーンリスクを避けるため、アプリ内からの自動ダウンロード・再起動更新は行いません（GitHub Releases ページへの案内のみ）。
- **外部シェーダー検証**: 外部シェーダー取得機能は Blinue/Magpie の固定コミットハッシュ URL と組み込み SHA-256 ハッシュの一致を検証したうえで保存します。
- **診断レポートの秘匿化**: `F9` → 診断レポート生成時は、ユーザープロファイルパス・Cookie/Token/Password/Auth/Webhook URL 等の秘密項目を除外・マスクし、起動中ゲーム名も出力しません。念のため Issue 貼り付け前にも内容をご確認ください。
- **ローカル Cookie 暗号化（DPAPI）**: WebView2 の共有ログイン保持機能は Windows DPAPI（現在ユーザー専用暗号化）を使用します。これは同一 OS ユーザー権限で動作する他プロセスからの完全な隔離を保証するものではないため、信頼できないソフトと同一ユーザー環境を共有しないでください。
