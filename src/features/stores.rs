//! 改善案：Steam・Epic Games のライブラリを読み取り専用で見て、PC 版ゲームの一覧に足す。
//! 読むのはインストール済みの一覧（Steam の libraryfolders.vdf と appmanifest_*.acf、Epic の Manifests\*.item）だけ。
//! 起動は各ランチャーの公式の URL（steam://rungameid/… と com.epicgames.launcher://apps/…）に任せる。

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::pc_games::{is_safe_product_id, pick_main_exe, PcGame};

/// 行の中の "..." を順に取り出す（\\ と \" を戻す）
fn quoted(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = line.chars();
    while let Some(c) = it.next() {
        if c != '"' {
            continue;
        }
        let mut s = String::new();
        let mut closed = false;
        while let Some(c) = it.next() {
            match c {
                '\\' => {
                    if let Some(n) = it.next() {
                        s.push(n);
                    }
                }
                '"' => {
                    closed = true;
                    break;
                }
                _ => s.push(c),
            }
        }
        if closed {
            out.push(s);
        }
    }
    out
}

/// libraryfolders.vdf の "path"
pub fn parse_library_folders(text: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for line in text.lines() {
        let q = quoted(line);
        if q.len() == 2 && q[0].eq_ignore_ascii_case("path") && !q[1].is_empty() {
            let p = PathBuf::from(&q[1]);
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// appmanifest_*.acf → (appid, 名前, installdir)。入れ終わっていないもの・道具（再頒布パッケージなど）は除く
pub fn parse_acf(text: &str) -> Option<(String, String, String)> {
    let (mut id, mut name, mut dir, mut flags) = (String::new(), String::new(), String::new(), 4u64);
    for line in text.lines() {
        let q = quoted(line);
        if q.len() != 2 {
            continue;
        }
        match q[0].to_ascii_lowercase().as_str() {
            "appid" if id.is_empty() => id = q[1].clone(),
            "name" if name.is_empty() => name = q[1].clone(),
            "installdir" if dir.is_empty() => dir = q[1].clone(),
            "stateflags" => flags = q[1].parse().unwrap_or(4),
            _ => {}
        }
    }
    let tool = name.contains("Redistributable") || name.starts_with("Proton ") || name.starts_with("Steam Linux Runtime") || id == "228980";
    // StateFlags の 4 = 入れ終わっている
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) && !dir.is_empty() && flags & 4 != 0 && !tool).then_some((id, name, dir))
}

/// Epic の Manifests\*.item → (AppName, 表示名, 入れた場所, 起動する exe)。DLC・入れかけは除く
pub fn parse_epic_item(text: &str) -> Option<(String, String, String, String)> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let app = v["AppName"].as_str()?.to_string();
    if v["bIsIncompleteInstall"].as_bool() == Some(true) {
        return None;
    }
    if let Some(main) = v["MainGameAppName"].as_str() {
        if !main.is_empty() && main != app {
            return None;
        }
    }
    if let Some(cats) = v["AppCategories"].as_array() {
        if !cats.is_empty() && !cats.iter().any(|c| c.as_str() == Some("games")) {
            return None;
        }
    }
    let name = v["DisplayName"].as_str().unwrap_or(&app).to_string();
    let dir = v["InstallLocation"].as_str().unwrap_or("").to_string();
    let exe = v["LaunchExecutable"].as_str().unwrap_or("").to_string();
    Some((app, name, dir, exe))
}

fn steam_root() -> Option<PathBuf> {
    static ROOT: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        use windows::core::w;
        use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
        let mut buf = [0u16; 520];
        let mut len = (buf.len() * 2) as u32;
        let ok = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, w!("Software\\Valve\\Steam"), w!("SteamPath"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len))
        }
        .is_ok();
        let from_reg = ok
            .then(|| {
                let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                PathBuf::from(String::from_utf16_lossy(&buf[..n]).replace('/', "\\"))
            })
            .filter(|p| p.is_dir());
        from_reg.or_else(|| [r"C:\Program Files (x86)\Steam", r"C:\Program Files\Steam"].iter().map(PathBuf::from).find(|p| p.is_dir()))
    })
    .clone()
}

