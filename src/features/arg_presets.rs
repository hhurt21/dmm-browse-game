//! PC 版ゲームの「起動引数」「外部連携引数」「外部コマンド連携設定の引数テンプレート」に
//! 選んで足せるプリセット（説明つき）と、足す・外すための文字列処理。

/// プリセット 1 件
pub struct Preset {
    /// 一覧に出す名前
    pub label: &'static str,
    /// 欄に入れる文字
    pub text: &'static str,
    /// 説明
    pub desc: &'static str,
    /// 同時に使えない仲間（同じ値のものは足すときに入れ替える）。空なら仲間なし
    pub group: &'static str,
    /// 外部コマンド連携設定で、ランチャー（.exe）も一緒に入れる場合の場所。空なら変えない
    pub exe: &'static str,
}

/// プリセットのまとまり（画面ではタブになる）
pub struct Category {
    pub name: &'static str,
    /// まとまり全体の注意書き
    pub note: &'static str,
    /// true＝欄をまるごと置き換える／false＝今の内容の後ろに足す
    pub replace: bool,
    pub items: &'static [Preset],
}

const fn p(label: &'static str, text: &'static str, desc: &'static str, group: &'static str) -> Preset {
    Preset { label, text, desc, group, exe: "" }
}

const fn px(label: &'static str, text: &'static str, desc: &'static str, exe: &'static str) -> Preset {
    Preset { label, text, desc, group: "", exe }
}

const NOTE_LAUNCH: &str = "起動方式が「直接 .exe 起動」のときにゲームへ渡します（公式スキームでは DMM GAME PLAYER が起動するので渡りません）。効くかどうかはゲーム次第で、対応していない引数はふつう無視されます。外部ランチャー連携では、引数テンプレートに {args} を入れるとここの内容が入ります。";

const UNITY: &[Preset] = &[
    p("ウィンドウで起動", "-screen-fullscreen 0", "全画面ではなく、ウィンドウで起動します。", "u_fs"),
    p("全画面で起動", "-screen-fullscreen 1", "全画面で起動します。", "u_fs"),
    p("全画面（排他モード）", "-window-mode exclusive", "画面を独り占めする全画面。遅延が減ることがある代わりに、Alt+Tab での切り替えが遅くなります。Unity 2019.3 以降。", "u_fs"),
    p("全画面（ボーダーレス）", "-window-mode borderless", "枠のないウィンドウを画面いっぱいに広げる全画面。ほかの窓へすぐ切り替えられます。Unity 2019.3 以降。", "u_fs"),
    p("枠なしウィンドウ", "-popupwindow", "タイトルバーと枠を消したウィンドウで起動します。", ""),
    p("解像度 1280×720", "-screen-width 1280 -screen-height 720", "起動時の画面の大きさを 1280×720 にします。軽くしたいときに。", "u_res"),
    p("解像度 1600×900", "-screen-width 1600 -screen-height 900", "起動時の画面の大きさを 1600×900 にします。", "u_res"),
    p("解像度 1920×1080", "-screen-width 1920 -screen-height 1080", "起動時の画面の大きさを 1920×1080（フル HD）にします。", "u_res"),
    p("解像度 2560×1440", "-screen-width 2560 -screen-height 1440", "起動時の画面の大きさを 2560×1440 にします。", "u_res"),
    p("解像度 3840×2160", "-screen-width 3840 -screen-height 2160", "起動時の画面の大きさを 3840×2160（4K）にします。重くなります。", "u_res"),
    p("2 枚目のモニターに出す", "-monitor 2", "2 枚目のモニターでゲームを起動します。", "u_mon"),
    p("3 枚目のモニターに出す", "-monitor 3", "3 枚目のモニターでゲームを起動します。", "u_mon"),
    p("描画を DirectX 11 に", "-force-d3d11", "描画の仕組みを DirectX 11 にします。画面が乱れる・落ちるときに試します。", "u_gfx"),
    p("描画を DirectX 12 に", "-force-d3d12", "描画の仕組みを DirectX 12 にします。新しめの PC で軽くなることがあります。", "u_gfx"),
    p("描画を Vulkan に", "-force-vulkan", "描画の仕組みを Vulkan にします。ゲームが対応しているときだけ効きます。", "u_gfx"),
    p("描画を OpenGL に", "-force-glcore", "描画の仕組みを OpenGL にします。ほかで落ちるときの最後の手段です。", "u_gfx"),
    p("DirectX 11（1 スレッド）", "-force-d3d11-singlethreaded", "DirectX 11 を 1 つのスレッドだけで動かします。古い PC や、起動直後に落ちるときに試します。", "u_gfx"),
    p("ログを書かない", "-nolog", "ゲームの記録ファイル（ログ）を書きません。書き込みが少し減りますが、不具合の原因は調べにくくなります。", ""),
    p("二重起動しない", "-single-instance", "すでに起動しているときは、2 つ目を起動しません。", ""),
];

