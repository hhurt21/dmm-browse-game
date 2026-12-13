// 英語の画面（2026-12-13）。ソースの日本語はそのまま、描く直前に src/i18n_en.txt の表で英語に置き換える。
// 表は「日本語\t英語」の行。{} は数字・名前などの差し込み口で、format! の結果も型で照合する。
// 表に無い文字（ゲームの名前など）はそのまま出す。表は tools/i18n_extract.py で足す。
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::ssort::SSort;

static EN: AtomicBool = AtomicBool::new(false);

/// 設定の値（"auto" / "ja" / "en"）から決める。auto は Windows の表示言語が日本語なら日本語
pub fn apply_setting(v: &str) {
    let en = match v {
        "en" => true,
        "ja" => false,
        _ => !system_is_japanese(),
    };
    if EN.swap(en, Ordering::Relaxed) != en {
        if let Ok(mut c) = cache().lock() {
            c.clear();
        }
    }
}

pub fn is_en() -> bool {
    EN.load(Ordering::Relaxed)
}

fn system_is_japanese() -> bool {
    // 主言語 0x11 = 日本語
    (unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() } & 0x3ff) == 0x11
}

struct Tmpl {
    ja: Vec<String>,
    en: Vec<String>,
    /// 英語の {} の i 番目が、日本語の何番目の差し込みか（{0} {1} で入れ替えられる）
    order: Vec<usize>,
    lit: usize,
    /// 決まった文字が短い型（「{}分」など）。差し込みに日本語があるときは使わない（ほかの文に当たらないように）
    short: bool,
}

struct Table {
    exact: HashMap<String, String>,
    tmpl: Vec<Tmpl>,
}

fn unesc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') => o.push('\n'),
                Some('t') => o.push('\t'),
                Some(x) => o.push(x),
                None => {}
            }
        } else {
            o.push(c);
        }
    }
    o
}

/// 英語側の {} / {0} {1} を分ける。返り値は（文字の切れ目, 差し込みの番号）
fn split_en(en: &str, n: usize) -> Option<(Vec<String>, Vec<usize>)> {
    let mut parts = vec![String::new()];
    let mut order = Vec::new();
    let mut rest = en;
    let mut auto = 0;
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        let j = after.find('}')?;
        let inner = &after[..j];
        let idx = if inner.is_empty() {
            auto += 1;
            auto - 1
        } else {
            inner.parse::<usize>().ok()?
        };
        if idx >= n {
            return None;
        }
        parts.last_mut()?.push_str(&rest[..i]);
        parts.push(String::new());
        order.push(idx);
        rest = &after[j + 1..];
    }
    parts.last_mut()?.push_str(rest);
    Some((parts, order))
}

fn parse(text: &str) -> Table {
    let mut exact = HashMap::new();
    let mut tmpl = Vec::new();
    for line in text.lines() {
        if line.starts_with('#') {
            continue;
        }
        let Some((ja, en)) = line.split_once('\t') else { continue };
        if en.is_empty() {
            continue;
        }
        let (ja, en) = (unesc(ja), unesc(en));
        if ja.contains("{}") {
            let pieces: Vec<String> = ja.split("{}").map(str::to_string).collect();
            let n = pieces.len() - 1;
            let lit: usize = pieces.iter().map(|p| p.len()).sum();
            if lit == 0 {
                continue;
            }
            if let Some((en_parts, order)) = split_en(&en, n) {
                let short = pieces.iter().map(|p| p.trim().chars().count()).sum::<usize>() <= 2;
                tmpl.push(Tmpl { ja: pieces, en: en_parts, order, lit, short });
            }
        } else {
            exact.insert(ja, en);
        }
    }
    // 文字の多い型から試す（短い型が先に当たって崩れないように）
    tmpl.ssort_by_key(|a| std::cmp::Reverse(a.lit));
    Table { exact, tmpl }
}

fn table() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| parse(&crate::codec::asset_str(crate::codec::ASSET_I18N_EN)))
}

fn cache() -> &'static Mutex<HashMap<String, Option<String>>> {
    static C: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 型で照合して、差し込みの中身を返す
fn capture<'a>(s: &'a str, pieces: &[String]) -> Option<Vec<&'a str>> {
    let first = &pieces[0];
    let last = &pieces[pieces.len() - 1];
    if !s.starts_with(first.as_str()) || s.len() < first.len() + last.len() || !s.ends_with(last.as_str()) {
        return None;
    }
    let end = s.len() - last.len();
    let mut pos = first.len();
    let mut caps = Vec::with_capacity(pieces.len() - 1);
    for mid in &pieces[1..pieces.len() - 1] {
        // 差し込みは空でない最短のところで切る（空の差し込みも許す）
        let hay = s.get(pos..end)?;
        let off = if mid.is_empty() { 0 } else { hay.find(mid.as_str())? };
        caps.push(&s[pos..pos + off]);
        pos += off + mid.len();
    }
    caps.push(s.get(pos..end)?);
    Some(caps)
}

