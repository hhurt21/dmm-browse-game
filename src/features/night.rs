//! v1.6.0（⑥）時間帯で自動に切り替える「夜のプロファイル」
//! 決めた時間帯に入ったら：ナイトモード（暖色 50% 以上）・全体音量 30%・裏のタイルの FPS 15 以下。
//! 入る前の値を設定に残し（アプリを閉じても消えない）、時間帯を出たら元に戻す

/// 今の時（0〜23）が時間帯に入っているか。start > end なら日をまたぐ（23→6 など）。start == end は「なし」
pub fn in_window(hour: u8, start: u8, end: u8) -> bool {
    if start == end {
        return false;
    }
    if start < end {
        hour >= start && hour < end
    } else {
        hour >= start || hour < end
    }
}

/// 夜の値（暖色・音量・裏の FPS）を今の値から作る
pub fn night_values(warmth: u8, volume: u8, inactive_fps: u32) -> (u8, u8, u32) {
    (warmth.max(50), ((volume as u32 * 30 / 100) as u8).max(1).min(volume), inactive_fps.min(15))
}

/// 見回り 1 回で何をするか
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    None,
    /// 夜に入る（今の値を残して夜の値へ）
    Enter,
    /// 夜を出る（残した値へ戻す）
    Leave,
}

/// enabled：機能が ON か、inside：今が時間帯の中か、saved：残した値があるか（＝夜の最中）
pub fn step(enabled: bool, inside: bool, saved: bool) -> Step {
    match (enabled && inside, saved) {
        (true, false) => Step::Enter,
        (false, true) => Step::Leave,
        _ => Step::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_across_midnight() {
        assert!(in_window(23, 23, 6));
        assert!(in_window(2, 23, 6));
        assert!(!in_window(6, 23, 6));
        assert!(!in_window(12, 23, 6));
        assert!(in_window(13, 12, 14));
        assert!(!in_window(14, 12, 14));
        assert!(!in_window(5, 5, 5));
    }

    #[test]
    fn values_only_get_quieter() {
        assert_eq!(night_values(0, 100, 30), (50, 30, 15));
        assert_eq!(night_values(80, 10, 5), (80, 3, 5));
        assert_eq!(night_values(0, 0, 30).1, 0);
    }

    #[test]
    fn steps() {
        assert_eq!(step(true, true, false), Step::Enter);
        assert_eq!(step(true, true, true), Step::None);
        assert_eq!(step(true, false, true), Step::Leave);
        assert_eq!(step(false, true, true), Step::Leave);
        assert_eq!(step(false, false, false), Step::None);
    }
}
