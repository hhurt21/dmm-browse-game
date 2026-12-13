//! 音声セッションの表示名・アイコン・グループを付ける（EarTrumpet / sndvol.exe に出る名前）
//!
//! WebView2 の音は msedgewebview2.exe から出るので、何もしないと音量ミキサーに
//! 「Microsoft Edge WebView2」（他アプリの WebView2 と同じ名前）で出る。
//! IAudioSessionControl の DisplayName / IconPath / GroupingParam は exe の情報より優先して読まれるので、
//! 自分のプロセスツリーのセッションにだけ名前・アイコン・グループを当てる。
//!
//! - 有効な再生デバイスすべてが対象（既定のデバイスだけではない）
//! - セッションの参照は存続中ずっと持つ（すぐ離すと元の名前に戻る）
//! - 新しいセッション（音が鳴り始めた・デバイスを切り替えた）は OnSessionCreated と 3 秒ごとの見直しで当て直す
//! - 「音量ミキサーで別に出す」ゲームは専用の WebView2 環境で動くので、そのブラウザープロセスの子孫へ
//!   ゲーム名と、ゲームごとの GUID を当てる（`apply_session_identity`）
//! - sndvol・Windows 11 の「設定 → 音量ミキサー」・EarTrumpet（再起動後）で確認済み（2026-11-29）
//! - ゲームの <audio> / AudioContext には一切触らない（横取り・再出力はしない）

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{implement, Interface, Ref, BOOL, GUID, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Media::Audio::{
    eRender, AudioSessionDisconnectReason, AudioSessionState, AudioSessionStateExpired, IAudioSessionControl,
    IAudioSessionControl2, IAudioSessionEvents, IAudioSessionEvents_Impl, IAudioSessionManager2, IAudioSessionNotification,
    IAudioSessionNotification_Impl, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED};

/// 音量ミキサーでの見え方
#[derive(Clone, Debug, PartialEq)]
pub struct AudioIdentity {
    pub display_name: String,
    /// アイコンの場所。EarTrumpet はアイコンが主なので必須。番号を付けない exe のフルパスにする
    ///（EarTrumpet は番号付きだと exe のリソースを自前で読み、それが通らなかった。番号なしはシェル経由で読む）
    pub icon_path: String,
    /// 同じ GUID のセッションは 1 行にまとめて表示される
    pub grouping: GUID,
}

/// アプリ全体で 1 つにまとめるときの固定 GUID
pub const APP_GROUPING: GUID = GUID::from_u128(0x6b1f2c4e_8d3a_4f7b_9e21_d0a5c3f8b7e1);

pub fn app_identity() -> AudioIdentity {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    // 番号なしの exe のフルパス（",0" / ",-1" は EarTrumpet でアイコンが出なかった。2026-11-29 実機）
    AudioIdentity { display_name: "ブラゲランチャー".into(), icon_path: exe, grouping: APP_GROUPING }
}

/// ゲーム別の見え方（名前はゲーム名・グループはゲームごとに固定の GUID）
pub fn game_identity(game_key: &str, game_name: &str) -> AudioIdentity {
    // ゲームのキーから GUID を作る（同じゲームなら毎回同じ＝ミキサーの音量の覚えが引き継がれる）
    let mut h: u128 = 0x6c62272e07bb014262b821756295c58d;
    for b in game_key.bytes() {
        h ^= b as u128;
        h = h.wrapping_mul(0x0000000001000000000000000000013B);
    }
    let mut id = app_identity();
    id.display_name = format!("{game_name}（ブラゲランチャー）");
    id.grouping = GUID::from_u128(h);
    id
}

/// 根の PID ごとの上書き。ゲーム専用の WebView2 環境のブラウザープロセスを根にして、その子孫（音声プロセス）へ当てる
fn overrides() -> &'static Mutex<HashMap<u32, AudioIdentity>> {
    static O: OnceLock<Mutex<HashMap<u32, AudioIdentity>>> = OnceLock::new();
    O.get_or_init(|| Mutex::new(HashMap::new()))
}

static WAKE: OnceLock<Sender<()>> = OnceLock::new();

/// 根の PID ごとの音量（0.0..=1.0）と消音。専用環境のゲームの音量は、ページではなく Windows のセッション音量（ISimpleAudioVolume）で変える
fn volumes() -> &'static Mutex<HashMap<u32, (f32, bool)>> {
    static V: OnceLock<Mutex<HashMap<u32, (f32, bool)>>> = OnceLock::new();
    V.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 自分で音量を変えたときの印（sndvol などほかのアプリが変えたときと見分ける）