fn lookup(t: &Table, s: &str) -> Option<String> {
    if let Some(e) = t.exact.get(s) {
        return Some(e.clone());
    }
    for tm in &t.tmpl {
        if tm.lit > s.len() {
            continue;
        }
        if let Some(caps) = capture(s, &tm.ja) {
            // 短い型は、差し込みの日本語が全部表にある言葉のときだけ使う
            if tm.short && caps.iter().any(|c| has_japanese(c) && !t.exact.contains_key(*c)) {
                continue;
            }
            let mut o = String::with_capacity(s.len() + 16);
            for (i, part) in tm.en.iter().enumerate() {
                o.push_str(part);
                if let Some(&k) = tm.order.get(i) {
                    let c = caps[k];
                    // 差し込みが表にある言葉なら、それも英語に（ゲームの名前などはそのまま）
                    match t.exact.get(c) {
                        Some(e) => o.push_str(e),
                        None => o.push_str(c),
                    }
                }
            }
            return Some(o);
        }
    }
    None
}

/// 1 つの部品：そのまま、または前に日本語の無い札（「F2 」「🎮 」など）が付いた形
fn piece(t: &Table, s: &str) -> Option<String> {
    if let Some(o) = lookup(t, s) {
        return Some(o);
    }
    // 箇条書きの「・」
    if let Some(rest) = s.strip_prefix('・') {
        return piece(t, rest).map(|o| format!("・{o}"));
    }
    let (head, rest) = s.split_once(' ')?;
    if head.is_empty() || has_japanese(head) || rest.is_empty() {
        return None;
    }
    if let Some(o) = lookup(t, rest) {
        return Some(format!("{head} {o}"));
    }
    bracketed(t, s)
}

/// [ ] の中だけが表の言葉のとき（「PlayCockpit [おすすめ]」など）
fn bracketed(t: &Table, s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    let mut changed = false;
    while let Some(i) = rest.find('[') {
        let Some(j) = rest[i..].find(']').map(|j| j + i) else { break };
        let inner = &rest[i + 1..j];
        out.push_str(&rest[..=i]);
        match t.exact.get(inner) {
            Some(e) => {
                out.push_str(e);
                changed = true;
            }
            None => out.push_str(inner),
        }
        out.push(']');
        rest = &rest[j + 1..];
    }
    out.push_str(rest);
    changed.then_some(out)
}

/// 「 | 」でつないだ文（窓の題名など）は部品ごと
fn joined(t: &Table, s: &str) -> Option<String> {
    if !s.contains(" | ") {
        return piece(t, s);
    }
    let mut changed = false;
    let parts: Vec<String> = s
        .split(" | ")
        .map(|p| match piece(t, p) {
            Some(o) => {
                changed = true;
                o
            }
            None => p.to_string(),
        })
        .collect();
    changed.then(|| parts.join(" | "))
}

fn translate(t: &Table, s: &str) -> Option<String> {
    if let Some(o) = joined(t, s) {
        return Some(o);
    }
    // 何行かをつないだ文は 1 行ずつ
    if s.contains('\n') {
        let mut changed = false;
        let lines: Vec<String> = s
            .split('\n')
            .map(|l| match joined(t, l) {
                Some(o) => {
                    changed = true;
                    o
                }
                None => l.to_string(),
            })
            .collect();
        if changed {
            return Some(lines.join("\n"));
        }
    }
    None
}

fn has_japanese(s: &str) -> bool {
    s.chars().any(|c| matches!(c as u32, 0x3040..=0x30ff | 0x4e00..=0x9fff | 0xff01..=0xff5e | 0x3000..=0x303f))
}

/// 画面に出す文字。英語のときだけ表で置き換える
pub fn tr(s: &str) -> Cow<'_, str> {
    if !is_en() || !has_japanese(s) {
        return Cow::Borrowed(s);
    }
    if let Ok(c) = cache().lock() {
        if let Some(hit) = c.get(s) {
            return match hit {
                Some(e) => Cow::Owned(e.clone()),
                None => Cow::Borrowed(s),
            };
        }
    }
    let out = translate(table(), s);
    if let Ok(mut c) = cache().lock() {
        if c.len() > 8192 {
            c.clear();
        }
        c.insert(s.to_string(), out.clone());
    }
    match out {
        Some(e) => Cow::Owned(e),
        None => Cow::Borrowed(s),
    }
}