const UNREAL: &[Preset] = &[
    p("ウィンドウで起動", "-windowed", "全画面ではなく、ウィンドウで起動します。", "ue_fs"),
    p("全画面で起動", "-fullscreen", "全画面で起動します。", "ue_fs"),
    p("解像度 1280×720", "-ResX=1280 -ResY=720", "起動時の画面の大きさを 1280×720 にします。", "ue_res"),
    p("解像度 1920×1080", "-ResX=1920 -ResY=1080", "起動時の画面の大きさを 1920×1080 にします。", "ue_res"),
    p("解像度 2560×1440", "-ResX=2560 -ResY=1440", "起動時の画面の大きさを 2560×1440 にします。", "ue_res"),
    p("起動ロゴを飛ばす", "-nosplash", "起動時のロゴ画面を出しません。", ""),
    p("描画を DirectX 11 に", "-dx11", "描画の仕組みを DirectX 11 にします。画面が乱れる・落ちるときに試します。", "ue_gfx"),
    p("描画を DirectX 12 に", "-dx12", "描画の仕組みを DirectX 12 にします。", "ue_gfx"),
    p("描画を Vulkan に", "-vulkan", "描画の仕組みを Vulkan にします。ゲームが対応しているときだけ効きます。", "ue_gfx"),
    p("CPU のコアを全部使う", "-USEALLAVAILABLECORES", "CPU のコアをすべて使います。読み込みが速くなることがあります。", ""),
    p("音を出さない", "-nosound", "ゲームの音を出しません。", ""),
];

/// 「起動引数」のプリセット
pub const LAUNCH: &[Category] = &[
    Category { name: "Unity 製のゲーム", note: NOTE_LAUNCH, replace: false, items: UNITY },
    Category { name: "Unreal Engine 製のゲーム", note: NOTE_LAUNCH, replace: false, items: UNREAL },
];

const TEMPLATE_WHOLE: &[Preset] = &[
    p("製品 ID だけ渡す", "{product_id}", "製品 ID（例：gakumas）だけを渡します。最初からこの形です。", ""),
    p("種別と製品 ID を渡す", "{game_type} {product_id}", "種別（ACL＝一般・GCL＝R18）と製品 ID を、この順に渡します。", ""),
    p("ゲームの exe と起動引数を渡す", "\"{exe}\" {args}", "ゲームの実行ファイルの場所と「起動引数」の内容を渡します。間にはさまってゲームを起動するタイプのツール（ラッパー）向けです。", ""),
    px(
        "公式の起動 URL を開く",
        "dmmgameplayer://play/{game_type}/{product_id}/cl/win",
        "公式の起動 URL を渡します。ランチャーに explorer.exe を使うと、公式スキーム起動と同じ動きになります（外部コマンド連携設定で選ぶと、ランチャーも explorer.exe にします）。",
        r"C:\Windows\explorer.exe",
    ),
    px(
        "PowerShell のスクリプトに渡す",
        "-NoProfile -ExecutionPolicy Bypass -File \"C:\\scripts\\launch.ps1\" -ProductId {product_id} -Exe \"{exe}\"",
        "自分で書いた PowerShell スクリプトに製品 ID と exe の場所を渡します。C:\\scripts\\launch.ps1 は自分のスクリプトの場所に書き換えてください。ランチャーは powershell.exe です（外部コマンド連携設定で選ぶと一緒に入ります）。",
        r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
    ),
    px(
        "バッチファイルに渡す",
        "/c C:\\scripts\\launch.bat {product_id} \"{exe}\"",
        "自分で書いたバッチファイル（.bat）に製品 ID と exe の場所を渡します。C:\\scripts\\launch.bat は自分のファイルの場所に書き換えてください（場所に空白を入れないでください）。ランチャーは cmd.exe です（外部コマンド連携設定で選ぶと一緒に入ります）。",
        r"C:\Windows\System32\cmd.exe",
    ),
];

const TEMPLATE_PARTS: &[Preset] = &[
    p("製品 ID", "{product_id}", "製品 ID（例：gakumas）が入ります。", ""),
    p("種別", "{game_type}", "種別（ACL＝一般・GCL＝R18）が入ります。", ""),
    p("ゲームの exe の場所", "\"{exe}\"", "ゲームの実行ファイルの場所が入ります。空白があっても 1 つの引数として渡ります。", ""),
    p("インストール先のフォルダ", "\"{dir}\"", "ゲームのインストール先フォルダが入ります。", ""),
    p("起動引数の内容", "{args}", "ゲームごとの「起動引数」欄の内容がそのまま入ります。", ""),
];

