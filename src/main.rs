#![windows_subsystem = "windows"]
//! Lyrica – lightweight synced-lyrics overlay for Spotify on Windows.

mod apps;
mod audio;
mod config;
mod gfx;
mod lyrics;
mod media;
mod nvidia;
mod overlay;
mod placement;
mod settings;
mod sync;
mod tray;
mod updater;
mod zone_editor;

use std::collections::HashMap;
use std::io::Write as _;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::Config;
use crate::lyrics::Lyrics;
use crate::media::Snapshot;
use crate::gfx::{Mode, Sentence};
use crate::overlay::Overlay;
use crate::tray::{Cmd, Tray, UiEvent};

static START: OnceLock<Instant> = OnceLock::new();
static MSG_HWND: AtomicIsize = AtomicIsize::new(0);
static LOG: Mutex<Option<std::fs::File>> = Mutex::new(None);

pub fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

pub fn log(s: &str) {
    if let Ok(mut g) = LOG.lock() {
        if let Some(f) = g.as_mut() {
            let _ = writeln!(f, "[{:>9}] {s}", now_ms());
        }
    }
}

fn init_log() {
    let p = config::local_dir().join("lyrica.log");
    let big = std::fs::metadata(&p).map(|m| m.len() > 512 * 1024).unwrap_or(false);
    let f = std::fs::OpenOptions::new().create(true).append(!big).write(true).truncate(big).open(p).ok();
    if let Ok(mut g) = LOG.lock() {
        *g = f;
    }
}

/// Wakes the UI thread (e.g. on a beat).
pub fn wake() {
    post(tray::WM_APP_WAKE);
}

fn post(msg: u32) {
    let h = MSG_HWND.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), msg, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn foreground_hook(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    post(tray::WM_APP_FOREGROUND);
}

fn spawn_config_watcher() {
    std::thread::spawn(|| unsafe {
        let dir = windows::core::HSTRING::from(config::roaming_dir().as_os_str());
        let Ok(h) = FindFirstChangeNotificationW(&dir, false, FILE_NOTIFY_CHANGE_LAST_WRITE) else { return };
        loop {
            if WaitForSingleObject(h, INFINITE) != WAIT_OBJECT_0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(150));
            post(tray::WM_APP_CONFIG);
            if FindNextChangeNotification(h).is_err() {
                return;
            }
        }
    });
}

// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Anim {
    from: f32,
    to: f32,
    start: Instant,
    dur: f32,
}

impl Anim {
    fn new(v: f32) -> Self {
        Anim { from: v, to: v, start: Instant::now(), dur: 0.0 }
    }
    fn value(&self, now: Instant) -> f32 {
        if self.dur <= 0.0 {
            return self.to;
        }
        let t = (now.duration_since(self.start).as_secs_f32() * 1000.0 / self.dur).clamp(0.0, 1.0);
        let e = 1.0 - (1.0 - t).powi(3);
        self.from + (self.to - self.from) * e
    }
    fn done(&self, now: Instant) -> bool {
        self.dur <= 0.0 || now.duration_since(self.start).as_secs_f32() * 1000.0 >= self.dur
    }
    fn go(&mut self, to: f32, dur_ms: f32, now: Instant) {
        if (self.to - to).abs() < 1e-4 {
            return;
        }
        self.from = self.value(now);
        self.to = to;
        self.start = now;
        self.dur = dur_ms.max(1.0);
    }
}

/// Index used for the "title – artist" card at song start.
const TITLE: usize = usize::MAX;

struct Shown {
    idx: usize,
    sentence: Sentence,
    /// Timing of the current fade (the animation itself runs in DirectComposition).
    alpha: Anim,
    /// Opacity last sent to the overlay.
    opacity: f32,
    /// Whether the animations were built for playing or paused.
    playing: bool,
}

struct Monitor {
    rect: RECT,
}

struct App {
    cfg: Config,
    state: config::State,
    offsets: HashMap<String, i64>,
    win: HWND,
    overlay: Option<Overlay>,
    idle_since: Option<Instant>,
    tray: Tray,
    audio: Arc<audio::Shared>,
    audio_thread: std::thread::Thread,
    players: Arc<Mutex<Vec<String>>>,
    media_rx: Receiver<media::Event>,
    lyr_tx: Sender<lyrics::Request>,
    lyr_rx: Receiver<(String, lyrics::Lookup)>,
    /// Lines of the current song for syncing by hand (timed or plain).
    plain: Vec<String>,
    snap: Option<Snapshot>,
    track_key: String,
    lyrics: Option<Arc<Lyrics>>,
    shown: Option<Shown>,
    monitor: Monitor,
    rng: placement::Rng,
    prev_center: Option<(f32, f32)>,
    paused_since: Option<Instant>,
    fast_next: bool,
    dirty: bool,
    settings: Option<settings::Settings>,
    save_due: Option<Instant>,
    /// Re-layout keeps the sentence where it is (settings changes).
    keep_pos: bool,
    /// Program in front (process name, window title), Lyrica's own windows excluded.
    fg: (String, String),
    last_raise: Instant,
    zone_editor: Option<zone_editor::ZoneEditor>,
    sync_win: Option<sync::SyncWindow>,
    upd_tx: Sender<updater::Cmd>,
    upd_rx: Receiver<updater::Msg>,
    upd_auto: Arc<std::sync::atomic::AtomicBool>,
    update: Option<updater::Release>,
    update_status: String,
    /// Installer started: quit so it can replace the program.
    quit: bool,
    /// Experimental automatic timing correction for the current song (ms, added to the manual one).
    auto_offset: i64,
    auto_last: Instant,
    /// Settings for the program in front (general settings with its profile applied).
    eff: Config,
    /// Seek / offset change: rebuild the running animations.
    replan: bool,
    /// Text of our last save of lyrica.toml.
    saved_text: String,
    last_beat_seen: u64,
    /// Show the title card until then (song start).
    title_until: Option<Instant>,
}

