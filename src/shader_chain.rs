//! v1.1.0 外部シェーダー：Magpie 形式（MagpieFX v4）のエフェクト `.hlsl` を読み込み、超解像の「2 倍拡大」の段として実行する。
//!
//! - 置き場所は `%LOCALAPPDATA%\BrowserGameLauncher\shaders\`（Magpie の `src/Effects` にある ArtCNN 版・Anime4K v4・FSRCNNX などをそのまま置ける）
//! - 対応：`//!TEXTURE`（WIDTH / HEIGHT / FORMAT）・`//!SAMPLER`（FILTER / ADDRESS）・`//!PARAMETER`（既定値で固定）・`//!COMMON`・
//!   `//!PASS`（IN / OUT / BLOCK_SIZE / NUM_THREADS / STYLE PS・CS）。`//!SOURCE`（画像ファイルのテクスチャ）は未対応
//! - 各パスはコンピュートシェーダーとして個別にコンパイルし（別スレッド・`.cso` を `shaders\cache` に保存）、その間は内蔵の超解像で表示を続ける
//! - FP16 は使わない（MF = float）。INPUT は前処理後の画像、OUTPUT は既定で入力の 2 倍

#[allow(unused_imports)]
use crate::ssort::SSort;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use windows::core::PCSTR;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11ComputeShader, ID3D11Device, ID3D11DeviceContext, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11UnorderedAccessView, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_UNORDERED_ACCESS,
    D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_SAMPLER_DESC,
    D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE_ADDRESS_WRAP, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::*;

// ---- 解析 ----

#[derive(Clone, Debug)]
pub struct TexDecl {
    pub name: String,
    pub w: Option<String>,
    pub h: Option<String>,
    pub format: String,
}

#[derive(Clone, Debug)]
pub struct SampDecl {
    pub name: String,
    pub linear: bool,
    pub wrap: bool,
}

#[derive(Clone, Debug)]
pub struct Pass {
    pub index: u32,
    pub desc: String,
    pub ps_style: bool,
    pub ins: Vec<String>,
    pub outs: Vec<String>,
    pub block: (u32, u32),
    pub threads: (u32, u32, u32),
    pub code: String,
}

#[derive(Clone, Debug, Default)]
pub struct Effect {
    pub textures: Vec<TexDecl>,
    pub samplers: Vec<SampDecl>,
    pub common: String,
    pub passes: Vec<Pass>,
}

fn dir_arg(line: &str, name: &str) -> Option<String> {
    let t = line.trim();
    let rest = t.strip_prefix("//!")?;
    let rest = rest.strip_prefix(name)?;
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    Some(rest.trim().to_string())
}

fn is_dir(line: &str) -> bool {
    line.trim_start().starts_with("//!")
}

