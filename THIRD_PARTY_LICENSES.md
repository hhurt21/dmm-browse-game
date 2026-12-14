# サードパーティライセンス・著作権表記 (`THIRD_PARTY_LICENSES.md`)

ブラゲランチャー（旧名 PlayCockpit、exe 名 `browser-game-launcher`）本体は [MIT License](LICENSE) で公開されています。  
本ソフトウェアに組み込まれているサードパーティ製コード・シェーダー・依存クレート、およびユーザーが任意で外部取得できるシェーダーのライセンス条件は以下のとおりです。

---

## 1. バイナリ内に組み込まれているサードパーティ製コード

### Anime4K (`src/anime4k_cnn.hlsl`)

本アプリの内蔵 AI 超解像シェーダー（`src/anime4k_cnn.hlsl`）は、[bloc97/Anime4K](https://github.com/bloc97/Anime4K) の `Anime4K_Upscale_CNN_x2_M` を Direct3D 11 HLSL 向けに移植して利用しています。

```text
MIT License

Copyright (c) 2019-2021 bloc97
All rights reserved.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

---

## 2. 主な Rust 依存クレート (`Cargo.toml`)

| クレート | ライセンス | 用途 |
| :--- | :--- | :--- |
| `wry` | Apache-2.0 OR MIT | OS ネイティブ WebView2 ラッパー |
| `tao` | Apache-2.0 | マルチウィンドウ・イベントループ |
| `webview2-com` | MIT | WebView2 COM / DevTools Protocol バインディング |
| `serde_json` | MIT OR Apache-2.0 | JSON 設定・IPC シリアライズ |
| `windows` / `windows-core` | MIT OR Apache-2.0 | Windows API / WinRT / Direct2D / Direct3D 11 / Media Foundation / WASAPI |
| `embed-resource` (build-dep) | MIT | Windows リソース（アイコン・マニフェスト）埋め込み |

※ 各クレートの推移的依存クレート（`Cargo.lock` 記載）は MIT / Apache-2.0 / Unicode-3.0 / BSD 系等の寛容型 OSS ライセンスで提供されています。

---

## 3. ユーザーが任意に外部取得するシェーダー（本体未同梱）

`F9` 設定内の「配布元から取ってくる」機能を使うと、利用者の明示操作によって [Blinue/Magpie](https://github.com/Blinue/Magpie) の固定コミットからシェーダー（`.hlsl`）をダウンロードし、`%LOCALAPPDATA%\PlayCockpit\shaders\` へ保存できます。  
これらは **ブラゲランチャーの配布バイナリおよびリポジトリには同梱されず**、各シェーダー固有のライセンスが適用されます：

| ファイル名 | 上流ライセンス | 注意事項 |
| :--- | :--- | :--- |
| `Ani4Kv2_ArtCNN_C4F32_i2.hlsl` | モデル: **CC BY-NC 4.0**（非営利のみ）<br>アーキテクチャ: MIT / Magpie 移植: **GPL-3.0** | 非営利利用のみ許可 |
| `Anime4K_Upscale_S.hlsl` | Anime4K: MIT / Magpie 移植: **GPL-3.0** | GPL-3.0 条件に従って利用 |
| `Anime4K_Upscale_Denoise_S.hlsl` | Anime4K: MIT / Magpie 移植: **GPL-3.0** | GPL-3.0 条件に従って利用 |
| `Anime4K_Restore_M.hlsl` | Anime4K: MIT / Magpie 移植: **GPL-3.0** | GPL-3.0 条件に従って利用 |
| `FSRCNNX.hlsl` | FSRCNNX: **GPL-3.0** / Magpie 移植: **GPL-3.0** | GPL-3.0 条件に従って利用 |
| `Deband.hlsl` | Magpie: **GPL-3.0** | GPL-3.0 条件に従って利用 |
| `SSimDownscaler.hlsl` | SSimDownscaler: **LGPL-3.0** / Magpie 移植: **GPL-3.0** | GPL-3.0 条件に従って利用 |

取得前にはアプリ画面上にライセンス情報が表示され、取得時は固定コミットハッシュ URL と SHA-256 ハッシュ検証を行います。