/// (process name without .exe, window title) of the foreground window; None for Lyrica's own windows.
fn foreground_app() -> Option<(String, String)> {
    unsafe {
        let h = GetForegroundWindow();
        if h.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == 0 || pid == GetCurrentProcessId() {
            return None;
        }
        let name = apps::process_name(pid);
        let mut tb = [0u16; 256];
        let n = GetWindowTextW(h, &mut tb);
        let title = String::from_utf16_lossy(&tb[..n.max(0) as usize]);
        Some((name, title))
    }
}

/// Diagnostics for the log: is the foreground window topmost / covering its monitor?
fn foreground_shape() -> String {
    unsafe {
        let h = GetForegroundWindow();
        let mut r = RECT::default();
        let _ = GetWindowRect(h, &mut r);
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        let style = GetWindowLongW(h, GWL_STYLE) as u32;
        let mon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let m = mi.rcMonitor;
        let covers = r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom;
        format!(
            "rect={},{} {}x{} topmost={} caption={} covers_monitor={}",
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            ex & WS_EX_TOPMOST.0 != 0,
            style & WS_CAPTION.0 == WS_CAPTION.0,
            covers
        )
    }
}

fn monitor_rect(cfg: &Config) -> RECT {
    unsafe {
        // Test hook: LYRICA_TEST_POINT="x,y" pins the overlay to the monitor at that point.
        let pinned = std::env::var("LYRICA_TEST_POINT").ok().and_then(|v| {
            let (a, b) = v.split_once(',')?;
            Some(POINT { x: a.trim().parse().ok()?, y: b.trim().parse().ok()? })
        });
        let hmon = if let Some(pt) = pinned {
            MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY)
        } else if cfg.monitor > 0 {
            let mut list: Vec<HMONITOR> = Vec::new();
            unsafe extern "system" fn cb(h: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> windows::core::BOOL {
                let v = &mut *(lp.0 as *mut Vec<HMONITOR>);
                v.push(h);
                windows::core::BOOL(1)
            }
            let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut list as *mut _ as isize));
            list.get(cfg.monitor as usize - 1).copied().unwrap_or_else(|| MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY))
        } else {
            MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY)
        };
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            mi.rcMonitor
        } else {
            RECT { left: 0, top: 0, right: 1920, bottom: 1080 }
        }
    }
}

fn window_size(cfg: &Config, r: &RECT) -> (u32, u32, f32, f32) {
    let mw = (r.right - r.left) as f32;
    let mh = (r.bottom - r.top) as f32;
    let font = (cfg.size * mh).max(8.0);
    let max_w = cfg.max_width * mw;
    // Room for the largest energy scale (+15 %), the beat pulse and the glow halo.
    let font_max = font * 1.15;
    let pad = font_max * 0.9;
    let w = (max_w * 1.08 + 2.0 * pad).ceil() as u32;
    let next_room = if cfg.next_line { font_max * 0.62 * 1.4 + font_max * 0.3 } else { 0.0 };
    let h = ((font_max * 2.8 + next_room) * 1.08 + 2.0 * pad).ceil() as u32;
    (w.max(64), h.max(32), font, max_w)
}


impl App {
    fn offset(&self) -> i64 {
        let manual = self.offsets.get(&self.track_key).copied().unwrap_or(0);
        manual + if self.cfg.auto_sync { self.auto_offset } else { 0 }
    }

    /// Experimental: every 8 s compare where lines start with where voice-band onsets are heard
    /// in the last ~30 s, and nudge the timing towards the best match.
    fn auto_sync_step(&mut self, now: Instant) {
        if !self.cfg.auto_sync || now.duration_since(self.auto_last) < Duration::from_secs(8) {
            return;
        }
        self.auto_last = now;
        let playing = self.snap.as_ref().map(|s| s.playing).unwrap_or(false);
        let (Some(ly), Some(pos), true) = (self.lyrics.clone(), self.media_pos(now), playing) else { return };
        let onsets: Vec<(u64, f32)> = match self.audio.onsets.lock() {
            Ok(q) => q.iter().copied().collect(),
            Err(_) => return,
        };
        if onsets.len() < 1000 {
            return;
        }
        let nowms = now_ms();
        let times: Vec<i64> = onsets.iter().map(|(h, _)| pos - (nowms.saturating_sub(*h)) as i64).collect();
        let flux: Vec<f32> = onsets.iter().map(|(_, f)| *f).collect();
        let (t0, t1) = (times[0], times[times.len() - 1]);
        let mean = flux.iter().sum::<f32>() / flux.len() as f32;
        if mean <= 1e-6 {
            return;
        }
        // Events: line starts and word stamps (lyric time).
        let mut events: Vec<i64> = Vec::new();
        for l in &ly.lines {
            events.push(l.start_ms);
            events.extend(l.word_ms.iter().map(|w| w.1));
        }
        let manual = self.offsets.get(&self.track_key).copied().unwrap_or(0);
        let current = manual + self.auto_offset;
        let peak = |a: i64, b: i64| -> f32 {
            let i = times.partition_point(|t| *t < a);
            let j = times.partition_point(|t| *t <= b);
            flux[i..j.max(i)].iter().copied().fold(0.0, f32::max)
        };
        let mut scores: Vec<(i64, f32)> = Vec::new();
        let mut used = 0usize;
        for step in -75..=75 {
            let o = current + step * 20;
            let mut sum = 0.0;
            let mut n = 0usize;
            for &e in &events {
                let at = e + o;
                if at - 60 >= t0 && at + 60 <= t1 {
                    sum += peak(at - 60, at + 60);
                    n += 1;
                }
            }
            used = used.max(n);
            scores.push((o, if n > 0 { sum / (n as f32 * mean) } else { 0.0 }));
        }
        if used < 4 {
            return;
        }
        let best = scores.iter().copied().fold((current, 0.0f32), |a, b| if b.1 > a.1 { b } else { a });
        let mut sorted: Vec<f32> = scores.iter().map(|s| s.1).collect();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median = sorted[sorted.len() / 2].max(1e-6);
        let conf = best.1 / median;
        if conf < 1.3 {
            log(&format!("auto-sync: unsure (conf {conf:.2})"));
            return;
        }
        let change = best.0 - current;
        if change.abs() > 60 {
            let step = change / 2;
            self.auto_offset = (self.auto_offset + step).clamp(-3000, 3000);
            self.replan = true;
            log(&format!("auto-sync: {:+} ms (conf {conf:.2}, now {:+} ms)", step, self.auto_offset));
        }
    }

