//! #28 設定ファイルの安全な保存と読み込み（3 つのリポジトリで同じファイル）。
//!
//! 保存：`<名前>.tmp.<pid>.<連番>` に書いて中身をディスクまで書き出し（sync_all）、
//! Windows では ReplaceFileW で本体と入れ替える（本体が無いときは MoveFileExW）。
//! `.json` は入れ替えのときに 1 つ前を `.bak.1` に残し、`.bak.2`・`.bak.3` へ順に送る（3 世代）。
//! ウイルス対策ソフトやクラウド同期が一瞬ファイルを開いているときの失敗（共有違反など）は、
//! 15ms から倍々で最大 6 回まで待ってやり直す。
//!
//! 読み込み：本体が壊れている・空のときは `.bak.1` → `.bak.2` → `.bak.3` の順に読めるものを使い、
//! それを本体へ書き戻す。壊れた本体は前と同じく `<名前>.broken-<時刻>` に写して残す。
//! 本体が無いとき（初回・利用者が消したとき）は控えから戻さない。

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// 残す世代の数
pub const BACKUP_GENERATIONS: usize = 3;

static SEQ: AtomicU64 = AtomicU64::new(0);
/// 同じプロセスの中の保存を 1 つずつにする（控えを送る途中で別の保存が割り込まないように）
static WRITE_LOCK: Mutex<()> = Mutex::new(());

/// やり直す Win32 エラー：5 拒否・32 共有違反・33 ロック違反・1175〜1177 ReplaceFileW の入れ替え失敗
const RETRY_CODES: [i32; 6] = [5, 32, 33, 1175, 1176, 1177];
const RETRY_WAIT_MS: [u64; 6] = [15, 30, 60, 120, 240, 480];

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

/// `settings.json` → `settings.json.bak.1`
pub fn backup_path(path: &Path, generation: usize) -> PathBuf {
    path.with_file_name(format!("{}.bak.{generation}", file_name(path)))
}

/// 世代の控えを残す対象か（設定・一覧などの JSON だけ。窓ハンドルのメモなどは残さない）
fn keeps_backups(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"))
}

fn retryable(e: &io::Error) -> bool {
    e.raw_os_error().is_some_and(|c| RETRY_CODES.contains(&c))
}

fn with_retry<T>(mut f: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut last = None;
    for wait in RETRY_WAIT_MS.iter().copied().chain(std::iter::once(0)) {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) if retryable(&e) && wait > 0 => {
                last = Some(e);
                std::thread::sleep(Duration::from_millis(wait));
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("retry")))
}

/// `.bak.2` → `.bak.3`、`.bak.1` → `.bak.2` と 1 つずつ送る（`.bak.1` は入れ替えのときに作る）
fn rotate_backups(path: &Path) {
    for g in (1..BACKUP_GENERATIONS).rev() {
        let from = backup_path(path, g);
        if from.exists() {
            let _ = with_retry(|| fs::rename(&from, backup_path(path, g + 1)));
        }
    }
}

#[cfg(windows)]
fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// tmp を本体へ移す。`backup` があれば、移す前の本体をその名前で残す
#[cfg(windows)]
fn swap_in(tmp: &Path, path: &Path, backup: Option<&Path>) -> io::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, ReplaceFileW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, REPLACEFILE_IGNORE_MERGE_ERRORS,
    };
    let (w_tmp, w_path) = (wide(tmp), wide(path));
    let w_bak = backup.map(wide);
    with_retry(|| {
        // 1177 のあとは本体の名前が空いているので、毎回あるかどうかを見てから選ぶ
        let r = if path.exists() {
            unsafe {
                ReplaceFileW(
                    PCWSTR(w_path.as_ptr()),
                    PCWSTR(w_tmp.as_ptr()),
                    w_bak.as_ref().map(|b| PCWSTR(b.as_ptr())).unwrap_or(PCWSTR::null()),
                    REPLACEFILE_IGNORE_MERGE_ERRORS,
                    None,
                    None,
                )
            }
        } else {
            unsafe { MoveFileExW(PCWSTR(w_tmp.as_ptr()), PCWSTR(w_path.as_ptr()), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) }
        };
        r.map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xFFFF))
    })
}