const OUR_CTX: GUID = GUID::from_u128(0x2d7c9a41_53e8_4b0f_a6c2_8f1e0b7d4c93);

type ExternalFn = Box<dyn Fn(u32, f32, bool) + Send + Sync>;
static EXTERNAL: OnceLock<ExternalFn> = OnceLock::new();

/// sndvol・Windows の設定・EarTrumpet などで専用環境の音量や消音が変えられたときに呼ぶ（根の PID・音量・消音）
pub fn on_external_change(f: impl Fn(u32, f32, bool) + Send + Sync + 'static) {
    let _ = EXTERNAL.set(Box::new(f));
}

/// 専用環境（根の PID）の音量と消音を決める。変わったときだけ見直しを走らせる
pub fn set_root_volume(root: u32, vol: f32, muted: bool) {
    let vol = vol.clamp(0.0, 1.0);
    let changed = volumes()
        .lock()
        .map(|mut m| {
            let old = m.insert(root, (vol, muted));
            old.map(|(o, om)| (o - vol).abs() > 0.001 || om != muted).unwrap_or(true)
        })
        .unwrap_or(false);
    if changed {
        if let Some(tx) = WAKE.get() {
            let _ = tx.send(());
        }
    }
}

/// 専用環境のプロセス（全体音量をまとめて当てる処理から外す）
pub fn isolated_pids() -> HashSet<u32> {
    let roots: Vec<u32> = overrides().lock().map(|m| m.keys().copied().collect()).unwrap_or_default();
    roots.into_iter().flat_map(crate::mem::webview_tree_of).collect()
}

/// 指定の PID（WebView2 のブラウザープロセス）とその子孫のセッションに名前・アイコン・グループを当てる（すぐ見直しを走らせる）
pub fn apply_session_identity(pid: u32, display_name: &str, icon_path: &str, grouping: GUID) {
    if let Ok(mut m) = overrides().lock() {
        m.insert(pid, AudioIdentity { display_name: display_name.into(), icon_path: icon_path.into(), grouping });
    }
    FORCE_TREE.store(true, std::sync::atomic::Ordering::Relaxed);
    if let Some(tx) = WAKE.get() {
        let _ = tx.send(());
    }
}