    /// Lyrics time (ms) right now, with the per-song correction applied.
    /// Playback position of the song (no offsets).
    fn media_pos(&self, now: Instant) -> Option<i64> {
        let s = self.snap.as_ref()?;
        let mut p = s.position_ms;
        if s.playing {
            p += now.duration_since(s.captured).as_millis() as i64;
        }
        Some(p)
    }

    /// Stores a hand-synced LRC for the current song and loads it right away.
    fn save_synced(&mut self, lrc: &str) {
        let Some(sn) = self.snap.clone() else { return };
        let clean = |s: &str| s.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { '_' } else { c }).collect::<String>();
        let name = if sn.artist.trim().is_empty() { clean(&sn.title) } else { format!("{} - {}", clean(&sn.artist), clean(&sn.title)) };
        let path = config::lrc_dir().join(format!("{}.lrc", name.trim()));
        match std::fs::write(&path, lrc) {
            Ok(()) => log(&format!("synced lrc saved: {}", path.display())),
            Err(e) => {
                log(&format!("synced lrc failed: {e}"));
                return;
            }
        }
        // Timing now comes from the taps: drop an old manual correction for this song.
        if self.offsets.remove(&self.track_key).is_some() {
            config::save_offsets(&self.offsets);
        }
        let _ = self.lyr_tx.send(lyrics::Request {
            key: self.track_key.clone(),
            title: sn.title.clone(),
            artist: sn.artist.clone(),
            album: sn.album.clone(),
            duration_ms: sn.duration_ms,
        });
    }

    fn lyric_time(&self, now: Instant) -> Option<i64> {
        let s = self.snap.as_ref()?;
        let mut p = s.position_ms;
        if s.playing {
            p += now.duration_since(s.captured).as_millis() as i64;
        }
        Some(p - self.offset())
    }

    fn fade_ms(&self) -> f32 {
        if self.fast_next {
            return 80.0;
        }
        let median = self.lyrics.as_ref().map(|l| l.median_line_ms).unwrap_or(3000) as f32;
        let mut base = (median * 0.08).clamp(90.0, 450.0);
        if let Some(bpm) = self.audio.bpm() {
            base *= (110.0 / bpm).clamp(0.7, 1.3);
        }
        base
    }

    fn update_audio_gate(&self) {
        let want = !self.state.hidden && self.lyrics.is_some() && self.snap.as_ref().map(|s| s.playing).unwrap_or(false);
        let was = self.audio.active.swap(want, Ordering::Relaxed);
        if want && !was {
            self.audio_thread.unpark();
        }
    }

    fn sync_menu(&self) {
        tray::set_menu_state(tray::MenuState {
            shown: !self.state.hidden,
            pulse: self.cfg.pulse_and_color,
            autostart: tray::autostart_enabled(),
            offset_ms: self.offsets.get(&self.track_key).copied().unwrap_or(0),
            has_track: self.snap.is_some(),
            can_sync: self.snap.is_some(),
            update: self.update.as_ref().map(|r| r.version.clone()),
        });
    }

    fn on_snapshot(&mut self, snap: Option<Snapshot>) {
        let now = Instant::now();
        match &snap {
            Some(s) => {
                let key = s.key();
                if key != self.track_key {
                    log(&format!("track: {key} ({} ms)", s.duration_ms));
                    self.track_key = key.clone();
                    self.lyrics = None;
                    self.plain.clear();
                    self.auto_offset = 0;
                    self.fast_next = true;
                    self.title_until = if s.position_ms < 4000 { Some(now + Duration::from_millis(3200)) } else { None };
                    let _ = self.lyr_tx.send(lyrics::Request {
                        key,
                        title: s.title.clone(),
                        artist: s.artist.clone(),
                        album: s.album.clone(),
                        duration_ms: s.duration_ms,
                    });
                } else if let (Some(old), true) = (&self.snap, s.playing) {
                    // Seek detection: reported position far from our extrapolation.
                    let mut exp = old.position_ms;
                    if old.playing {
                        exp += now.duration_since(old.captured).as_millis() as i64;
                    }
                    if (exp - s.position_ms).abs() > 1500 {
                        self.fast_next = true;
                        self.replan = true;
                    }
                }
                if s.playing {
                    self.paused_since = None;
                } else if self.paused_since.is_none() {
                    self.paused_since = Some(now);
                }
            }
            None => {
                self.track_key.clear();
                self.lyrics = None;
                self.plain.clear();
            }
        }
        self.snap = snap;
        self.dirty = true;
        self.update_audio_gate();
        self.sync_menu();
    }

    fn profile(&self) -> Option<&config::Profile> {
        self.cfg.profile_for(&self.fg.0, &self.fg.1)
    }

    /// Settings for the program in front (profile applied).
    fn effective(&self) -> Config {
        self.eff.clone()
    }

    fn refresh_eff(&mut self) {
        self.eff = self.cfg.with_profile(self.profile());
    }

    fn on_foreground(&mut self) {
        let Some(fg) = foreground_app() else { return };
        if fg == self.fg {
            return;
        }
        let before = self.profile().cloned();
        log(&format!("foreground: {} \"{}\" {}", fg.0, fg.1.chars().take(60).collect::<String>(), foreground_shape()));
        self.fg = fg;
        self.refresh_eff();
        let after = self.profile().cloned();
        if before != after {
            log(&format!("profile: {}", after.as_ref().map(|p| p.app.as_str()).unwrap_or("-")));
            // New size / zones: re-place the visible sentence. Hiding is handled by tick().
            let look = before.as_ref().and_then(|p| p.settings.clone()) != after.as_ref().and_then(|p| p.settings.clone());
            if look && !after.as_ref().map(|p| p.hide).unwrap_or(false) {
                if let Some(sh) = self.shown.take() {
                    self.show_line(sh.idx, Instant::now(), false);
                }
            }
            self.dirty = true;
        }
    }

    /// Saves and remembers what was written, so the file watcher can ignore our own write.
    fn save_config(&mut self) {
        self.saved_text = config::save(&self.cfg);
    }

    fn reload_config(&mut self) {
        // Our own save also triggers the watcher; reloading it could undo newer, unsaved changes.
        if let Ok(text) = std::fs::read_to_string(config::config_path()) {
            if text == self.saved_text {
                return;
            }
        }
        let c = config::load();
        self.apply_cfg(c);
        if let Some(st) = &mut self.settings {
            st.sync(&self.cfg);
        }
    }

    /// Applies new settings live. Only re-lays out the visible sentence if its look changed.
    fn apply_cfg(&mut self, c: Config) {
        if c == self.cfg {
            return;
        }
        let old = std::mem::replace(&mut self.cfg, c);
        self.refresh_eff();
        self.upd_auto.store(self.cfg.auto_update, Ordering::Relaxed);
        if let Ok(mut p) = self.players.lock() {
            *p = self.cfg.players.clone();
        }
        let n = &self.cfg;
        let look = old.font != n.font
            || old.font_weight != n.font_weight
            || old.size != n.size
            || old.max_width != n.max_width
            || old.dim_opacity != n.dim_opacity
            || old.shadow != n.shadow
            || old.outline != n.outline
            || old.colors != n.colors
            || old.pulse_and_color != n.pulse_and_color
            || old.gpu != n.gpu
            || old.monitor != n.monitor
            || old.profiles != n.profiles
            || old.style != n.style
            || old.next_line != n.next_line;
        let gpu_changed = old.gpu != n.gpu;
        let same_monitor = old.monitor == n.monitor;
        if look {
            let idx = self.shown.take().map(|sh| sh.idx);
            if gpu_changed {
                // Device type changed: sentence bitmaps belong to the old device.
                self.overlay = None;
            }
            if let Some(idx) = idx {
                self.keep_pos = same_monitor;
                self.show_line(idx, Instant::now(), false);
            }
        }
        self.dirty = true;
        self.sync_menu();
    }

    fn tint(&self) -> [f32; 3] {
        let tempo = match self.audio.bpm() {
            Some(b) => ((b - 70.0) / 90.0).clamp(0.0, 1.0),
            None => {
                let m = self.lyrics.as_ref().map(|l| l.median_line_ms).unwrap_or(3000) as f32;
                ((4500.0 - m) / 3000.0).clamp(0.0, 1.0)
            }
        };
        let mood = (self.audio.energy_long() * 0.7 + tempo * 0.3).clamp(0.0, 1.0);
        self.eff.sung_color(mood)
    }

    /// Sweep timing for a line (or the title card) at the current lyric time.
    fn plan_for(&self, idx: usize, now: Instant) -> overlay::Plan {
        let playing = self.snap.as_ref().map(|s| s.playing).unwrap_or(false);
        let t = self.lyric_time(now).unwrap_or(0) as f64;
        let mode = if idx == TITLE { Mode::Whole } else { Mode::from_name(&self.eff.style) };
        let char_ms = match (idx, &self.lyrics) {
            (TITLE, _) | (_, None) => vec![t; 2],
            (i, Some(ly)) => match ly.lines.get(i) {
                Some(l) => l.char_times(),
                None => vec![t; 2],
            },
        };
        overlay::Plan { now_ms: t, char_ms, mode, playing }
    }

    fn glow_level(&self) -> f32 {
        (((self.audio.energy() - 0.25).max(0.0) * 1.3) * self.eff.colors.glow).min(1.0)
    }

    fn show_line(&mut self, idx: usize, now: Instant, fade: bool) {
        let title_text: Vec<u16>;
        let ly = self.lyrics.clone();
        let line_text: &[u16] = if idx == TITLE {
            let Some(sn) = &self.snap else { return };
            let t = if sn.artist.is_empty() { sn.title.clone() } else { format!("{} – {}", sn.title, sn.artist) };
            title_text = t.encode_utf16().collect();
            &title_text
        } else {
            let Some(ly) = ly.as_ref() else { return };
            let Some(line) = ly.lines.get(idx) else { return };
            &line.utf16
        };
        let cfg = self.effective();
        let r = monitor_rect(&cfg);
        let changed = r != self.monitor.rect;
        if changed {
            self.monitor.rect = r;
            self.prev_center = None;
        }
        let (w, h, font, max_w) = window_size(&cfg, &r);
        match &mut self.overlay {
            Some(ov) => {
                if let Err(e) = ov.resize(w, h) {
                    log(&format!("resize failed: {e:?}"));
                    self.overlay = None;
                    return;
                }
            }
            None => match Overlay::new(self.win, w, h, self.cfg.gpu) {
                Ok(ov) => {
                    log("graphics up");
                    self.overlay = Some(ov);
                }
                Err(e) => {
                    log(&format!("graphics failed: {e:?}"));
                    return;
                }
            },
        }
        let energy = self.audio.energy();
        let scale_target = 1.0 + 0.15 * (energy * 2.0 - 1.0).clamp(-1.0, 1.0);
        let mut tint = self.tint();
        if idx == TITLE {
            tint = self.eff.title_color(tint);
        }
        let style = self.eff.text_style(tint);
        let Some(ov) = self.overlay.as_mut() else { return };
        let next = match (&ly, self.eff.next_line && idx != TITLE) {
            (Some(ly), true) => ly.lines.get(idx + 1).map(|l| l.utf16.clone()),
            _ => None,
        };
        let px = if idx == TITLE { font * 0.75 } else { font * scale_target };
        let s = match ov.sentence(line_text, &self.eff.font, self.eff.font_weight, px, max_w, &style, next.as_deref()) {
            Ok(s) => s,
            Err(e) => {
                log(&format!("layout failed: {e:?}"));
                return;
            }
        };
        let max_scale = 1.03;
        let center = match (self.keep_pos, self.prev_center, idx == TITLE, cfg.title_position.as_str()) {
            (_, _, true, "mitte") => ((r.left + r.right) as f32 / 2.0, (r.top + r.bottom) as f32 / 2.0),
            (_, _, true, "oben") => {
                let mh = (r.bottom - r.top) as f32;
                ((r.left + r.right) as f32 / 2.0, r.top as f32 + mh * (cfg.zones.margin + 0.04) + s.box_h / 2.0)
            }
            (true, Some(c), _, _) => c,
            _ => placement::choose(&r, s.box_w * max_scale, s.box_h * max_scale, self.prev_center, &cfg.zones, &mut self.rng),
        };
        self.keep_pos = false;
        self.prev_center = Some(center);
        if let Some(ov) = &self.overlay {
            ov.move_center(center.0 as i32, center.1 as i32);
        }
        let dur = self.fade_ms();
        let mut alpha = Anim::new(0.0);
        if fade {
            alpha.go(1.0, dur, now);
        } else {
            alpha = Anim::new(1.0);
        }
        let plan = self.plan_for(idx, now);
        let glow = self.glow_level();
        if let Some(ov) = self.overlay.as_mut() {
            if let Err(e) = ov.show(&s, &plan, glow, dur, fade) {
                log(&format!("show failed: {e:?}"));
            }
        }
        self.replan = false;
        self.shown = Some(Shown { idx, sentence: s, alpha, opacity: 1.0, playing: plan.playing });
        self.fast_next = false;
        self.idle_since = None;
        if let Some(ov) = &mut self.overlay {
            ov.set_visible(true);
        }
    }

    fn hide(&mut self) {
        self.shown = None;
        if let Some(ov) = &mut self.overlay {
            ov.clear();
            ov.set_visible(false);
        }
    }

    /// Advances the state machine. Animations run in DirectComposition; this only reacts to changes.
    /// Returns ms until the next wanted tick.
    fn tick(&mut self) -> Option<u32> {
        let now = Instant::now();
        let playing = self.snap.as_ref().map(|s| s.playing).unwrap_or(false);
        let t = self.lyric_time(now);

        // Which line (or the title card) should be on screen?
        let mut target: Option<usize> = None;
        let mut paused_alpha = 1.0;
        let hidden = self.state.hidden || self.profile().map(|p| p.hide).unwrap_or(false);
        if let (false, Some(ly), Some(t)) = (hidden, &self.lyrics, t) {
            if let Some(i) = ly.index_at(t, self.eff.lead_ms) {
                let l = &ly.lines[i];
                let hidden_by_gap = l.hide_at.map(|h| t >= h).unwrap_or(false);
                if !hidden_by_gap {
                    target = Some(i);
                }
            }
        }
        let title_on = self.eff.show_title && self.title_until.map(|u| now < u).unwrap_or(false);
        if !hidden && target.is_none() && title_on && self.snap.is_some() {
            target = Some(TITLE);
        }
        if !playing && !hidden {
            // Paused: keep the sentence dimmed, then let it go after 5 s.
            target = self.shown.as_ref().map(|sh| sh.idx);
            let since = self.paused_since.map(|p| now.duration_since(p).as_millis()).unwrap_or(0);
            paused_alpha = if since < 5000 { 0.45 } else { 0.0 };
        }

        let fade = self.fade_ms();
        let replan = std::mem::take(&mut self.replan);
        let shown_idx = self.shown.as_ref().map(|sh| sh.idx);
        match shown_idx {
            Some(idx) if Some(idx) == target => {
                // Pause/resume or a seek: rebuild the running animations at the current time.
                let was_playing = self.shown.as_ref().map(|sh| sh.playing).unwrap_or(playing);
                if (was_playing != playing || replan) && idx != TITLE {
                    let plan = self.plan_for(idx, now);
                    let glow = self.glow_level();
                    if let (Some(ov), Some(sh)) = (self.overlay.as_mut(), self.shown.as_mut()) {
                        sh.playing = playing;
                        let _ = ov.replan(&sh.sentence, &plan, glow);
                    }
                }
                let mut gone = false;
                if let Some(sh) = self.shown.as_mut() {
                    if (sh.opacity - paused_alpha).abs() > 1e-3 {
                        let ms = if playing { fade } else { 300.0 };
                        sh.opacity = paused_alpha;
                        sh.alpha.go(paused_alpha, ms, now);
                        if let Some(ov) = self.overlay.as_mut() {
                            let _ = ov.fade_to(paused_alpha, ms);
                        }
                    }
                    gone = paused_alpha == 0.0 && sh.alpha.done(now);
                }
                if gone {
                    self.hide();
                }
            }
            Some(_) => {
                let mut done = false;
                if let Some(sh) = self.shown.as_mut() {
                    if sh.opacity > 0.0 {
                        sh.opacity = 0.0;
                        sh.alpha.go(0.0, fade * 0.7, now);
                        if let Some(ov) = self.overlay.as_mut() {
                            let _ = ov.fade_to(0.0, fade * 0.7);
                        }
                    }
                    done = sh.alpha.done(now);
                }
                if done {
                    self.hide();
                    if let Some(ti) = target {
                        self.show_line(ti, now, true);
                    }
                }
            }
            None => {
                if let Some(ti) = target {
                    self.show_line(ti, now, true);
                }
            }
        }

        let Some(sh) = &self.shown else {
            if let Some(ov) = &mut self.overlay {
                ov.set_visible(false);
            }
            // Release the graphics device after a while without anything on screen.
            let idle = *self.idle_since.get_or_insert(now);
            if self.overlay.is_some() && now.duration_since(idle) > Duration::from_secs(20) {
                self.overlay = None;
                log("graphics released");
            }
            self.dirty = false;
            if (playing && self.lyrics.is_some() && !self.state.hidden) || title_on {
                return Some(100);
            }
            if self.overlay.is_some() {
                return Some(1000);
            }
            return None;
        };
        let fading = !sh.alpha.done(now);
        let remaining = if fading {
            (sh.alpha.dur - now.duration_since(sh.alpha.start).as_secs_f32() * 1000.0).max(1.0) as u32 + 1
        } else {
            100
        };

        // Beat: short scale kick and fresh glow, both played by DirectComposition.
        let lb = self.audio.last_beat_ms.load(Ordering::Relaxed);
        if lb != self.last_beat_seen {
            self.last_beat_seen = lb;
            let fresh = now_ms().saturating_sub(lb) < 150;
            if fresh && playing && self.eff.pulse_and_color && self.audio.bpm().is_some() && !fading {
                let glow = self.glow_level();
                if let Some(ov) = &self.overlay {
                    let _ = ov.pulse(0.03);
                    ov.set_glow(glow, Mode::from_name(&self.eff.style));
                }
            }
        }

        // Fullscreen games (e.g. Minecraft) push their own window to the top of the topmost band;
        // take the place back regularly while a sentence is visible.
        if now.duration_since(self.last_raise) >= Duration::from_millis(500) {
            self.last_raise = now;
            if let Some(ov) = &self.overlay {
                ov.raise();
            }
        }
        self.dirty = false;
        if playing || self.paused_since.is_some() || fading {
            Some(remaining.min(100))
        } else {
            None
        }
    }

    fn on_menu(&mut self, c: Cmd) -> bool {
        match c {
            Cmd::ToggleShow => {
                self.state.hidden = !self.state.hidden;
                config::save_state(&self.state);
            }
            Cmd::TogglePulse => {
                let mut c = self.cfg.clone();
                c.pulse_and_color = !c.pulse_and_color;
                self.apply_cfg(c);
                self.save_config();
                if let Some(st) = &mut self.settings {
                    st.sync(&self.cfg);
                }
            }
            Cmd::Earlier | Cmd::Later | Cmd::ResetOffset => {
                if !self.track_key.is_empty() {
                    let cur = self.offsets.get(&self.track_key).copied().unwrap_or(0);
                    let v = match c {
                        Cmd::Earlier => cur - 250,
                        Cmd::Later => cur + 250,
                        _ => 0,
                    };
                    if v == 0 {
                        self.offsets.remove(&self.track_key);
                    } else {
                        self.offsets.insert(self.track_key.clone(), v);
                    }
                    config::save_offsets(&self.offsets);
                    self.fast_next = true;
                    self.replan = true;
                }
            }
            Cmd::OpenSettings => match &self.settings {
                Some(st) => st.focus(),
                None => match settings::Settings::open(&self.cfg) {
                    Ok(st) => {
                        log("settings opened");
                        self.settings = Some(st);
                    }
                    Err(e) => log(&format!("settings failed: {e:?}")),
                },
            },
            Cmd::OpenLrc => tray::open_path(&config::lrc_dir()),
            Cmd::ToggleAutostart => tray::set_autostart(!tray::autostart_enabled()),
            Cmd::InstallUpdate => {
                if let Some(r) = self.update.clone() {
                    let _ = self.upd_tx.send(updater::Cmd::Install(r));
                }
            }
            Cmd::SyncSong => match (&self.sync_win, &self.snap) {
                (Some(w), _) => w.focus(),
                (None, Some(sn)) => match sync::SyncWindow::open(&sn.title, &sn.artist, self.plain.clone(), self.cfg.gpu) {
                    Ok(w) => {
                        log("sync window opened");
                        self.sync_win = Some(w);
                    }
                    Err(e) => log(&format!("sync window failed: {e:?}")),
                },
                _ => {}
            },
            Cmd::Quit => return false,
        }
        self.dirty = true;
        self.update_audio_gate();
        self.sync_menu();
        true
    }
}