#[cfg(not(windows))]
fn swap_in(tmp: &Path, path: &Path, backup: Option<&Path>) -> io::Result<()> {
    if let Some(b) = backup {
        if path.exists() {
            fs::rename(path, b)?;
        }
    }
    fs::rename(tmp, path)
}

fn write_inner(path: &Path, bytes: &[u8], keep_backup: bool, skip_if_unchanged: bool) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if skip_if_unchanged && unchanged(path, bytes) {
        return Ok(());
    }
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!("{}.tmp.{}.{seq}", file_name(path), std::process::id()));
    let res = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        let backup = (keep_backup && path.exists()).then(|| {
            rotate_backups(path);
            backup_path(path, 1)
        });
        swap_in(&tmp, path, backup.as_deref())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
        // 入れ替えが途中で失敗すると、本体が控えの名前へ移ったまま終わることがある。本体を戻しておく
        if keep_backup && !path.exists() {
            let _ = fs::copy(backup_path(path, 1), path);
        }
    }
    res
}

/// 書きかけで本体が壊れないように保存する（`.json` は 3 世代の控えも残す）
/// #09：中身が今のファイルと同じなら書かない（SSD への書き込みと、同じ控えで古い控えを押し出すのを避ける）
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_inner(path, bytes, keeps_backups(path), true)
}

fn unchanged(path: &Path, bytes: &[u8]) -> bool {
    // 大きさが違えば読まない
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64) && fs::read(path).is_ok_and(|cur| cur == bytes)
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// 壊れた本体を `<名前>.broken-<時刻>` に写す。同じ中身の写しがもうあれば増やさない
/// （控えが無いファイルは直らないので、読むたびに写すと同じものが際限なく溜まる）
fn keep_broken_copy(path: &Path, bytes: &[u8]) {
    let prefix = format!("{}.broken-", file_name(path));
    let already = path.parent().and_then(|d| fs::read_dir(d).ok()).is_some_and(|rd| {
        rd.flatten().any(|e| e.file_name().to_string_lossy().starts_with(&prefix) && unchanged(&e.path(), bytes))
    });
    if !already {
        let _ = fs::copy(path, path.with_file_name(format!("{prefix}{}", unix_now())));
    }
}

/// 本体を読む。ウイルス対策ソフトやクラウド同期が一瞬開いているときは待ってやり直す。
/// 控えがあるのに本体が無いのは、別の窓が入れ替えている途中のことがあるので、少しだけ待って見直す
fn read_main(path: &Path) -> io::Result<Vec<u8>> {
    let mut r = with_retry(|| fs::read(path));
    // 混んでいる PC では入れ替えに 0.2 秒以上かかることがある。早く諦めると既定値で始まり、設定が消えたように見える
    for wait in [20u64, 60, 120, 250, 500] {
        match &r {
            Err(e) if e.kind() == io::ErrorKind::NotFound && backup_path(path, 1).exists() => {
                std::thread::sleep(Duration::from_millis(wait));
                r = with_retry(|| fs::read(path));
            }
            _ => break,
        }
    }
    r
}

/// 入れ替えの途中でアプリが止められたか（本体は無く、控えと書きかけのファイルが残っている）。
/// 書きかけが無ければ、使う人が自分で消したとみなす
fn swap_was_cut(path: &Path) -> bool {
    let prefix = format!("{}.tmp.", file_name(path));
    backup_path(path, 1).exists()
        && path.parent().and_then(|d| fs::read_dir(d).ok()).is_some_and(|rd| rd.flatten().any(|e| e.file_name().to_string_lossy().starts_with(&prefix)))
}