/// ゲームの中に入れる JS の文字列も英語に（英語のときだけ・1 回作って使い回す）
pub fn tr_js(src: &str) -> String {
    if !is_en() {
        return src.to_string();
    }
    let t = table();
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    let mut last = 0;
    while i < b.len() {
        let q = b[i];
        if q == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if q == b'\'' || q == b'"' || q == b'`' {
            let start = i + 1;
            let mut j = start;
            while j < b.len() && b[j] != q {
                if b[j] == b'\\' {
                    j += 1;
                } else if q != b'`' && b[j] == b'\n' {
                    break;
                }
                j += 1;
            }
            if j >= b.len() || b[j] != q {
                i = start;
                continue;
            }
            let body = &src[start..j];
            if has_japanese(body) {
                if let Some(rep) = js_literal(t, body, q) {
                    out.push_str(&src[last..start]);
                    out.push_str(&rep);
                    last = j;
                }
            }
            i = j + 1;
            continue;
        }
        i += 1;
    }
    out.push_str(&src[last..]);
    out
}

fn js_literal(t: &Table, body: &str, q: u8) -> Option<String> {
    // ${...} を {} にした形で表を引き、英語の {} に元の ${...} を戻す
    let mut key = String::new();
    let mut exprs = Vec::new();
    let mut rest = body;
    while let (b'`', Some(i)) = (q, rest.find("${")) {
        let j = rest[i..].find('}')? + i;
        key.push_str(&rest[..i]);
        key.push_str("{}");
        exprs.push(&rest[i..=j]);
        rest = &rest[j + 1..];
    }
    key.push_str(rest);
    let key = key.replace("\\n", "\n").replace("\\'", "'").replace("\\\"", "\"");
    let en = if exprs.is_empty() {
        t.exact.get(&key)?.clone()
    } else {
        let pieces: Vec<String> = key.split("{}").map(str::to_string).collect();
        let tm = t.tmpl.iter().find(|tm| tm.ja == pieces)?;
        let mut o = String::new();
        for (i, part) in tm.en.iter().enumerate() {
            o.push_str(part);
            if let Some(&k) = tm.order.get(i) {
                o.push_str(exprs.get(k)?);
            }
        }
        return Some(js_escape(&o, q, true));
    };
    Some(js_escape(&en, q, false))
}

fn js_escape(s: &str, q: u8, keep_expr: bool) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\n' if q != b'`' => o.push_str("\\n"),
            '\\' if !keep_expr => o.push_str("\\\\"),
            c if c as u32 == q as u32 => {
                o.push('\\');
                o.push(c);
            }
            c => o.push(c),
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t() -> Table {
        parse("# c\nマイゲーム\tMy games\n残り {} 分\t{} min left\n{} を {} に入れる\tput {0} into {1}\n遊ぶ\tPlay\n未訳\t\n{}分\t{} min\n")
    }

    #[test]
    fn exact_template_and_lines() {
        let t = t();
        assert_eq!(translate(&t, "マイゲーム").as_deref(), Some("My games"));
        assert_eq!(translate(&t, "残り 12 分").as_deref(), Some("12 min left"));
        assert_eq!(translate(&t, "A を B に入れる").as_deref(), Some("put A into B"));
        assert_eq!(translate(&t, "遊ぶ を マイゲーム に入れる").as_deref(), Some("put Play into My games"));
        assert_eq!(translate(&t, "マイゲーム\n知らない行").as_deref(), Some("My games\n知らない行"));
        assert_eq!(translate(&t, "未訳"), None);
        assert_eq!(translate(&t, "艦隊"), None);
        assert_eq!(translate(&t, "5分").as_deref(), Some("5 min"));
        assert_eq!(translate(&t, "合計 1時間10分"), None);
        assert_eq!(translate(&t, "F7 遊ぶ").as_deref(), Some("F7 Play"));
        assert_eq!(translate(&t, "App [遊ぶ]").as_deref(), Some("App [Play]"));
        assert_eq!(translate(&t, "遊ぶ分").as_deref(), Some("Play min"));
        assert_eq!(translate(&t, "App [x] | マイゲーム | 残り 3 分").as_deref(), Some("App [x] | My games | 3 min left"));
    }

    /// 実際のゲーム用 JS を英語にして書き出す（node --check で確かめる用。I18N_JS_OUT にパス）
    #[test]
    #[ignore]
    fn dump_english_game_js() {
        let out = std::env::var("I18N_JS_OUT").expect("I18N_JS_OUT");
        EN.store(true, Ordering::Relaxed);
        let ja = crate::codec::asset_str(crate::codec::ASSET_GAME_ONLY_JS);
        let en = tr_js(&ja);
        EN.store(false, Ordering::Relaxed);
        assert_ne!(ja, en);
        std::fs::write(out, en).unwrap();
    }

    #[test]
    fn js_strings_keep_expressions() {
        let t = t();
        assert_eq!(js_literal(&t, "マイゲーム", b'\'').as_deref(), Some("My games"));
        assert_eq!(js_literal(&t, "残り ${n} 分", b'`').as_deref(), Some("${n} min left"));
        assert_eq!(js_literal(&t, "知らない", b'"'), None);
    }
}