fn list(s: &str) -> Vec<String> {
    s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

fn nums(s: &str) -> Vec<u32> {
    s.split(',').filter_map(|x| x.trim().parse().ok()).collect()
}

/// 宣言の行（`Texture2D NAME;` など）から名前を取る
fn decl_name(line: &str, kw: &str) -> Option<String> {
    let t = line.trim();
    let rest = t.strip_prefix(kw)?;
    let rest = rest.trim_start();
    let rest = if rest.starts_with('<') { rest.split_once('>')?.1.trim_start() } else { rest };
    let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
    (!name.is_empty()).then_some(name)
}

pub fn parse(src: &str) -> Result<Effect, String> {
    let lines: Vec<&str> = src.lines().collect();
    let mut e = Effect::default();
    let mut i = 0;
    let mut cur_pass: Option<Pass> = None;
    let mut in_common = false;
    let mut magpie = false;
    // パスの頭の指示（コードが始まるまで）
    let mut pass_header = false;
    while i < lines.len() {
        let line = lines[i];
        let t = line.trim();
        if dir_arg(t, "MAGPIE").is_some() {
            magpie = true;
            i += 1;
            continue;
        }
        if let Some(arg) = dir_arg(t, "PASS") {
            if let Some(p) = cur_pass.take() {
                e.passes.push(p);
            }
            in_common = false;
            let n = arg.parse().unwrap_or(e.passes.len() as u32 + 1);
            cur_pass = Some(Pass { index: n, desc: String::new(), ps_style: false, ins: vec![], outs: vec![], block: (0, 0), threads: (0, 0, 0), code: String::new() });
            pass_header = true;
            i += 1;
            continue;
        }
        if let Some(p) = cur_pass.as_mut() {
            if pass_header && is_dir(t) {
                if let Some(v) = dir_arg(t, "DESC") {
                    p.desc = v;
                } else if let Some(v) = dir_arg(t, "STYLE") {
                    p.ps_style = v.eq_ignore_ascii_case("PS");
                } else if let Some(v) = dir_arg(t, "IN") {
                    p.ins = list(&v);
                } else if let Some(v) = dir_arg(t, "OUT") {
                    p.outs = list(&v);
                } else if let Some(v) = dir_arg(t, "BLOCK_SIZE") {
                    let n = nums(&v);
                    let w = n.first().copied().unwrap_or(16);
                    p.block = (w, n.get(1).copied().unwrap_or(w));
                } else if let Some(v) = dir_arg(t, "NUM_THREADS") {
                    let n = nums(&v);
                    p.threads = (n.first().copied().unwrap_or(1), n.get(1).copied().unwrap_or(1), n.get(2).copied().unwrap_or(1));
                } else if dir_arg(t, "COMMON").is_some() {
                    return Err(format!("パス {} の途中に //!COMMON があります", p.index));
                }
                i += 1;
                continue;
            }
            if dir_arg(t, "COMMON").is_some() {
                if let Some(p) = cur_pass.take() {
                    e.passes.push(p);
                }
                in_common = true;
                i += 1;
                continue;
            }
            pass_header = false;
            p.code.push_str(line);
            p.code.push('\n');
            i += 1;
            continue;
        }
        // ---- パスより前：宣言 ----
        if dir_arg(t, "TEXTURE").is_some() {
            in_common = false;
            let mut d = TexDecl { name: String::new(), w: None, h: None, format: String::new() };
            i += 1;
            while i < lines.len() {
                let l = lines[i].trim();
                if let Some(v) = dir_arg(l, "WIDTH") {
                    d.w = Some(v);
                } else if let Some(v) = dir_arg(l, "HEIGHT") {
                    d.h = Some(v);
                } else if let Some(v) = dir_arg(l, "FORMAT") {
                    d.format = v;
                } else if dir_arg(l, "SOURCE").is_some() {
                    return Err("画像ファイルのテクスチャ（//!SOURCE）には対応していません".into());
                } else if l.is_empty() || l.starts_with("//") && !is_dir(l) {
                } else if let Some(n) = decl_name(l, "Texture2D") {
                    d.name = n;
                    i += 1;
                    break;
                } else {
                    return Err(format!("テクスチャの宣言が読めません：{l}"));
                }
                i += 1;
            }
            if d.name.is_empty() {
                return Err("テクスチャの名前がありません".into());
            }
            e.textures.push(d);
            continue;
        }
        if dir_arg(t, "SAMPLER").is_some() {
            in_common = false;
            let mut d = SampDecl { name: String::new(), linear: true, wrap: false };
            i += 1;
            while i < lines.len() {
                let l = lines[i].trim();
                if let Some(v) = dir_arg(l, "FILTER") {
                    d.linear = !v.eq_ignore_ascii_case("POINT");
                } else if let Some(v) = dir_arg(l, "ADDRESS") {
                    d.wrap = v.eq_ignore_ascii_case("WRAP");
                } else if l.is_empty() || l.starts_with("//") && !is_dir(l) {
                } else if let Some(n) = decl_name(l, "SamplerState") {
                    d.name = n;
                    i += 1;
                    break;
                } else {
                    return Err(format!("サンプラーの宣言が読めません：{l}"));
                }
                i += 1;
            }
            e.samplers.push(d);
            continue;
        }
        if dir_arg(t, "PARAMETER").is_some() {
            in_common = false;
            let mut def = String::from("0");
            i += 1;
            while i < lines.len() {
                let l = lines[i].trim();
                if let Some(v) = dir_arg(l, "DEFAULT") {
                    def = v;
                } else if is_dir(l) || l.is_empty() || l.starts_with("//") {
                } else {
                    // `float name;` → 既定値で固定（MP_INLINE_PARAMS）
                    let decl = l.trim_end_matches(';').trim();
                    let mut it = decl.split_whitespace();
                    let ty = it.next().unwrap_or("float");
                    let name = it.next().unwrap_or("").trim_end_matches(';');
                    e.common.push_str(&format!("static const {ty} {name} = {def};\n"));
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if dir_arg(t, "COMMON").is_some() {
            in_common = true;
            i += 1;
            continue;
        }
        // 効果のない指示・Magpie 用のスタブ
        if is_dir(t) || t.starts_with("#include") && t.contains("StubDefs") {
            i += 1;
            continue;
        }
        let _ = in_common;
        e.common.push_str(line);
        e.common.push('\n');
        i += 1;
    }
    if let Some(p) = cur_pass.take() {
        e.passes.push(p);
    }
    if !magpie {
        return Err("Magpie 形式のエフェクトではありません（//!MAGPIE EFFECT がありません）".into());
    }
    if e.passes.is_empty() {
        return Err("パス（//!PASS）がありません".into());
    }
    for p in &e.passes {
        if p.outs.is_empty() {
            return Err(format!("パス {} に //!OUT がありません", p.index));
        }
        if !p.ps_style && (p.block.0 == 0 || p.block.1 == 0 || p.threads.0 == 0 || p.threads.1 == 0 || p.threads.2 == 0) {
            return Err(format!("パス {} に //!BLOCK_SIZE か //!NUM_THREADS がありません", p.index));
        }
    }
    if !e.passes.last().map(|p| p.outs.iter().any(|o| o == "OUTPUT")).unwrap_or(false) {
        return Err("最後のパスが OUTPUT に書いていません".into());
    }
    Ok(e)
}

/// `INPUT_WIDTH * 2` などの式（+ - * / 括弧・数）
pub fn eval(expr: &str, iw: u32, ih: u32, ow: u32, oh: u32) -> Result<u32, String> {
    fn tokens(s: &str) -> Vec<String> {
        let mut out = Vec::new();
        let cs: Vec<char> = s.chars().collect();
        let mut i = 0;
        while i < cs.len() {
            let c = cs[i];
            if c.is_whitespace() {
                i += 1;
            } else if c.is_ascii_digit() || c == '.' {
                let st = i;
                while i < cs.len() && (cs[i].is_ascii_digit() || cs[i] == '.') {
                    i += 1;
                }
                out.push(cs[st..i].iter().collect());
            } else if c.is_alphabetic() || c == '_' {
                let st = i;
                while i < cs.len() && (cs[i].is_alphanumeric() || cs[i] == '_') {
                    i += 1;
                }
                out.push(cs[st..i].iter().collect());
            } else {
                out.push(c.to_string());
                i += 1;
            }
        }
        out
    }
    struct P<'a> {
        t: &'a [String],
        i: usize,
        v: [f64; 4],
    }
    impl P<'_> {
        fn peek(&self) -> Option<String> {
            self.t.get(self.i).cloned()
        }
        fn expr(&mut self) -> Result<f64, String> {
            let mut v = self.term()?;
            while let Some(op) = self.peek() {
                if op == "+" || op == "-" {
                    let op = op.as_str();
                    self.i += 1;
                    let r = self.term()?;
                    v = if op == "+" { v + r } else { v - r };
                } else {
                    break;
                }
            }
            Ok(v)
        }
        fn term(&mut self) -> Result<f64, String> {
            let mut v = self.atom()?;
            while let Some(op) = self.peek() {
                if op == "*" || op == "/" {
                    let op = op.as_str();
                    self.i += 1;
                    let r = self.atom()?;
                    v = if op == "*" { v * r } else { v / r.max(1e-9) };
                } else {
                    break;
                }
            }
            Ok(v)
        }
        fn atom(&mut self) -> Result<f64, String> {
            let t = self.peek().ok_or("式が途中で終わっています")?;
            self.i += 1;
            match t.as_str() {
                "(" => {
                    let v = self.expr()?;
                    if self.peek().as_deref() == Some(")") {
                        self.i += 1;
                    }
                    Ok(v)
                }
                "-" => Ok(-self.atom()?),
                "INPUT_WIDTH" => Ok(self.v[0]),
                "INPUT_HEIGHT" => Ok(self.v[1]),
                "OUTPUT_WIDTH" => Ok(self.v[2]),
                "OUTPUT_HEIGHT" => Ok(self.v[3]),
                n => n.parse::<f64>().ok().filter(|x| x.is_finite()).ok_or_else(|| format!("式が読めません：{n}")),
            }
        }
    }
    let t = tokens(expr);
    let mut p = P { t: &t, i: 0, v: [iw as f64, ih as f64, ow as f64, oh as f64] };
    let v = p.expr()?;
    if !v.is_finite() {
        return Err(format!("式の値が不正です：{expr}"));
    }
    Ok(v.round().max(1.0) as u32)
}

/// 形式 → (DXGI, 書き込み時の型, 成分数)
fn format_info(f: &str) -> (DXGI_FORMAT, &'static str, u32) {
    match f {
        "R32G32B32A32_FLOAT" => (DXGI_FORMAT_R32G32B32A32_FLOAT, "float", 4),
        "R16G16B16A16_UNORM" => (DXGI_FORMAT_R16G16B16A16_UNORM, "unorm float", 4),
        "R16G16B16A16_SNORM" => (DXGI_FORMAT_R16G16B16A16_SNORM, "snorm float", 4),
        "R32G32_FLOAT" => (DXGI_FORMAT_R32G32_FLOAT, "float", 2),
        "R10G10B10A2_UNORM" => (DXGI_FORMAT_R10G10B10A2_UNORM, "unorm float", 4),
        "R11G11B10_FLOAT" => (DXGI_FORMAT_R11G11B10_FLOAT, "float", 3),
        "R8G8B8A8_UNORM" => (DXGI_FORMAT_R8G8B8A8_UNORM, "unorm float", 4),
        "R8G8B8A8_SNORM" => (DXGI_FORMAT_R8G8B8A8_SNORM, "snorm float", 4),
        "R16G16_FLOAT" => (DXGI_FORMAT_R16G16_FLOAT, "float", 2),
        "R16G16_UNORM" => (DXGI_FORMAT_R16G16_UNORM, "unorm float", 2),
        "R16G16_SNORM" => (DXGI_FORMAT_R16G16_SNORM, "snorm float", 2),
        "R32_FLOAT" => (DXGI_FORMAT_R32_FLOAT, "float", 1),
        "R8G8_UNORM" => (DXGI_FORMAT_R8G8_UNORM, "unorm float", 2),
        "R8G8_SNORM" => (DXGI_FORMAT_R8G8_SNORM, "snorm float", 2),
        "R16_FLOAT" => (DXGI_FORMAT_R16_FLOAT, "float", 1),
        "R16_UNORM" => (DXGI_FORMAT_R16_UNORM, "unorm float", 1),
        "R16_SNORM" => (DXGI_FORMAT_R16_SNORM, "snorm float", 1),
        "R8_UNORM" => (DXGI_FORMAT_R8_UNORM, "unorm float", 1),
        "R8_SNORM" => (DXGI_FORMAT_R8_SNORM, "snorm float", 1),
        // OUTPUT・形式なし・R16G16B16A16_FLOAT
        _ => (DXGI_FORMAT_R16G16B16A16_FLOAT, "float", 4),
    }
}

fn vec_ty(base: &str, n: u32) -> String {
    if n == 1 { base.to_string() } else { format!("{base}{n}") }
}

fn tex_format(e: &Effect, name: &str) -> String {
    e.textures.iter().find(|t| t.name == name).map(|t| t.format.clone()).unwrap_or_default()
}

/// パス 1 本分のコンピュートシェーダーの全文（入口は `__M`）
/// v1.4.0（F-03）半精度（FP16）：Magpie と同じく MF 型を min16float にする（速いが画質がわずかに落ちる）
fn prelude(fp16: bool) -> String {
    let pre = crate::codec::asset_str(crate::codec::ASSET_SHADER_PRELUDE_HLSL);
    if !fp16 {
        return pre;
    }
    pre.lines()
        .map(|l| {
            if l == "#define MP_FP16 0" {
                "#define MP_FP16 1".to_string()
            } else if l.starts_with("#define MF") {
                l.replacen(" float", " min16float", 1)
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// 選択の文字列「パス」または「パス|fp16」を分ける
pub fn split_want(w: &str) -> (&str, bool) {
    match w.strip_suffix("|fp16") {
        Some(p) => (p, true),
        None => (w, false),
    }
}

#[cfg(test)]
pub fn pass_source(e: &Effect, pi: usize) -> String {
    pass_source_ex(e, pi, false)
}

pub fn pass_source_ex(e: &Effect, pi: usize, fp16: bool) -> String {
    let p = &e.passes[pi];
    let (bw, bh) = if p.ps_style { (8, 8) } else { p.block };
    let (tx, ty, tz) = if p.ps_style { (8, 8, 1) } else { p.threads };
    let mut s = String::with_capacity(4096 + p.code.len() + e.common.len());
    s.push_str(&format!(
        "#define MP_BLOCK_WIDTH {bw}\n#define MP_BLOCK_HEIGHT {bh}\n#define MP_NUM_THREADS_X {tx}\n#define MP_NUM_THREADS_Y {ty}\n#define MP_NUM_THREADS_Z {tz}\n#define MP_PS_STYLE {}\n#define MP_PASS_INDEX {}\n",
        p.ps_style as u32, p.index
    ));
    s.push_str(&prelude(fp16));
    for (k, name) in p.ins.iter().enumerate() {
        let n = if name == "INPUT" { 4 } else { format_info(&tex_format(e, name)).2 };
        s.push_str(&format!("Texture2D<{}> {name} : register(t{k});\n", vec_ty("float", n)));
    }
    for (k, name) in p.outs.iter().enumerate() {
        let (_, ty, n) = if name == "OUTPUT" { format_info("") } else { format_info(&tex_format(e, name)) };
        s.push_str(&format!("RWTexture2D<{}> {name} : register(u{k});\n", vec_ty(ty, n)));
    }
    for (k, sp) in e.samplers.iter().enumerate() {
        s.push_str(&format!("SamplerState {} : register(s{k});\n", sp.name));
    }
    s.push_str(&e.common);
    s.push('\n');
    s.push_str(&p.code);
    s.push('\n');
    let f = format!("Pass{}", p.index);
    if p.ps_style {
        s.push_str("[numthreads(8, 8, 1)]\nvoid __M(uint3 __id : SV_DispatchThreadID) {\n");
        s.push_str("    if (__id.x >= __passOutSize.x || __id.y >= __passOutSize.y) return;\n");
        s.push_str("    float2 pos = (__id.xy + 0.5f) * __passOutPt;\n");
        if p.outs.len() == 1 {
            s.push_str(&format!("    {}[__id.xy] = {f}(pos);\n", p.outs[0]));
        } else {
            let vars: Vec<String> = (0..p.outs.len()).map(|k| format!("__t{k}")).collect();
            s.push_str(&format!("    MF4 {};\n", vars.join(", ")));
            s.push_str(&format!("    {f}(pos, {});\n", vars.join(", ")));
            for (k, o) in p.outs.iter().enumerate() {
                s.push_str(&format!("    {o}[__id.xy] = __t{k};\n"));
            }
        }
        s.push_str("}\n");
    } else {
        s.push_str(&format!(
            "[numthreads({tx}, {ty}, {tz})]\nvoid __M(uint3 __tid : SV_GroupThreadID, uint3 __gid : SV_GroupID) {{\n    {f}(__gid.xy * uint2({bw}, {bh}), __tid);\n}}\n"
        ));
    }
    s
}

fn fnv64(s: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// v1.1.1 `.cso` の頭：目印 4 バイト＋元の文の長さ（u32）＋元の文のハッシュ（u64）＋中身の長さ（u32）
const CSO_MAGIC: &[u8; 4] = b"DFP1";
const CSO_HEAD: usize = 20;

fn cso_head(src: &str, body_len: usize) -> [u8; CSO_HEAD] {
    let mut h = [0u8; CSO_HEAD];
    h[..4].copy_from_slice(CSO_MAGIC);
    h[4..8].copy_from_slice(&(src.len() as u32).to_le_bytes());
    h[8..16].copy_from_slice(&fnv64(src.as_bytes()).to_le_bytes());
    h[16..20].copy_from_slice(&(body_len as u32).to_le_bytes());
    h
}

/// 保存済みの `.cso` が、この文から作った完全なものなら中身を返す（途中で切れた・古い形式・別の文なら None）
fn cso_read(b: &[u8], src: &str) -> Option<Vec<u8>> {
    if b.len() <= CSO_HEAD {
        return None;
    }
    let body = &b[CSO_HEAD..];
    (b[..CSO_HEAD] == cso_head(src, body.len())).then(|| body.to_vec())
}

/// コンパイル（`.cso` のディスクキャッシュ付き。書き込みは .part に書いてから名前を変えるので、途中で落ちても壊れたキャッシュは残らない）
fn compile_cs(src: &str, cache_dir: &Path) -> Result<Vec<u8>, String> {
    let key = format!("{:016x}.cso", fnv64(src.as_bytes()));
    let cpath = cache_dir.join(&key);
    if let Ok(b) = std::fs::read(&cpath) {
        if let Some(v) = cso_read(&b, src) {
            return Ok(v);
        }
        let _ = std::fs::remove_file(&cpath);
    }
    unsafe {
        let mut blob = None;
        let mut err = None;
        // D3DCOMPILE_OPTIMIZATION_LEVEL3
        let res = D3DCompile(src.as_ptr() as *const c_void, src.len(), None, None, None, PCSTR(c"__M".as_ptr().cast()), PCSTR(c"cs_5_0".as_ptr().cast()), 1 << 15, 0, &mut blob, Some(&mut err));
        if res.is_err() {
            let msg = err
                .map(|eb| String::from_utf8_lossy(std::slice::from_raw_parts(eb.GetBufferPointer() as *const u8, eb.GetBufferSize())).into_owned())
                .unwrap_or_default();
            let first = msg.lines().find(|l| l.contains("error")).unwrap_or(msg.lines().next().unwrap_or("")).trim().to_string();
            return Err(if first.is_empty() { "コンパイルに失敗しました".into() } else { first });
        }
        let b = blob.ok_or("コンパイル結果がありません")?;
        let v = std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec();
        let _ = std::fs::create_dir_all(cache_dir);
        let part = cache_dir.join(format!("{key}.part"));
        let mut out = cso_head(src, v.len()).to_vec();
        out.extend_from_slice(&v);
        if std::fs::write(&part, &out).is_ok() && std::fs::rename(&part, &cpath).is_err() {
            let _ = std::fs::remove_file(&part);
        }
        Ok(v)
    }
}

pub struct Compiled {
    pub effect: Effect,
    pub bytecode: Vec<Vec<u8>>,
}

// ---- 読み込みの受け渡し（UI スレッド → 超解像スレッド）----

/// v1.1.1 外部シェーダーの 3 つの枠：前処理（元の大きさのまま）→ 本体（2 倍）→ 縮小（画面の大きさへ）
pub const SLOT_PRE: usize = 0;
pub const SLOT_MAIN: usize = 1;
pub const SLOT_DOWN: usize = 2;
pub const SLOTS: usize = 3;
const SLOT_LABEL: [&str; SLOTS] = ["前処理", "本体", "縮小"];

type Ready = Option<(String, Result<Arc<Compiled>, String>)>;

static WANT: Mutex<[String; SLOTS]> = Mutex::new([String::new(), String::new(), String::new()]);
static READY: Mutex<[Ready; SLOTS]> = Mutex::new([None, None, None]);
static STATE: Mutex<[String; SLOTS]> = Mutex::new([String::new(), String::new(), String::new()]);
static ACTIVE: Mutex<[String; SLOTS]> = Mutex::new([String::new(), String::new(), String::new()]);
/// v1.1.1 コンパイルの世代（枠ごと）。選び直すと増え、古い世代の結果は捨てる（後から終わった古い結果で上書きしない）
static GEN: [std::sync::atomic::AtomicU32; SLOTS] = [const { std::sync::atomic::AtomicU32::new(0) }; SLOTS];
/// コンパイルの進み（済んだパス数 << 16 | 全パス数）。0 = コンパイルしていない
static PROGRESS: [std::sync::atomic::AtomicU32; SLOTS] = [const { std::sync::atomic::AtomicU32::new(0) }; SLOTS];

fn set_state(slot: usize, s: String) {
    if let Ok(mut g) = STATE.lock() {
        g[slot] = s;
    }
    crate::upscale::poke_status_views();
}

/// どれかの枠がコンパイル中なら（済んだパス数, 全パス数）
pub fn progress() -> Option<(u32, u32)> {
    PROGRESS.iter().map(|p| p.load(std::sync::atomic::Ordering::Relaxed)).find(|p| *p != 0).map(|p| (p >> 16, p & 0xFFFF))
}

/// 使いたいエフェクトのファイル（空なら使わない）
pub fn set_wanted(slot: usize, path: &str) {
    if let Ok(mut g) = WANT.lock() {
        if g[slot] != path {
            g[slot] = path.to_string();
            if path.is_empty() {
                // 外した：動いているコンパイルの結果は捨てる
                GEN[slot].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                PROGRESS[slot].store(0, std::sync::atomic::Ordering::Relaxed);
                set_state(slot, String::new());
            }
        }
    }
}

pub fn wanted(slot: usize) -> String {
    WANT.lock().map(|g| g[slot].clone()).unwrap_or_default()
}

/// F9 に出す状態（コンパイル中・エラー・使用中。枠ごとに 1 行）
pub fn state_text() -> String {
    STATE.lock().map(|g| g.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("\n")).unwrap_or_default()
}

/// 使っている外部シェーダーの名前（つないでいれば「A → B」）。無ければ空
pub fn active_name() -> String {
    ACTIVE.lock().map(|g| g.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" → ")).unwrap_or_default()
}

/// 本体の枠が外部シェーダーか
pub fn main_active() -> bool {
    ACTIVE.lock().map(|g| !g[SLOT_MAIN].is_empty()).unwrap_or(false)
}

pub fn set_active(slot: usize, name: &str) {
    if let Ok(mut g) = ACTIVE.lock() {
        g[slot] = name.to_string();
    }
}

fn file_name(p: &str) -> String {
    Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 別スレッドで読み込み・コンパイルする（終わると take_ready で受け取れる）
pub fn start_compile(slot: usize, want: &str) {
    use std::sync::atomic::Ordering::Relaxed;
    let want_s = want.to_string();
    let (p0, fp16) = split_want(want);
    let path = p0.to_string();
    let my_gen = GEN[slot].fetch_add(1, Relaxed).wrapping_add(1);
    let lab = SLOT_LABEL[slot];
    set_state(slot, format!("外部シェーダー（{lab}）：{} をコンパイル中…（初回は数十秒かかることがあります）", file_name(&path)));
    std::thread::spawn(move || {
        let cur = || GEN[slot].load(Relaxed) == my_gen;
        let res = (|| -> Result<Arc<Compiled>, String> {
            let src = std::fs::read_to_string(&path).map_err(|e| format!("読めません：{e}"))?;
            let effect = parse(&src)?;
            let cache = Path::new(&path).parent().map(|d| d.join("cache")).unwrap_or_else(|| PathBuf::from("cache"));
            let n = effect.passes.len() as u32;
            let mut bytecode = Vec::new();
            for i in 0..effect.passes.len() {
                if !cur() {
                    return Err("選び直されたので中止しました".into());
                }
                PROGRESS[slot].store(((i as u32) << 16) | n.max(1), Relaxed);
                set_state(slot, format!("外部シェーダー（{lab}）：{} をコンパイル中… パス {}/{}（初回は数十秒かかることがあります）", file_name(&path), i + 1, n));
                let s = pass_source_ex(&effect, i, fp16);
                bytecode.push(compile_cs(&s, &cache).map_err(|e| format!("パス {}：{e}", effect.passes[i].index))?);
            }
            Ok(Arc::new(Compiled { effect, bytecode }))
        })();
        if !cur() {
            // 新しい選択のコンパイルが動いている：古い結果は渡さない
            return;
        }
        PROGRESS[slot].store(0, Relaxed);
        match &res {
            Ok(_) => set_state(slot, format!("外部シェーダー（{lab}）：{} を使っています", file_name(&path))),
            Err(e) => set_state(slot, format!("外部シェーダー（{lab}）：{} を使えません（{e}）。この枠は使わずに続けます", file_name(&path))),
        }
        if let Ok(mut g) = READY.lock() {
            g[slot] = Some((want_s, res));
        }
    });
}

pub fn take_ready(slot: usize) -> Option<(String, Result<Arc<Compiled>, String>)> {
    READY.lock().ok().and_then(|mut g| g[slot].take())
}

/// シェーダーフォルダの `.hlsl` 一覧（名前順）
pub fn list_files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().extension().map(|x| x.eq_ignore_ascii_case("hlsl")).unwrap_or(false))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.ssort();
    v
}

// ---- GPU で動かす ----

struct Tex {
    _tex: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    uav: ID3D11UnorderedAccessView,
    w: u32,
    h: u32,
}

pub struct Runtime {
    c: Arc<Compiled>,
    shaders: Vec<ID3D11ComputeShader>,
    samplers: Vec<Option<ID3D11SamplerState>>,
    cb0: ID3D11Buffer,
    cb1: ID3D11Buffer,
    texs: HashMap<String, Tex>,
    size: (u32, u32, u32, u32),
    frame: u32,
}

#[repr(C)]
struct Cb0 {
    in_size: [u32; 2],
    out_size: [u32; 2],
    in_pt: [f32; 2],
    out_pt: [f32; 2],
    scale: [f32; 2],
    frame: u32,
    pad: u32,
}

#[repr(C)]
struct Cb1 {
    size: [u32; 2],
    pt: [f32; 2],
}

unsafe fn make_cb(device: &ID3D11Device, bytes: u32) -> windows::core::Result<ID3D11Buffer> {
    let d = D3D11_BUFFER_DESC { ByteWidth: bytes.div_ceil(16) * 16, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
    let mut b = None;
    device.CreateBuffer(&d, None, Some(&mut b))?;
    b.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))
}

impl Runtime {
    pub fn new(device: &ID3D11Device, c: Arc<Compiled>) -> Result<Self, String> {
        unsafe {
            let mut shaders = Vec::new();
            for bc in &c.bytecode {
                let mut cs = None;
                device.CreateComputeShader(bc, None, Some(&mut cs)).map_err(|e| format!("CreateComputeShader: {e}"))?;
                shaders.push(cs.ok_or_else(|| "CreateComputeShader returned null".to_string())?);
            }
            let mut samplers = Vec::new();
            for s in &c.effect.samplers {
                let addr = if s.wrap { D3D11_TEXTURE_ADDRESS_WRAP } else { D3D11_TEXTURE_ADDRESS_CLAMP };
                let d = D3D11_SAMPLER_DESC {
                    Filter: if s.linear { D3D11_FILTER_MIN_MAG_MIP_LINEAR } else { D3D11_FILTER_MIN_MAG_MIP_POINT },
                    AddressU: addr,
                    AddressV: addr,
                    AddressW: addr,
                    ComparisonFunc: D3D11_COMPARISON_NEVER,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                };
                let mut sm = None;
                device.CreateSamplerState(&d, Some(&mut sm)).map_err(|e| format!("CreateSamplerState: {e}"))?;
                samplers.push(sm);
            }
            Ok(Runtime {
                c,
                shaders,
                samplers,
                cb0: make_cb(device, std::mem::size_of::<Cb0>() as u32).map_err(|e| e.to_string())?,
                cb1: make_cb(device, std::mem::size_of::<Cb1>() as u32).map_err(|e| e.to_string())?,
                texs: HashMap::new(),
                size: (0, 0, 0, 0),
                frame: 0,
            })
        }
    }

    /// OUTPUT の大きさ（式が無ければ def：前処理は入力と同じ・本体は 2 倍・縮小は画面の大きさ）
    fn output_size(&self, iw: u32, ih: u32, def: (u32, u32)) -> (u32, u32) {
        let o = self.c.effect.textures.iter().find(|t| t.name == "OUTPUT");
        let (dw, dh) = (def.0.max(1), def.1.max(1));
        let w = o.and_then(|t| t.w.as_ref()).and_then(|x| eval(x, iw, ih, dw, dh).ok()).unwrap_or(dw);
        let h = o.and_then(|t| t.h.as_ref()).and_then(|x| eval(x, iw, ih, dw, dh).ok()).unwrap_or(dh);
        (w.clamp(16, 8192), h.clamp(16, 8192))
    }

    unsafe fn ensure(&mut self, device: &ID3D11Device, iw: u32, ih: u32, def: (u32, u32)) -> Result<(), String> {
        let (ow, oh) = self.output_size(iw, ih, def);
        if self.size == (iw, ih, ow, oh) && !self.texs.is_empty() {
            return Ok(());
        }
        self.texs.clear();
        let mut decls: Vec<TexDecl> = self.c.effect.textures.iter().filter(|t| t.name != "INPUT").cloned().collect();
        if !decls.iter().any(|t| t.name == "OUTPUT") {
            decls.push(TexDecl { name: "OUTPUT".into(), w: None, h: None, format: String::new() });
        }
        for t in decls {
            let (w, h) = if t.name == "OUTPUT" {
                (ow, oh)
            } else {
                (
                    t.w.as_ref().map(|x| eval(x, iw, ih, ow, oh)).transpose()?.unwrap_or(iw),
                    t.h.as_ref().map(|x| eval(x, iw, ih, ow, oh)).transpose()?.unwrap_or(ih),
                )
            };
            let fmt = if t.name == "OUTPUT" { DXGI_FORMAT_R16G16B16A16_FLOAT } else { format_info(&t.format).0 };
            let d = D3D11_TEXTURE2D_DESC {
                Width: w.clamp(1, 8192),
                Height: h.clamp(1, 8192),
                MipLevels: 1,
                ArraySize: 1,
                Format: fmt,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_UNORDERED_ACCESS).0 as u32,
                ..Default::default()
            };
            let mut tex = None;
            device.CreateTexture2D(&d, None, Some(&mut tex)).map_err(|e| format!("テクスチャ {}：{e}", t.name))?;
            let tex = tex.ok_or_else(|| format!("テクスチャ {}：null", t.name))?;
            let (mut srv, mut uav) = (None, None);
            device.CreateShaderResourceView(&tex, None, Some(&mut srv)).map_err(|e| e.to_string())?;
            device.CreateUnorderedAccessView(&tex, None, Some(&mut uav)).map_err(|e| format!("書き込み先 {}：{e}", t.name))?;
            let srv = srv.ok_or_else(|| format!("SRV {}：null", t.name))?;
            let uav = uav.ok_or_else(|| format!("UAV {}：null", t.name))?;
            self.texs.insert(t.name.clone(), Tex { _tex: tex, srv, uav, w: d.Width, h: d.Height });
        }
        self.size = (iw, ih, ow, oh);
        Ok(())
    }

    /// 全パスを走らせ、OUTPUT の SRV を返す（中間のテクスチャは大きさが変わるまで使い回す）
    pub unsafe fn run(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        input: &ID3D11ShaderResourceView,
        iw: u32,
        ih: u32,
        def_out: (u32, u32),
    ) -> Result<ID3D11ShaderResourceView, String> {
        self.ensure(device, iw, ih, def_out)?;
        let (_, _, ow, oh) = self.size;
        self.frame = self.frame.wrapping_add(1);
        let cb0 = Cb0 {
            in_size: [iw, ih],
            out_size: [ow, oh],
            in_pt: [1.0 / iw as f32, 1.0 / ih as f32],
            out_pt: [1.0 / ow as f32, 1.0 / oh as f32],
            scale: [ow as f32 / iw as f32, oh as f32 / ih as f32],
            frame: self.frame,
            pad: 0,
        };
        ctx.UpdateSubresource(&self.cb0, 0, None, &cb0 as *const _ as *const c_void, 0, 0);
        ctx.CSSetSamplers(0, Some(&self.samplers));
        for (pi, p) in self.c.effect.passes.iter().enumerate() {
            let first = &p.outs[0];
            let (pw, ph) = self.texs.get(first).map(|t| (t.w, t.h)).unwrap_or((ow, oh));
            let cb1 = Cb1 { size: [pw, ph], pt: [1.0 / pw as f32, 1.0 / ph as f32] };
            ctx.UpdateSubresource(&self.cb1, 0, None, &cb1 as *const _ as *const c_void, 0, 0);
            ctx.CSSetConstantBuffers(0, Some(&[Some(self.cb0.clone()), Some(self.cb1.clone())]));
            let srvs: Vec<Option<ID3D11ShaderResourceView>> =
                p.ins.iter().map(|n| if n == "INPUT" { Some(input.clone()) } else { self.texs.get(n).map(|t| t.srv.clone()) }).collect();
            let uavs: Vec<Option<ID3D11UnorderedAccessView>> = p.outs.iter().map(|n| self.texs.get(n).map(|t| t.uav.clone())).collect();
            ctx.CSSetShaderResources(0, Some(&srvs));
            ctx.CSSetUnorderedAccessViews(0, uavs.len() as u32, Some(uavs.as_ptr()), None);
            ctx.CSSetShader(&self.shaders[pi], None);
            let (bw, bh) = if p.ps_style { (8, 8) } else { p.block };
            ctx.Dispatch(pw.div_ceil(bw), ph.div_ceil(bh), 1);
            // 次のパスの入力にするため外す
            let null_srv: Vec<Option<ID3D11ShaderResourceView>> = vec![None; srvs.len()];
            let null_uav: Vec<Option<ID3D11UnorderedAccessView>> = vec![None; uavs.len()];
            ctx.CSSetShaderResources(0, Some(&null_srv));
            ctx.CSSetUnorderedAccessViews(0, null_uav.len() as u32, Some(null_uav.as_ptr()), None);
        }
        ctx.CSSetShader(None::<&ID3D11ComputeShader>, None);
        self.texs.get("OUTPUT").map(|t| t.srv.clone()).ok_or_else(|| "OUTPUT がありません".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
//!MAGPIE EFFECT
//!VERSION 4
#include "StubDefs.hlsli"

//!PARAMETER
//!LABEL Strength
//!DEFAULT 0.5
//!MIN 0
//!MAX 1
//!STEP 0.01
float strength;

//!TEXTURE
Texture2D INPUT;

//!TEXTURE
//!WIDTH INPUT_WIDTH * 2
//!HEIGHT INPUT_HEIGHT * 2
Texture2D OUTPUT;

//!TEXTURE
//!WIDTH INPUT_WIDTH
//!HEIGHT INPUT_HEIGHT
//!FORMAT R16G16B16A16_FLOAT
Texture2D T0;

//!SAMPLER
//!FILTER POINT
SamplerState SP;

//!SAMPLER
//!FILTER LINEAR
SamplerState SL;

//!COMMON
float3 Tint(float3 c) { return c * strength * 2; }

//!PASS 1
//!STYLE PS
//!IN INPUT
//!OUT T0
float4 Pass1(float2 pos) { return float4(Tint(INPUT.SampleLevel(SP, pos, 0).rgb), 1); }

//!PASS 2
//!BLOCK_SIZE 16
//!NUM_THREADS 64
//!IN T0
//!OUT OUTPUT
void Pass2(uint2 blockStart, uint3 threadId) {
    uint2 gxy = blockStart + Rmp8x8(threadId.x) * 2;
    float2 pt = GetOutputPt();
    for (uint i = 0; i < 2; ++i) for (uint j = 0; j < 2; ++j) {
        uint2 p = gxy + uint2(i, j);
        OUTPUT[p] = float4(T0.SampleLevel(SL, (p + 0.5f) * pt, 0).rgb, 1);
    }
}
"#;

    #[test]
    fn cso_cache_rejects_broken() {
        let src = "float4 x;";
        let body = vec![1u8, 2, 3, 4, 5];
        let mut f = cso_head(src, body.len()).to_vec();
        f.extend_from_slice(&body);
        assert_eq!(cso_read(&f, src), Some(body.clone()));
        // 途中で切れた・別の文・古い形式（頭なし）は使わない
        assert_eq!(cso_read(&f[..f.len() - 1], src), None);
        assert_eq!(cso_read(&f, "float4 y;"), None);
        assert_eq!(cso_read(&body, src), None);
    }

    #[test]
    fn fp16_prelude_switches_types() {
        let p = prelude(true);
        assert!(p.contains("#define MP_FP16 1") && p.contains("#define MF4 min16float4") && p.contains("#define MF min16float"));
        assert!(!prelude(false).contains("min16float"));
        assert_eq!(split_want("a.hlsl|fp16"), ("a.hlsl", true));
        assert_eq!(split_want("a.hlsl"), ("a.hlsl", false));
    }

    #[test]
    fn parses_magpie_effect() {
        let e = parse(SAMPLE).unwrap();
        assert_eq!(e.textures.len(), 3);
        assert_eq!(e.samplers.len(), 2);
        assert!(!e.samplers[0].linear && e.samplers[1].linear);
        assert_eq!(e.passes.len(), 2);
        assert!(e.passes[0].ps_style);
        assert_eq!(e.passes[1].block, (16, 16));
        assert_eq!(e.passes[1].threads, (64, 1, 1));
        assert!(e.common.contains("static const float strength = 0.5;"));
        assert!(e.common.contains("float3 Tint"));
        assert!(!e.common.contains("StubDefs"));
        assert_eq!(eval("INPUT_WIDTH * 2", 640, 360, 0, 0).unwrap(), 1280);
        assert_eq!(eval("(OUTPUT_HEIGHT + 2) / 2", 0, 0, 0, 720).unwrap(), 361);
        assert!(parse("//!PASS 1\n").is_err());
        // //!PASS without number + //!COMMON directly inside a non-header pass body cleanly closes pass
        let p_edge = parse("//!MAGPIE EFFECT\n//!PASS\n//!STYLE PS\n//!OUT OUTPUT\nfloat4 x = 1;\n//!COMMON\nfloat4 y = 2;\n//!PASS 2\n//!STYLE PS\n//!OUT OUTPUT\nfloat4 z = 3;");
        assert!(p_edge.is_ok(), "{:?}", p_edge.err());
        assert!(Rmp_check());
    }

    // Rmp8x8 が 0..63 で 8x8 の全マスを 1 回ずつ通ること（HLSL と同じ式）
    #[allow(non_snake_case)]
    fn Rmp_check() -> bool {
        let mut seen = std::collections::HashSet::new();
        for a in 0u32..64 {
            seen.insert(((a >> 1) & 7, ((a >> 3) & 6) | (a & 1)));
        }
        seen.len() == 64
    }

    /// DFP_MAGPIE_DIR に Magpie の .hlsl を置いたフォルダを渡すと、全部を解析・コンパイルして確かめる
    #[test]
    fn compiles_magpie_files_from_env() {
        let Ok(dir) = std::env::var("DFP_MAGPIE_DIR") else { return };
        let cache = crate::test_util::TestTempDir::new("dfp_shader_test_cache_env");
        let mut fails = Vec::new();
        for f in list_files(Path::new(&dir)) {
            let src = std::fs::read_to_string(Path::new(&dir).join(&f)).unwrap();
            match parse(&src) {
                Err(e) => fails.push(format!("{f}: parse: {e}")),
                Ok(e) => {
                    for i in 0..e.passes.len() {
                        if let Err(err) = compile_cs(&pass_source(&e, i), &cache) {
                            fails.push(format!("{f}: pass {}: {err}", e.passes[i].index));
                            break;
                        }
                        // v1.4.0：半精度（FP16）でもコンパイルできること
                        if let Err(err) = compile_cs(&pass_source_ex(&e, i, true), &cache) {
                            fails.push(format!("{f}: pass {} (FP16): {err}", e.passes[i].index));
                            break;
                        }
                    }
                    eprintln!("OK {f}: {} passes", e.passes.len());
                }
            }
        }
        assert!(fails.is_empty(), "{fails:#?}");
    }

    #[test]
    fn generated_passes_compile() {
        let e = parse(SAMPLE).unwrap();
        let dir = crate::test_util::TestTempDir::new("dfp_shader_test_cache_gen");
        for i in 0..e.passes.len() {
            let src = pass_source(&e, i);
            compile_cs(&src, &dir).unwrap_or_else(|err| panic!("pass {i}: {err}\n{src}"));
            let src16 = pass_source_ex(&e, i, true);
            compile_cs(&src16, &dir).unwrap_or_else(|err| panic!("pass {i} fp16: {err}\n{src16}"));
        }
    }

    #[test]
    fn float_eval_zero_block_height_and_param_comments() {
        assert_eq!(eval("INPUT_WIDTH * 0.5", 1280, 720, 1920, 1080).unwrap(), 640);
        let bad_block = "//!MAGPIE EFFECT\n//!VERSION 4\n//!PASS 1\n//!IN INPUT\n//!OUT OUTPUT\n//!BLOCK_SIZE 16, 0\n//!NUM_THREADS 64, 1, 1\nvoid Pass1(uint2 pos) {}\n";
        assert!(parse(bad_block).is_err());
        let param_comment = "//!MAGPIE EFFECT\n//!VERSION 4\n//!PARAMETER\n// 強さ\n//!DEFAULT 0.5\nfloat strength;\n//!PASS 1\n//!IN INPUT\n//!OUT OUTPUT\n//!BLOCK_SIZE 16\n//!NUM_THREADS 64, 1, 1\nvoid Pass1(uint2 pos) {}\n";
        let fx = parse(param_comment).unwrap();
        assert!(fx.common.contains("static const float strength = 0.5;"));
    }
}