/// 上書きを足したら、次の見直しで子孫を作り直す
static FORCE_TREE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 監視を始める（何度呼んでも 1 回だけ）
pub fn start() {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    let (tx, rx) = channel::<()>();
    let _ = WAKE.set(tx.clone());
    let _ = std::thread::Builder::new().name("audio-identity".into()).spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut w = Worker {
            tx,
            devices: HashMap::new(),
            kept: HashMap::new(),
            vol_watch: HashMap::new(),
            tree: (Instant::now(), HashSet::new()),
            by_pid: HashMap::new(),
        };
        w.refresh_tree(true);
        loop {
            w.rescan();
            match rx.recv_timeout(Duration::from_secs(3)) {
                Ok(()) => {
                    // 鳴り始めはセッションの作成が続くので、少し待ってまとめて当てる
                    std::thread::sleep(Duration::from_millis(150));
                    while rx.try_recv().is_ok() {}
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    });
}

fn log(line: &str) {
    let Some(dir) = std::env::var_os("LOCALAPPDATA") else { return };
    let p = std::path::PathBuf::from(dir).join("BrowserGameLauncher").join("audio_identity.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "{t} {line}");
    }
}

unsafe fn take_pwstr(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

/// 新しいセッションができたら見直しを起こすだけ（COM オブジェクトはスレッドをまたがない）
#[implement(IAudioSessionNotification)]
struct SessionWatcher {
    tx: Sender<()>,
}

impl IAudioSessionNotification_Impl for SessionWatcher_Impl {
    fn OnSessionCreated(&self, _new: Ref<'_, IAudioSessionControl>) -> windows::core::Result<()> {
        let _ = self.tx.send(());
        Ok(())
    }
}

/// 専用環境のセッションの音量・消音がほかのアプリで変えられたら知らせる
#[implement(IAudioSessionEvents)]
struct VolumeWatcher {
    root: u32,
}

impl IAudioSessionEvents_Impl for VolumeWatcher_Impl {
    fn OnDisplayNameChanged(&self, _n: &PCWSTR, _c: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnIconPathChanged(&self, _n: &PCWSTR, _c: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnSimpleVolumeChanged(&self, newvolume: f32, newmute: BOOL, eventcontext: *const GUID) -> windows::core::Result<()> {
        let ours = !eventcontext.is_null() && unsafe { *eventcontext } == OUR_CTX;
        if !ours {
            // ほかのアプリで変えられた値を「決めた値」にする（3 秒ごとの見直しで元に戻さないため）
            if let Ok(mut m) = volumes().lock() {
                m.insert(self.root, (newvolume, newmute.as_bool()));
            }
            if let Some(f) = EXTERNAL.get() {
                f(self.root, newvolume, newmute.as_bool());
            }
        }
        Ok(())
    }
    fn OnChannelVolumeChanged(&self, _n: u32, _a: *const f32, _c: u32, _x: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnGroupingParamChanged(&self, _g: *const GUID, _c: *const GUID) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnStateChanged(&self, _s: AudioSessionState) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnSessionDisconnected(&self, _r: AudioSessionDisconnectReason) -> windows::core::Result<()> {
        Ok(())
    }
}

struct Device {
    mgr: IAudioSessionManager2,
    watcher: IAudioSessionNotification,
}

struct Worker {
    tx: Sender<()>,
    /// デバイス ID → 監視中のセッションマネージャー
    devices: HashMap<String, Device>,
    /// デバイス ID + セッションのインスタンス ID → 当てたセッション（存続中は離さない）
    kept: HashMap<String, (IAudioSessionControl, AudioIdentity)>,
    /// 専用環境のセッションに付けた見張り（終わったら外す）
    vol_watch: HashMap<String, (IAudioSessionControl, IAudioSessionEvents)>,
    tree: (Instant, HashSet<u32>),
    /// 上書きの根を子孫まで広げたもの（PID → 根の PID・見え方）
    by_pid: HashMap<u32, (u32, AudioIdentity)>,
}

impl Worker {
    fn refresh_tree(&mut self, force: bool) {
        if force || self.tree.0.elapsed() > Duration::from_secs(2) {
            self.tree = (Instant::now(), crate::mem::process_tree_pids().into_iter().collect());
            let roots: Vec<(u32, AudioIdentity)> =
                overrides().lock().map(|m| m.iter().map(|(k, v)| (*k, v.clone())).collect()).unwrap_or_default();
            let mut by_pid = HashMap::new();
            let mut dead = Vec::new();
            for (root, id) in roots {
                let pids = crate::mem::webview_tree_of(root);
                if pids.is_empty() {
                    dead.push(root);
                }
                for p in pids {
                    by_pid.insert(p, (root, id.clone()));
                }
            }
            // 終わったブラウザープロセスの上書きは捨てる（PID の再利用で別のアプリに名前を当てないため）
            if !dead.is_empty() {
                if let Ok(mut m) = overrides().lock() {
                    for d in &dead {
                        m.remove(d);
                    }
                }
                if let Ok(mut m) = volumes().lock() {
                    for d in &dead {
                        m.remove(d);
                    }
                }
            }
            self.by_pid = by_pid;
        }
    }

    fn identity_for(&mut self, pid: u32) -> Option<AudioIdentity> {
        // WebView2 の音声プロセスは後から起動するので、上書きに入っていない PID を見たら（2 秒に 1 回まで）作り直してもう一度見る。
        // 専用環境のプロセスも自分の子孫なので「自分の一覧にある」だけで判断すると、新しい音声プロセスにゲーム名が付かなかった
        let has_overrides = overrides().lock().map(|m| !m.is_empty()).unwrap_or(false);
        if !self.by_pid.contains_key(&pid) && (has_overrides || !self.tree.1.contains(&pid)) {
            self.refresh_tree(false);
        }
        if let Some((_, id)) = self.by_pid.get(&pid) {
            return Some(id.clone());
        }
        self.tree.1.contains(&pid).then(app_identity)
    }

    fn rescan(&mut self) {
        if FORCE_TREE.swap(false, std::sync::atomic::Ordering::Relaxed) {
            self.refresh_tree(true);
        }
        let _ = unsafe { self.rescan_inner() };
    }

    unsafe fn rescan_inner(&mut self) -> windows::core::Result<()> {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let col = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        let mut alive = HashSet::new();
        for i in 0..col.GetCount()? {
            let Ok(dev) = col.Item(i) else { continue };
            let Ok(id) = dev.GetId().map(|p| take_pwstr(p)) else { continue };
            alive.insert(id.clone());
            if !self.devices.contains_key(&id) {
                let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
                let watcher: IAudioSessionNotification = SessionWatcher { tx: self.tx.clone() }.into();
                let _ = mgr.RegisterSessionNotification(&watcher);
                self.devices.insert(id.clone(), Device { mgr, watcher });
            }
        }
        // 外されたデバイスは監視をやめる
        let gone: Vec<String> = self.devices.keys().filter(|k| !alive.contains(*k)).cloned().collect();
        for k in gone {
            if let Some(d) = self.devices.remove(&k) {
                let _ = d.mgr.UnregisterSessionNotification(&d.watcher);
            }
            self.kept.retain(|key, _| !key.starts_with(&k));
        }
        let ids: Vec<String> = self.devices.keys().cloned().collect();
        for dev_id in ids {
            let mgr = self.devices[&dev_id].mgr.clone();
            // GetSessionEnumerator を呼ぶと通知が届くようになる（公式の注意書き）
            let Ok(list) = mgr.GetSessionEnumerator() else { continue };
            for i in 0..list.GetCount().unwrap_or(0) {
                let Ok(ctrl) = list.GetSession(i) else { continue };
                if ctrl.GetState().map(|s| s == AudioSessionStateExpired).unwrap_or(true) {
                    continue;
                }
                let Ok(c2) = ctrl.cast::<IAudioSessionControl2>() else { continue };
                let Ok(pid) = c2.GetProcessId() else { continue };
                let Some(want) = self.identity_for(pid) else { continue };
                let inst = c2.GetSessionInstanceIdentifier().map(|p| take_pwstr(p)).unwrap_or_default();
                let key = format!("{dev_id}|{inst}");
                if apply_to(&ctrl, &want) {
                    log(&format!("apply pid={pid} name={} dev={}", want.display_name, short(&dev_id)));
                }
                // 専用環境のゲームの音量・消音：決めた値が変わったときと、新しいセッションにだけ当てる
                let root = self.by_pid.get(&pid).map(|(r, _)| *r);
                if let Some(r) = root {
                    if !self.vol_watch.contains_key(&key) {
                        let w: IAudioSessionEvents = VolumeWatcher { root: r }.into();
                        if ctrl.RegisterAudioSessionNotification(&w).is_ok() {
                            self.vol_watch.insert(key.clone(), (ctrl.clone(), w));
                        }
                    }
                }
                // 今の値と決めた値が違うときだけ当てる（ほかのアプリで変えられたときは見張りが決めた値も合わせるので戻さない）
                if let Some((v, m)) = root.and_then(|r| volumes().lock().ok().and_then(|x| x.get(&r).copied())) {
                    if let Ok(simple) = ctrl.cast::<ISimpleAudioVolume>() {
                        if simple.GetMasterVolume().map(|c| (c - v).abs() > 0.002).unwrap_or(true) {
                            let _ = simple.SetMasterVolume(v, &OUR_CTX);
                        }
                        if simple.GetMute().map(|c| c.as_bool() != m).unwrap_or(true) {
                            let _ = simple.SetMute(m, &OUR_CTX);
                        }
                    }
                }
                self.kept.insert(key, (ctrl, want));
            }
        }
        // 終わったセッションは離す
        self.kept.retain(|_, (c, _)| c.GetState().map(|s| s != AudioSessionStateExpired).unwrap_or(false));
        let kept = &self.kept;
        self.vol_watch.retain(|k, (c, w)| {
            let keep = kept.contains_key(k);
            if !keep {
                let _ = c.UnregisterAudioSessionNotification(&*w);
            }
            keep
        });
        Ok(())
    }
}

fn short(id: &str) -> &str {
    let mut i = id.len().saturating_sub(12);
    while !id.is_char_boundary(i) {
        i += 1;
    }
    &id[i..]
}

/// 違っているものだけ書き換える。何か書き換えたら true
unsafe fn apply_to(ctrl: &IAudioSessionControl, want: &AudioIdentity) -> bool {
    let mut changed = false;
    let name = ctrl.GetDisplayName().map(|p| take_pwstr(p)).unwrap_or_default();
    if name != want.display_name && ctrl.SetDisplayName(&HSTRING::from(want.display_name.as_str()), std::ptr::null()).is_ok() {
        changed = true;
    }
    let icon = ctrl.GetIconPath().map(|p| take_pwstr(p)).unwrap_or_default();
    if icon != want.icon_path && ctrl.SetIconPath(&HSTRING::from(want.icon_path.as_str()), std::ptr::null()).is_ok() {
        changed = true;
    }
    let group = ctrl.GetGroupingParam().unwrap_or_default();
    if group != want.grouping && ctrl.SetGroupingParam(&want.grouping, std::ptr::null()).is_ok() {
        changed = true;
    }
    changed
}
