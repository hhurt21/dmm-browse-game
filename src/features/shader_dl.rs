//! v1.4.0（B-01）外部シェーダーを公式の配布元（Magpie の GitHub 固定コミット）から取ってきて shaders フォルダへ置く。
//!
//! - 取れるのは下の一覧だけ（URL は固定コミットハッシュ＋SHA-256 検証付き）
//! - 取る前にライセンスを見せて確認する（ArtCNN のモデルは CC BY-NC 4.0＝非営利のみ、Magpie 移植は GPL-3.0）
//! - 取ったものは SHA-256 検証と構文解析を確かめてから .part → 本名で置く（壊れた・改ざんされたファイルを残さない）
//! - アプリには同梱しない（ユーザーが自分の PC へ取るだけ）

use std::path::Path;

pub const MAGPIE_COMMIT: &str = "e213fdaf3774fc4bd40c391f56f55845200a4a3a";

pub struct Entry {
    pub file: &'static str,
    /// Magpie の src/Effects からの場所
    pub path: &'static str,
    /// 0 = 前処理、1 = 本体（2 倍）、2 = 縮小
    pub slot: u8,
    pub desc: &'static str,
    pub license: &'static str,
    pub sha256: &'static str,
}

pub const CATALOG: &[Entry] = &[
    Entry { file: "Ani4Kv2_ArtCNN_C4F32_i2.hlsl", path: "Ani4Kv2_ArtCNN_C4F32_i2.hlsl", slot: 1, desc: "ArtCNN（いちばん高画質・重い）", license: "ArtCNN のモデル：CC BY-NC 4.0（非営利のみ）。アーキテクチャ：MIT。Magpie への移植：GPL-3.0", sha256: "d261b7b7adf8c5bce36cd07b02d7dac027656701993c08e09d9a536b3a164e09" },
    Entry { file: "Anime4K_Upscale_S.hlsl", path: "Anime4K/Anime4K_Upscale_S.hlsl", slot: 1, desc: "Anime4K v4 Upscale S（軽い）", license: "Anime4K：MIT。Magpie への移植：GPL-3.0", sha256: "1b6e528cc5154247edf6420870ee7d71cc777ae506f7d38845b74c15b83824f3" },
    Entry { file: "Anime4K_Upscale_Denoise_S.hlsl", path: "Anime4K/Anime4K_Upscale_Denoise_S.hlsl", slot: 1, desc: "Anime4K v4 Upscale＋ノイズ除去 S", license: "Anime4K：MIT。Magpie への移植：GPL-3.0", sha256: "b34c810aebcc56c81ab004b6e4e063a4105d8018a08e539b3ff79c4e40ccc305" },
    Entry { file: "FSRCNNX.hlsl", path: "FSRCNNX/FSRCNNX.hlsl", slot: 1, desc: "FSRCNNX（写真寄り）", license: "FSRCNNX：GPL-3.0。Magpie への移植：GPL-3.0", sha256: "777cb5c841295b6f17a7ccdce6c1a3b1e3df9d401e2712f6d3b4e1d493cab590" },
    Entry { file: "Anime4K_Restore_M.hlsl", path: "Anime4K/Anime4K_Restore_M.hlsl", slot: 0, desc: "Anime4K Restore M（線の補修・前処理）", license: "Anime4K：MIT。Magpie への移植：GPL-3.0", sha256: "74128adcf449befa1166025877473bc0e151de3e15a0f63851dd2ddb9588f269" },
    Entry { file: "Deband.hlsl", path: "Deband.hlsl", slot: 0, desc: "Deband（グラデーションの縞を消す・前処理）", license: "Magpie：GPL-3.0", sha256: "09cc17cb7d956835453a91edec7639230dd677ac366b3faf651a669a7cf834c7" },
    Entry { file: "SSimDownscaler.hlsl", path: "SSimDownscaler.hlsl", slot: 2, desc: "SSimDownscaler（きれいに縮める）", license: "SSimDownscaler：LGPL-3.0。Magpie への移植：GPL-3.0", sha256: "af1ce483f140d772696202af883f9c2dcaad1d55178ae6b69aac56d4e533dcb9" },
];

pub const SLOT_NAMES: [&str; 3] = ["前処理", "本体（2 倍）", "縮小"];

pub fn url_of(e: &Entry) -> String {
    format!("https://raw.githubusercontent.com/Blinue/Magpie/{MAGPIE_COMMIT}/src/Effects/{}", e.path)
}

pub fn find(file: &str) -> Option<&'static Entry> {
    CATALOG.iter().find(|e| e.file == file)
}

/// 取ってきて SHA-256 を照合し、解析できたものだけを置く（別スレッドから呼ぶ）
pub fn download(e: &Entry, dir: &Path) -> Result<(), String> {
    let bytes = crate::icon_fetch::http_get_bytes(&url_of(e), None, 4 * 1024 * 1024).ok_or("取得できませんでした（ネットワークを確認してください）")?;
    let got = crate::features::updater::sha256_hex(&bytes).ok_or("SHA-256 を計算できませんでした")?;
    if got != e.sha256 {
        return Err("取得したシェーダーの SHA-256 ハッシュが一致しませんでした（取得を中止しました）".into());
    }
    let text = String::from_utf8(bytes).map_err(|_| "文字として読めませんでした")?;
    crate::shader_chain::parse(&text).map_err(|err| format!("このアプリで使える形ではありませんでした：{err}"))?;
    std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    let part = dir.join(format!("{}.part", e.file));
    std::fs::write(&part, text.as_bytes()).map_err(|err| err.to_string())?;
    std::fs::rename(&part, dir.join(e.file)).map_err(|err| {
        let _ = std::fs::remove_file(&part);
        err.to_string()
    })
}

/// コンパイル結果のキャッシュ（shaders\cache\*.cso）を消す。消した数
pub fn clear_cache(dir: &Path) -> usize {
    let mut n = 0;
    if let Ok(rd) = std::fs::read_dir(dir.join("cache")) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            if (name.ends_with(".cso") || name.ends_with(".part")) && std::fs::remove_file(e.path()).is_ok() {
                n += 1;
            }
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_is_fixed_https_github_only() {
        let pinned_prefix = format!("https://raw.githubusercontent.com/Blinue/Magpie/{MAGPIE_COMMIT}/src/Effects/");
        for e in CATALOG {
            let u = url_of(e);
            assert!(u.starts_with(&pinned_prefix), "{u}");
            assert!(e.file.ends_with(".hlsl") && !e.file.contains(['/', '\\']));
            assert!(u.ends_with(e.file));
            assert!(e.slot <= 2 && !e.license.is_empty());
            assert_eq!(e.sha256.len(), 64);
            assert!(e.sha256.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
        }
        assert!(find("Deband.hlsl").is_some());
        assert!(find("../x.hlsl").is_none());
    }
}