const NOTE_TEMPLATE: &str = "「外部ランチャー連携」で起動するときに、外部コマンド連携設定のランチャー（.exe）へ渡す引数です。{product_id} などの変数は、起動するときにそのゲームの値へ置き換わります。";

/// 「外部連携引数」「外部コマンド連携設定の引数テンプレート」のプリセット
pub const TEMPLATE: &[Category] = &[
    Category { name: "まるごと入れ替える", note: NOTE_TEMPLATE, replace: true, items: TEMPLATE_WHOLE },
    Category { name: "変数を足す", note: NOTE_TEMPLATE, replace: false, items: TEMPLATE_PARTS },
];

/// `cur` の中で `text` が単語の区切り（空白）に合わせて入っている位置
fn find_tokens(cur: &str, text: &str) -> Option<(usize, usize)> {
    if text.is_empty() {
        return None;
    }
    for (i, _) in cur.match_indices(text) {
        let end = i + text.len();
        let before_ok = cur[..i].chars().next_back().is_none_or(char::is_whitespace);
        let after_ok = cur[end..].chars().next().is_none_or(char::is_whitespace);
        if before_ok && after_ok {
            return Some((i, end));
        }
    }
    None
}

/// `text` がもう入っているか
pub fn contains(cur: &str, text: &str) -> bool {
    find_tokens(cur, text).is_some()
}

/// `text` を取り除く（ほかの部分はそのまま）
pub fn remove(cur: &str, text: &str) -> String {
    let mut s = cur.to_string();
    while let Some((a, b)) = find_tokens(&s, text) {
        let head = s[..a].trim_end();
        let tail = s[b..].trim_start();
        s = if head.is_empty() || tail.is_empty() { format!("{head}{tail}") } else { format!("{head} {tail}") };
    }
    s.trim().to_string()
}

/// プリセットを足す。同じ仲間（group）のほかのプリセットが入っていれば外してから足す。
/// まるごと入れ替えるまとまりなら、欄を置き換える
pub fn apply(cur: &str, cat: &Category, item: &Preset) -> String {
    if cat.replace {
        return item.text.to_string();
    }
    let mut s = cur.trim().to_string();
    if !item.group.is_empty() {
        for other in cat.items.iter().filter(|o| o.group == item.group && o.text != item.text) {
            s = remove(&s, other.text);
        }
    }
    if contains(&s, item.text) {
        return s;
    }
    if s.is_empty() {
        item.text.to_string()
    } else {
        format!("{s} {}", item.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_and_swap_in_group() {
        let cat = &LAUNCH[0];
        let fs0 = &cat.items[0];
        let fs1 = &cat.items[1];
        let s = apply("-popupwindow", cat, fs0);
        assert_eq!(s, "-popupwindow -screen-fullscreen 0");
        // 同じ仲間は入れ替わる
        let s = apply(&s, cat, fs1);
        assert_eq!(s, "-popupwindow -screen-fullscreen 1");
        // 2 回足しても 1 つ
        assert_eq!(apply(&s, cat, fs1), s);
    }

    #[test]
    fn remove_keeps_other_text() {
        let s = r#"-label "My Game" -monitor 2 -nolog"#;
        assert_eq!(remove(s, "-monitor 2"), r#"-label "My Game" -nolog"#);
        assert_eq!(remove(s, "-nolog"), r#"-label "My Game" -monitor 2"#);
        // 単語の途中には当たらない
        assert!(!contains("-force-d3d11-singlethreaded", "-force-d3d11"));
        assert!(contains("-force-d3d11 -nolog", "-force-d3d11"));
    }

    #[test]
    fn template_whole_replaces() {
        let cat = &TEMPLATE[0];
        assert_eq!(apply("{product_id}", cat, &cat.items[2]), "\"{exe}\" {args}");
        let parts = &TEMPLATE[1];
        assert_eq!(apply("{game_type}", parts, &parts.items[0]), "{game_type} {product_id}");
    }

    #[test]
    fn presets_are_well_formed() {
        for cat in LAUNCH.iter().chain(TEMPLATE) {
            for it in cat.items {
                assert!(!it.label.is_empty() && !it.text.is_empty() && !it.desc.is_empty());
                // 起動引数は引用符なし（外すときの単語合わせが崩れないように）
                if cat.note == NOTE_LAUNCH {
                    assert!(!it.text.contains('"'), "{}", it.text);
                }
            }
        }
    }
}