/// Steam のローカルキャッシュ（librarycache）からアイコン／ヘッダー画像のパスを探す
pub fn steam_icon_path(game_id: &str) -> Option<PathBuf> {
    let appid = game_id.strip_prefix("steam_")?;
    if appid.is_empty() || !appid.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let cache = steam_root()?.join("appcache").join("librarycache");
    if !cache.is_dir() {
        return None;
    }
    for rel in [
        format!("{appid}_icon.jpg"),
        format!("{appid}_icon.png"),
        format!("{appid}_header.jpg"),
        format!("{appid}_library_600x900.jpg"),
        format!("{appid}\\header.jpg"),
        format!("{appid}\\library_600x900.jpg"),
        format!("{appid}\\logo.png"),
    ] {
        let p = cache.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Steam のインストール済みゲーム
pub fn scan_steam() -> Vec<PcGame> {
    let Some(root) = steam_root() else { return Vec::new() };
    let mut libs = fs::read_to_string(root.join("steamapps").join("libraryfolders.vdf")).map(|t| parse_library_folders(&t)).unwrap_or_default();
    // レジストリの道は小文字のことがある（大文字小文字を無視して同じ場所は 1 回だけ）
    let low = |p: &PathBuf| p.to_string_lossy().trim_end_matches('\\').to_lowercase();
    if !libs.iter().any(|l| low(l) == low(&root)) {
        libs.insert(0, root);
    }
    let mut seen: Vec<String> = Vec::new();
    libs.retain(|l| {
        let k = low(l);
        let dup = seen.contains(&k);
        seen.push(k);
        !dup
    });
    let mut out = Vec::new();
    for lib in libs.iter().take(32) {
        let apps = lib.join("steamapps");
        let Ok(rd) = fs::read_dir(&apps) else { continue };
        for e in rd.flatten().take(5000) {
            let p = e.path();
            let fname = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            if !(fname.starts_with("appmanifest_") && fname.ends_with(".acf")) {
                continue;
            }
            let Some((id, name, dir)) = fs::read_to_string(&p).ok().as_deref().and_then(parse_acf) else { continue };
            let install = apps.join("common").join(&dir);
            if out.iter().any(|g: &PcGame| g.id == format!("steam_{id}")) {
                continue;
            }
            out.push(new_game(format!("steam_{id}"), "STEAM", &name, &install, None));
        }
    }
    out
}

/// Epic Games のインストール済みゲーム
pub fn scan_epic() -> Vec<PcGame> {
    let base = std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    let Ok(rd) = fs::read_dir(base.join(r"Epic\EpicGamesLauncher\Data\Manifests")) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.flatten().take(2000) {
        let p = e.path();
        if p.extension().map(|x| x.eq_ignore_ascii_case("item")) != Some(true) {
            continue;
        }
        let Some((app, name, dir, exe)) = fs::read_to_string(&p).ok().as_deref().and_then(parse_epic_item) else { continue };
        if !is_safe_product_id(&app) {
            continue;
        }
        let install = PathBuf::from(&dir);
        let exe = (!exe.is_empty()).then(|| install.join(&exe)).filter(|x| x.is_file());
        out.push(new_game(format!("epic_{app}"), "EPIC", &name, &install, exe));
    }
    out
}

fn new_game(id: String, kind: &str, name: &str, install: &Path, exe: Option<PathBuf>) -> PcGame {
    let installed = install.is_dir();
    let exe = exe.or_else(|| installed.then(|| pick_main_exe(install, "")).flatten()).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let mut g = PcGame::new_detected(id, kind.to_string(), install.to_string_lossy().into_owned(), exe, String::new(), installed);
    if !name.trim().is_empty() {
        g.name = name.trim().to_string();
    }
    g
}

/// 両方まとめて
pub fn scan_all() -> Vec<PcGame> {
    let mut v = scan_steam();
    v.extend(scan_epic());
    v
}

/// 公式の起動 URL（Steam・Epic 以外は None）
pub fn launch_url(g: &PcGame) -> Option<Result<String, String>> {
    match g.game_type.as_str() {
        "STEAM" => Some(
            g.id.strip_prefix("steam_")
                .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
                .map(|n| format!("steam://rungameid/{n}"))
                .ok_or_else(|| "Steam の番号が読めないため起動できません".to_string()),
        ),
        "EPIC" => Some(
            g.id.strip_prefix("epic_")
                .filter(|n| is_safe_product_id(n))
                .map(|n| format!("com.epicgames.launcher://apps/{n}?action=launch&silent=true"))
                .ok_or_else(|| "Epic の名前が読めないため起動できません".to_string()),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 実機の確認用：cargo test real_store_scan -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_store_scan() {
        for g in scan_all() {
            println!("{} | {} | {} | exe={} | {:?}", g.id, g.game_type, g.name, g.exe_path, launch_url(&g));
        }
    }

    #[test]
    fn parses_steam_files() {
        let vdf = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t}\n}\n";
        assert_eq!(parse_library_folders(vdf), vec![PathBuf::from(r"C:\Program Files (x86)\Steam"), PathBuf::from(r"D:\SteamLibrary")]);
        let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"440\"\n\t\"name\"\t\t\"Team Fortress 2\"\n\t\"StateFlags\"\t\t\"4\"\n\t\"installdir\"\t\t\"Team Fortress 2\"\n}\n";
        assert_eq!(parse_acf(acf), Some(("440".into(), "Team Fortress 2".into(), "Team Fortress 2".into())));
        assert_eq!(parse_acf(&acf.replace("\"4\"", "\"1026\"")), None, "入れかけは除く");
        assert_eq!(parse_acf(&acf.replace("Team Fortress 2\"\n\t\"State", "Steamworks Common Redistributables\"\n\t\"State")), None);
    }

    #[test]
    fn parses_epic_item_and_urls() {
        let item = r#"{"AppName":"Sugar","DisplayName":"Rocket League","InstallLocation":"C:\\Games\\rocketleague","LaunchExecutable":"Binaries\\Win64\\RocketLeague.exe","MainGameAppName":"Sugar","AppCategories":["public","games","applications"]}"#;
        let (app, name, _, exe) = parse_epic_item(item).unwrap();
        assert_eq!((app.as_str(), name.as_str(), exe.as_str()), ("Sugar", "Rocket League", r"Binaries\Win64\RocketLeague.exe"));
        assert!(parse_epic_item(&item.replace("\"MainGameAppName\":\"Sugar\"", "\"MainGameAppName\":\"Other\"")).is_none(), "DLC は除く");
        let mut g = PcGame::new_detected("epic_Sugar".into(), "EPIC".into(), String::new(), String::new(), String::new(), true);
        assert_eq!(launch_url(&g), Some(Ok("com.epicgames.launcher://apps/Sugar?action=launch&silent=true".into())));
        g.game_type = "STEAM".into();
        g.id = "steam_440".into();
        assert_eq!(launch_url(&g), Some(Ok("steam://rungameid/440".into())));
        g.id = "steam_4&x".into();
        assert!(matches!(launch_url(&g), Some(Err(_))));
        g.game_type = "GCL".into();
        assert_eq!(launch_url(&g), None);
    }
}
