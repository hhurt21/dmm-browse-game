use std::path::Path;

#[link(name = "cabinet")]
extern "system" {
    fn CreateCompressor(alg: u32, alloc: *const core::ffi::c_void, handle: *mut usize) -> i32;
    fn Compress(
        handle: usize,
        src: *const u8,
        src_len: usize,
        dst: *mut u8,
        dst_len: usize,
        out_len: *mut usize,
    ) -> i32;
    fn CloseCompressor(handle: usize) -> i32;
}

fn minify_text_asset(data: &[u8], is_hlsl: bool) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(data) else {
        return data.to_vec();
    };
    let mut cleaned = String::with_capacity(text.len());
    if is_hlsl {
        let mut rest = text;
        while let Some(start) = rest.find("/*") {
            cleaned.push_str(&rest[..start]);
            if let Some(end) = rest[start + 2..].find("*/") {
                rest = &rest[start + 2 + end + 2..];
            } else {
                rest = "";
                break;
            }
        }
        cleaned.push_str(rest);
    }
    let src = if is_hlsl { cleaned.as_str() } else { text };
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
        let s = if is_hlsl { line.split("//").next().unwrap_or("") } else { line };
        let trimmed = s.trim();
        if trimmed.is_empty() || (!is_hlsl && trimmed.starts_with("//")) {
            continue;
        }
        if is_hlsl && !trimmed.starts_with('#') {
            let mut prev_ws = false;
            for ch in trimmed.chars() {
                if ch.is_ascii_whitespace() {
                    if !prev_ws {
                        out.push(' ');
                        prev_ws = true;
                    }
                } else {
                    out.push(ch);
                    prev_ws = false;
                }
            }
        } else {
            out.push_str(trimmed);
        }
        out.push('\n');
    }
    out.into_bytes()
}

fn lzms_compress_bytes(data: &[u8], out_name: &str) {
    let out_dir = std::env::var("OUT_DIR").unwrap();
    let dst_path = Path::new(&out_dir).join(out_name);
    unsafe {
        let mut h = 0usize;
        assert!(CreateCompressor(5, core::ptr::null(), &mut h) != 0, "CreateCompressor failed");
        let mut need = 0usize;
        Compress(h, data.as_ptr(), data.len(), core::ptr::null_mut(), 0, &mut need);
        let mut buf = vec![0u8; need];
        let mut got = 0usize;
        let ok = Compress(h, data.as_ptr(), data.len(), buf.as_mut_ptr(), buf.len(), &mut got);
        CloseCompressor(h);
        assert!(ok != 0, "LZMS Compress failed");
        buf.truncate(got);
        std::fs::write(&dst_path, &buf).expect("圧縮アセットを書き込めませんでした");
    }
}

fn push_packed_chunk(pack: &mut Vec<u8>, raw: &[u8], is_hlsl: bool) {
    let min = minify_text_asset(raw, is_hlsl);
    pack.extend_from_slice(&(min.len() as u32).to_le_bytes());
    pack.extend_from_slice(&min);
}

/// exe の版番号を Cargo.toml の version から作る（app.rc の書き換え忘れで古い版番号が出ていた）
fn versioned_rc() -> std::path::PathBuf {
    let ver = std::env::var("CARGO_PKG_VERSION").unwrap();
    let mut nums = ver.split(['.', '-', '+']).map(|s| s.parse::<u32>().unwrap_or(0));
    let (a, b, c) = (nums.next().unwrap_or(0), nums.next().unwrap_or(0), nums.next().unwrap_or(0));
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap().replace('\\', "/");
    let src = std::fs::read_to_string("assets/app.rc").expect("app.rc を読めませんでした");
    let mut out = String::with_capacity(src.len() + 256);
    for line in src.lines() {
        let t = line.trim_start();
        let l = if t.starts_with("FILEVERSION") {
            format!("FILEVERSION     {a},{b},{c},0")
        } else if t.starts_with("PRODUCTVERSION") {
            format!("PRODUCTVERSION  {a},{b},{c},0")
        } else if t.contains("\"FileVersion\"") {
            format!("            VALUE \"FileVersion\",      \"{a}.{b}.{c}.0\"")
        } else if t.contains("\"ProductVersion\"") {
            format!("            VALUE \"ProductVersion\",   \"{a}.{b}.{c}.0\"")
        } else {
            line.replace("\"icon.ico\"", &format!("\"{dir}/assets/icon.ico\""))
                .replace("\"app.manifest\"", &format!("\"{dir}/assets/app.manifest\""))
        };
        out.push_str(&l);
        out.push_str("\r\n");
    }
    let p = Path::new(&std::env::var("OUT_DIR").unwrap()).join("app.rc");
    std::fs::write(&p, out).expect("app.rc を書けませんでした");
    p
}

fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    embed_resource::compile(versioned_rc(), embed_resource::NONE)
        .manifest_optional()
        .expect("リソースを埋め込めませんでした");

    let mut pack = Vec::new();
    let mut js_combined = Vec::new();
    for p in ["src/js/subframe.js", "src/js/core.js", "src/js/padmap.js", "src/js/page_ui.js"] {
        println!("cargo:rerun-if-changed={p}");
        js_combined.extend_from_slice(&std::fs::read(p).expect("JS 分割アセットを読み込めませんでした"));
        js_combined.push(b'\n');
    }
    push_packed_chunk(&mut pack, &js_combined, false);
    for (p, is_hlsl) in [
        ("src/shader.hlsl", true),
        ("src/anime4k_cnn.hlsl", true),
        ("src/recorder/bgra_to_nv12.hlsl", true),
        ("src/shader_prelude.hlsl", true),
        ("src/preset_catalog.tsv", false),
        ("src/blocked_patterns.txt", false),
    ] {
        println!("cargo:rerun-if-changed={p}");
        let raw = std::fs::read(p).expect("アセットを読み込めませんでした");
        push_packed_chunk(&mut pack, &raw, is_hlsl);
    }
    println!("cargo:rerun-if-changed=src/native_ui/settings_f9.rs");
    push_packed_chunk(&mut pack, f9_index("src/native_ui/settings_f9.rs").as_bytes(), false);
    println!("cargo:rerun-if-changed=src/whats_new.txt");
    push_packed_chunk(&mut pack, &std::fs::read("src/whats_new.txt").expect("whats_new.txt を読めませんでした"), false);
    // 英語の画面の表（src/i18n.rs）
    println!("cargo:rerun-if-changed=src/i18n_en.txt");
    push_packed_chunk(&mut pack, &std::fs::read("src/i18n_en.txt").expect("i18n_en.txt を読めませんでした"), false);
    lzms_compress_bytes(&pack, "assets_pack.lzms");
}

/// 改善案：F9 の検索用の索引。タブの関数（fn display など）の中の日本語の文字列を
/// 「タブ\t見出し\t文字」の行にする（見出しは c.h3 の文字。format! の中身は入れない）
fn f9_index(path: &str) -> String {
    const TABS: [&str; 6] = ["display", "perf", "guard", "rec", "tools", "extra"];
    let src = std::fs::read_to_string(path).unwrap_or_default();
    let mut out = String::new();
    let mut tab: Option<&str> = None;
    let mut head = String::new();
    for line in src.lines() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("fn ").or_else(|| t.strip_prefix("pub fn ")) {
            let name = rest.split(['(', '<']).next().unwrap_or("");
            tab = TABS.iter().copied().find(|x| *x == name);
            head.clear();
            continue;
        }
        let Some(tab) = tab else { continue };
        if t.starts_with("//") {
            continue;
        }
        let lits = string_literals(t);
        if t.contains("c.h3(ui, \"") {
            if let Some(h) = lits.first() {
                head = h.clone();
                out.push_str(&format!("{tab}\t{head}\t{head}\n"));
            }
            continue;
        }
        for s in lits {
            if s.is_ascii() || s.contains('{') || s.chars().count() < 2 {
                continue;
            }
            out.push_str(&format!("{tab}\t{head}\t{s}\n"));
        }
    }
    out
}

/// 1 行の中の "..." を取り出す（\" と \\ だけ戻す）
fn string_literals(line: &str) -> Vec<String> {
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
                        s.push(if n == 'n' { ' ' } else { n });
                    }
                }
                '"' => {
                    closed = true;
                    break;
                }
                '\t' => s.push(' '),
                _ => s.push(c),
            }
        }
        if closed {
            out.push(s);
        }
    }
    out
}