fn main() {
    START.get_or_init(Instant::now);
    // Elevated helper mode (started by the settings window): change the NVIDIA profile and exit.
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--nvidia-fix") {
        let on = args.get(i + 1).map(|v| v == "on").unwrap_or(true);
        let code = match nvidia::set(on) {
            nvidia::SetResult::Done => 0,
            nvidia::SetResult::NeedsAdmin => 2,
            nvidia::SetResult::Failed(e) => e.abs(),
        };
        std::process::exit(code);
    }
    unsafe {
        let _ = CreateMutexW(None, true, w!("Local\\Lyrica.SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Already running: starting Lyrica again opens its settings.
            if let Ok(h) = FindWindowW(w!("LyricaTray"), None) {
                let _ = PostMessageW(Some(h), tray::WM_APP_OPEN_SETTINGS, WPARAM(0), LPARAM(0));
            }
            return;
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    config::ensure_dirs();
    init_log();
    log("start");
    let cfg = config::load();

    let tray = match Tray::new() {
        Ok(t) => t,
        Err(e) => {
            log(&format!("tray failed: {e:?}"));
            return;
        }
    };
    MSG_HWND.store(tray.hwnd.0 as isize, Ordering::Relaxed);

    let r = monitor_rect(&cfg);
    let win = match overlay::create_window() {
        Ok(h) => h,
        Err(e) => {
            log(&format!("window failed: {e:?}"));
            return;
        }
    };

    // Media watcher
    let players = Arc::new(Mutex::new(cfg.players.clone()));
    let (media_tx, media_rx) = channel();
    {
        let p = players.clone();
        std::thread::Builder::new()
            .name("media".into())
            .spawn(move || {
                if std::env::var("LYRICA_DEMO").is_ok() {
                    media::demo(media_tx, || post(tray::WM_APP_WAKE))
                } else {
                    media::run(media_tx, || post(tray::WM_APP_WAKE), p)
                }
            })
            .ok();
    }

    // Lyrics fetcher
    let (lyr_tx, lyr_req_rx) = channel::<lyrics::Request>();
    let (lyr_res_tx, lyr_rx) = channel();
    std::thread::Builder::new()
        .name("lyrics".into())
        .spawn(move || {
            unsafe {
                let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
            }
            while let Ok(mut req) = lyr_req_rx.recv() {
                while let Ok(newer) = lyr_req_rx.try_recv() {
                    req = newer;
                }
                let res = lyrics::lookup(&req);
                if lyr_res_tx.send((req.key.clone(), res)).is_err() {
                    return;
                }
                post(tray::WM_APP_WAKE);
            }
        })
        .ok();

    // Updates (GitHub Releases)
    let (upd_tx, upd_cmd_rx) = channel::<updater::Cmd>();
    let (upd_msg_tx, upd_rx) = channel::<updater::Msg>();
    let upd_auto = Arc::new(std::sync::atomic::AtomicBool::new(cfg.auto_update));
    {
        let a = upd_auto.clone();
        std::thread::Builder::new()
            .name("updater".into())
            .spawn(move || updater::run(upd_cmd_rx, upd_msg_tx, a, || post(tray::WM_APP_WAKE)))
            .ok();
    }

    // Loudness analysis
    let audio = Arc::new(audio::Shared::default());
    let audio_thread = {
        let a = audio.clone();
        std::thread::Builder::new().name("audio".into()).spawn(move || audio::run(a)).unwrap().thread().clone()
    };

    spawn_config_watcher();
    let hook = unsafe {
        SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(foreground_hook), 0, 0, WINEVENT_OUTOFCONTEXT)
    };

    let mut app = App {
        state: config::load_state(),
        offsets: config::load_offsets(),
        cfg,
        win,
        overlay: None,
        idle_since: None,
        tray,
        audio,
        audio_thread,
        players,
        media_rx,
        lyr_tx,
        lyr_rx,
        plain: Vec::new(),
        snap: None,
        track_key: String::new(),
        lyrics: None,
        shown: None,
        monitor: Monitor { rect: r },
        rng: placement::Rng::seeded(),
        prev_center: None,
        paused_since: None,
        fast_next: false,
        dirty: false,
        settings: None,
        save_due: None,
        keep_pos: false,
        fg: foreground_app().unwrap_or_default(),
        last_raise: Instant::now(),
        zone_editor: None,
        sync_win: None,
        upd_tx,
        upd_rx,
        upd_auto,
        update: None,
        update_status: String::new(),
        quit: false,
        auto_offset: 0,
        auto_last: Instant::now(),
        eff: Config::default(),
        replan: false,
        saved_text: String::new(),
        last_beat_seen: 0,
        title_until: None,
    };
    app.refresh_eff();
    app.sync_menu();
    if std::env::args().any(|a| a == "--settings") {
        tray::EVENTS.with(|q| q.borrow_mut().push_back(UiEvent::Menu(Cmd::OpenSettings)));
        post(tray::WM_APP_WAKE);
    }
    if !app.state.promoted {
        std::thread::spawn(|| {
            for _ in 0..40 {
                std::thread::sleep(Duration::from_millis(500));
                if tray::promote_icon() {
                    post(tray::WM_APP_PROMOTED);
                    return;
                }
            }
        });
    }

    let timer = unsafe {
        CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
            .or_else(|_| CreateWaitableTimerExW(None, None, 0, TIMER_ALL_ACCESS.0))
            .expect("timer")
    };

    let mut next: Option<u32> = None;
    'outer: loop {
        unsafe {
            if let Some(ms) = next {
                let due = -(ms as i64) * 10_000;
                let _ = SetWaitableTimer(timer, &due, 0, None, None, false);
                MsgWaitForMultipleObjectsEx(Some(&[timer]), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            } else {
                let _ = CancelWaitableTimer(timer);
                MsgWaitForMultipleObjectsEx(None, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            }
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'outer;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let events: Vec<UiEvent> = tray::EVENTS.with(|q| q.borrow_mut().drain(..).collect());
        for ev in events {
            match ev {
                UiEvent::Wake => {}
                UiEvent::Foreground => {
                    if let Some(o) = &app.overlay {
                        o.raise();
                    }
                    app.on_foreground();
                }
                UiEvent::ConfigChanged => app.reload_config(),
                UiEvent::TrayRecreate => app.tray.add(),
                UiEvent::Promoted => {
                    log("tray icon promoted");
                    app.state.promoted = true;
                    config::save_state(&app.state);
                }
                UiEvent::Menu(c) => {
                    if !app.on_menu(c) {
                        break 'outer;
                    }
                }
            }
        }
        while let Ok(media::Event::Snapshot(s)) = app.media_rx.try_recv() {
            app.on_snapshot(s);
        }
        while let Ok(m) = app.upd_rx.try_recv() {
            match m {
                updater::Msg::Checked(Some(r)) => {
                    if app.update.as_ref().map(|u| u.version != r.version).unwrap_or(true) {
                        app.tray.balloon("Lyrica-Update", &format!("Version {} ist da. Rechtsklick aufs Symbol → Update installieren.", r.version));
                    }
                    app.update_status = format!("{} verfügbar", r.version);
                    app.update = Some(r);
                }
                updater::Msg::Checked(None) => app.update_status = "Aktuell".into(),
                updater::Msg::Status(s) => app.update_status = s,
                updater::Msg::Started => app.quit = true,
            }
            app.sync_menu();
        }
        if app.quit {
            log("quit for update");
            break 'outer;
        }
        if let Some(st) = &mut app.settings {
            st.set_update_info(&app.update_status, app.update.as_ref().map(|r| r.version.as_str()));
        }
        while let Ok((key, res)) = app.lyr_rx.try_recv() {
            if key == app.track_key {
                app.plain = res.plain;
                app.sync_menu();
                // Test hook: LYRICA_TEST_SYNC opens the sync window once lyrics are known.
                if std::env::var("LYRICA_TEST_SYNC").is_ok() && app.sync_win.is_none() && !app.plain.is_empty() {
                    tray::EVENTS.with(|q| q.borrow_mut().push_back(UiEvent::Menu(Cmd::SyncSong)));
                    post(tray::WM_APP_WAKE);
                }
                let ly = res.lyrics;
                log(&format!("lyrics ready: {} lines", ly.as_ref().map(|l| l.lines.len()).unwrap_or(0)));
                app.lyrics = ly.map(Arc::new);
                app.fast_next = true;
                app.dirty = true;
                app.update_audio_gate();
            }
        }
        // Settings window: input, live preview, debounced save.
        let now = Instant::now();
        let mut close_settings = false;
        let mut open_editor: Option<config::Zones> = None;
        let mut open_sync = false;
        if let Some(st) = &mut app.settings {
            match st.frame(now) {
                settings::Out::Changed(c) => {
                    app.apply_cfg(c);
                    app.save_due = Some(now + Duration::from_millis(250));
                }
                settings::Out::Closed => close_settings = true,
                settings::Out::EditAreas(z) => open_editor = Some(z),
                settings::Out::SyncSong => open_sync = true,
                settings::Out::CheckUpdate => {
                    let _ = app.upd_tx.send(updater::Cmd::Check);
                }
                settings::Out::InstallUpdate => {
                    if let Some(r) = app.update.clone() {
                        let _ = app.upd_tx.send(updater::Cmd::Install(r));
                    }
                }
                settings::Out::Nothing => {}
            }
        }
        if open_sync {
            app.on_menu(Cmd::SyncSong);
        }
        if let (Some(z), true) = (open_editor, app.zone_editor.is_none()) {
            match zone_editor::ZoneEditor::open(&z, app.cfg.gpu) {
                Ok(ed) => {
                    log("zone editor opened");
                    app.zone_editor = Some(ed);
                }
                Err(e) => log(&format!("zone editor failed: {e:?}")),
            }
        }
        let gpu = app.cfg.gpu;
        let mut close_editor = false;
        if let Some(ed) = &mut app.zone_editor {
            match ed.frame(gpu) {
                zone_editor::Out::Changed(areas) => {
                    // The settings window knows whether the general settings or a program is being edited.
                    if let Some(st) = &mut app.settings {
                        st.set_areas(areas);
                    } else {
                        let mut c = app.cfg.clone();
                        c.zones.areas = areas;
                        app.apply_cfg(c.sanitize());
                        app.save_due = Some(now + Duration::from_millis(250));
                    }
                }
                zone_editor::Out::Closed => close_editor = true,
                zone_editor::Out::Nothing => {}
            }
        }
        if close_editor {
            log("zone editor closed");
            app.zone_editor = None;
            if app.save_due.is_some() {
                app.save_due = Some(now);
            }
            if let Some(st) = &app.settings {
                st.focus();
            }
        }
        if close_settings {
            log("settings closed");
            app.settings = None;
            if app.save_due.is_some() {
                app.save_due = Some(now);
            }
        }
        if app.save_due.map(|t| now >= t).unwrap_or(false) {
            app.save_due = None;
            app.save_config();
        }
        app.auto_sync_step(now);
        next = app.tick();
        // Sync window: taps use the raw song position.
        let pos = app.media_pos(now);
        let mut close_sync = false;
        if let Some(sw) = &mut app.sync_win {
            match sw.frame(pos) {
                sync::Out::Save(lrc) => {
                    app.save_synced(&lrc);
                    close_sync = true;
                }
                sync::Out::Closed => close_sync = true,
                sync::Out::Nothing => {}
            }
        }
        if close_sync {
            app.sync_win = None;
            log("sync window closed");
        }
        if app.settings.is_some() || app.zone_editor.is_some() || app.sync_win.is_some() {
            next = Some(next.map(|n| n.min(16)).unwrap_or(16));
        } else if let Some(t) = app.save_due {
            let ms = t.saturating_duration_since(now).as_millis() as u32 + 1;
            next = Some(next.map(|n| n.min(ms)).unwrap_or(ms));
        }
    }
    unsafe {
        let _ = UnhookWinEvent(hook);
    }
    log("quit");
}