/// 読んで `parse` に渡す。本体が壊れている・空のときは控えを新しい順に試し、読めた控えを本体へ書き戻す。
/// 本体が無い・どれも読めないときは None（呼び出し側が既定値で始める）
pub fn read_with_rollback<T>(path: &Path, parse: impl Fn(&[u8]) -> Option<T>) -> Option<T> {
    let bytes = match read_main(path) {
        Ok(b) => b,
        // 本体はあるのに開けないまま：既定値で始めると次の保存で設定やマイゲームが消えるので、控えを読む（本体には触らない）
        Err(e) if retryable(&e) => {
            return (1..=BACKUP_GENERATIONS).find_map(|g| parse(&fs::read(backup_path(path, g)).ok()?));
        }
        // 空のファイルと同じ扱いにして、下で控えから戻す
        Err(e) if e.kind() == io::ErrorKind::NotFound && swap_was_cut(path) => Vec::new(),
        Err(_) => return None,
    };
    if let Some(v) = parse(&bytes) {
        return Some(v);
    }
    // 空白だけ（電源断のあとに 0 バイトで残ったときなど）は写さない。中身があって読めないものは残す
    if !bytes.iter().all(|b| b.is_ascii_whitespace()) {
        keep_broken_copy(path, &bytes);
    }
    for g in 1..=BACKUP_GENERATIONS {
        let Ok(b) = fs::read(backup_path(path, g)) else { continue };
        if let Some(v) = parse(&b) {
            // 戻すときは控えを送らない（壊れた本体で良い控えを押し出さないため）
            let _ = write_inner(path, &b, false, false);
            return Some(v);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cfgstore-{tag}-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn parse_num(b: &[u8]) -> Option<u32> {
        std::str::from_utf8(b).ok()?.trim().parse().ok()
    }

    /// 別の窓が入れ替えている途中（本体の名前が一瞬だけ無い）に読んでも、無いことにしない
    #[test]
    fn waits_while_another_window_is_swapping() {
        let d = tmpdir("swap");
        let p = d.join("settings.json");
        write_atomic(&p, b"1").unwrap();
        write_atomic(&p, b"2").unwrap();
        let away = d.join("away");
        fs::rename(&p, &away).unwrap();
        let (a, b) = (away.clone(), p.clone());
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            fs::rename(a, b).unwrap();
        });
        assert_eq!(read_with_rollback(&p, parse_num), Some(2));
        t.join().unwrap();
        let _ = fs::remove_dir_all(&d);
    }

    /// 入れ替えの途中でアプリが止められたら控えから戻す。使う人が消しただけなら戻さない
    #[test]
    fn a_cut_swap_comes_back_from_the_backup() {
        let d = tmpdir("cut");
        let p = d.join("settings.json");
        write_atomic(&p, b"1").unwrap();
        write_atomic(&p, b"2").unwrap();
        fs::remove_file(&p).unwrap();
        assert_eq!(read_with_rollback(&p, parse_num), None);
        fs::write(d.join("settings.json.tmp.123.4"), b"3").unwrap();
        assert_eq!(read_with_rollback(&p, parse_num), Some(1));
        assert_eq!(fs::read(&p).unwrap(), b"1");
        let _ = fs::remove_dir_all(&d);
    }

    /// ほかのソフトが開いている間は待ち、開けるようになったら読む
    #[cfg(windows)]
    #[test]
    fn waits_for_a_locked_file() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = tmpdir("locked");
        let p = d.join("games.json");
        write_atomic(&p, b"7").unwrap();
        let hold = fs::OpenOptions::new().read(true).share_mode(0).open(&p).unwrap();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            drop(hold);
        });
        assert_eq!(read_with_rollback(&p, parse_num), Some(7));
        t.join().unwrap();
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn same_contents_are_not_written_again() {
        let d = tmpdir("same");
        let p = d.join("settings.json");
        write_atomic(&p, b"1").unwrap();
        write_atomic(&p, b"2").unwrap();
        // 同じ中身をもう一度：控えは送られず、.bak.1 は 1 のまま
        write_atomic(&p, b"2").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"2");
        assert_eq!(fs::read(backup_path(&p, 1)).unwrap(), b"1");
        assert!(!backup_path(&p, 2).exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn keeps_three_generations_and_no_tmp_left() {
        let d = tmpdir("gen");
        let p = d.join("settings.json");
        for i in 1..=5u32 {
            write_atomic(&p, i.to_string().as_bytes()).unwrap();
        }
        assert_eq!(fs::read_to_string(&p).unwrap(), "5");
        assert_eq!(fs::read_to_string(backup_path(&p, 1)).unwrap(), "4");
        assert_eq!(fs::read_to_string(backup_path(&p, 2)).unwrap(), "3");
        assert_eq!(fs::read_to_string(backup_path(&p, 3)).unwrap(), "2");
        assert!(!backup_path(&p, 4).exists());
        let names: Vec<String> = fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        assert!(!names.iter().any(|n| n.contains(".tmp.")), "{names:?}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn non_json_has_no_backups() {
        let d = tmpdir("nojson");
        let p = d.join("main.hwnd");
        write_atomic(&p, b"1").unwrap();
        write_atomic(&p, b"2").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "2");
        assert!(!backup_path(&p, 1).exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn corrupt_main_rolls_back_and_is_kept() {
        let d = tmpdir("roll");
        let p = d.join("games.json");
        write_atomic(&p, b"1").unwrap();
        write_atomic(&p, b"2").unwrap();
        fs::write(&p, b"{oops").unwrap();
        assert_eq!(read_with_rollback(&p, parse_num), Some(1));
        // 本体は控えの中身に戻り、壊れた中身は .broken- で残る
        assert_eq!(fs::read_to_string(&p).unwrap(), "1");
        let broken = fs::read_dir(&d).unwrap().filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().starts_with("games.json.broken-"));
        assert!(broken);
        // 戻したときに控えは送られていない
        assert!(!backup_path(&p, 2).exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn same_broken_contents_are_kept_once() {
        let d = tmpdir("brk");
        let p = d.join("catalog.json");
        let count = || fs::read_dir(&d).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains(".broken-")).count();
        fs::write(&p, b"{oops").unwrap();
        fs::write(d.join("catalog.json.broken-1"), b"{oops").unwrap();
        assert_eq!(read_with_rollback(&p, parse_num), None);
        assert_eq!(read_with_rollback(&p, parse_num), None);
        assert_eq!(count(), 1, "同じ中身は増やさない");
        fs::write(&p, b"{other").unwrap();
        assert_eq!(read_with_rollback(&p, parse_num), None);
        assert_eq!(count(), 2, "違う中身は残す");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn empty_main_skips_bad_backups() {
        let d = tmpdir("empty");
        let p = d.join("timers.json");
        fs::write(&p, b"  \r\n").unwrap();
        fs::write(backup_path(&p, 1), b"bad").unwrap();
        fs::write(backup_path(&p, 2), b"").unwrap();
        fs::write(backup_path(&p, 3), b"7").unwrap();
        assert_eq!(read_with_rollback(&p, parse_num), Some(7));
        let broken = fs::read_dir(&d).unwrap().filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().contains(".broken-"));
        assert!(!broken, "空白だけの本体は写さない");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_or_all_bad_gives_none() {
        let d = tmpdir("none");
        let p = d.join("x.json");
        fs::write(backup_path(&p, 1), b"5").unwrap();
        assert_eq!(read_with_rollback(&p, parse_num), None, "本体が無いときは控えから戻さない");
        fs::write(&p, b"bad").unwrap();
        fs::write(backup_path(&p, 1), b"bad").unwrap();
        assert_eq!(read_with_rollback(&p, parse_num), None);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn concurrent_writers_do_not_collide() {
        let d = tmpdir("conc");
        let p = d.join("playstats.json");
        let hs: Vec<_> = (0..8u32)
            .map(|i| {
                let p = p.clone();
                std::thread::spawn(move || {
                    for j in 0..20u32 {
                        write_atomic(&p, (i * 100 + j).to_string().as_bytes()).unwrap();
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert!(parse_num(&fs::read(&p).unwrap()).is_some());
        let left = fs::read_dir(&d).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().contains(".tmp.")).count();
        assert_eq!(left, 0);
        let _ = fs::remove_dir_all(&d);
    }
}
