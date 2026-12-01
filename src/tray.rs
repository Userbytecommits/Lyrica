//! Hidden message window, tray icon, context menu and autostart.

use std::cell::RefCell;
use std::collections::VecDeque;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_APP_WAKE: u32 = WM_APP + 1;
pub const WM_APP_TRAY: u32 = WM_APP + 2;
pub const WM_APP_FOREGROUND: u32 = WM_APP + 3;
pub const WM_APP_CONFIG: u32 = WM_APP + 4;
pub const WM_APP_PROMOTED: u32 = WM_APP + 5;
/// Sent by a second Lyrica start: open the settings window.
pub const WM_APP_OPEN_SETTINGS: u32 = WM_APP + 6;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cmd {
    ToggleShow = 10,
    TogglePulse,
    Earlier,
    Later,
    ResetOffset,
    OpenSettings,
    OpenLrc,
    ToggleAutostart,
    Quit,
    SyncSong,
    InstallUpdate,
}

#[derive(Debug)]
pub enum UiEvent {
    Wake,
    Foreground,
    ConfigChanged,
    Menu(Cmd),
    TrayRecreate,
    Promoted,
}

thread_local! {
    pub static EVENTS: RefCell<VecDeque<UiEvent>> = RefCell::new(VecDeque::new());
    static MENU_STATE: RefCell<MenuState> = RefCell::new(MenuState::default());
}

#[derive(Default, Clone)]
pub struct MenuState {
    pub shown: bool,
    pub pulse: bool,
    pub autostart: bool,
    pub offset_ms: i64,
    pub has_track: bool,
    /// Lyrics text known for the current song (timed or plain), so it can be synced by hand.
    pub can_sync: bool,
    /// Newer version available on GitHub.
    pub update: Option<String>,
}

pub fn set_menu_state(s: MenuState) {
    MENU_STATE.with(|m| *m.borrow_mut() = s);
}

fn push(e: UiEvent) {
    EVENTS.with(|q| q.borrow_mut().push_back(e));
}

static mut TASKBAR_CREATED: u32 = 0;

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_APP_WAKE => {
            push(UiEvent::Wake);
            LRESULT(0)
        }
        WM_APP_FOREGROUND => {
            push(UiEvent::Foreground);
            LRESULT(0)
        }
        WM_APP_CONFIG => {
            push(UiEvent::ConfigChanged);
            LRESULT(0)
        }
        WM_APP_OPEN_SETTINGS => {
            push(UiEvent::Menu(Cmd::OpenSettings));
            LRESULT(0)
        }
        WM_APP_PROMOTED => {
            push(UiEvent::Promoted);
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let ev = (lp.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP {
                push(UiEvent::Menu(Cmd::OpenSettings));
            } else if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                if let Some(cmd) = show_menu(hwnd) {
                    push(UiEvent::Menu(cmd));
                }
            }
            LRESULT(0)
        }
        _ if msg == TASKBAR_CREATED && msg != 0 => {
            push(UiEvent::TrayRecreate);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn fmt_offset(ms: i64) -> String {
    let s = format!("{:+.2}", ms as f64 / 1000.0).replace('.', ",");
    format!("{s} s")
}

unsafe fn show_menu(hwnd: HWND) -> Option<Cmd> {
    let st = MENU_STATE.with(|m| m.borrow().clone());
    let menu = CreatePopupMenu().ok()?;
    let check = |b: bool| if b { MF_CHECKED } else { MF_UNCHECKED };
    let add = |flags: MENU_ITEM_FLAGS, id: Cmd, text: &str| {
        let t = wide(text);
        let _ = AppendMenuW(menu, flags, id as usize, PCWSTR(t.as_ptr()));
    };
    if let Some(v) = &st.update {
        add(MF_STRING, Cmd::InstallUpdate, &format!("Update auf {v} installieren"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    }
    add(MF_STRING | check(st.shown), Cmd::ToggleShow, "Lyrics anzeigen");
    add(MF_STRING | check(st.pulse), Cmd::TogglePulse, "Pulsieren und Farbe");
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let gray = if st.has_track { MF_STRING } else { MF_STRING | MF_GRAYED };
    add(gray, Cmd::Earlier, "Timing früher (−0,25 s)");
    add(gray, Cmd::Later, "Timing später (+0,25 s)");
    add(
        if st.has_track && st.offset_ms != 0 { MF_STRING } else { MF_STRING | MF_GRAYED },
        Cmd::ResetOffset,
        &format!("Timing zurücksetzen ({})", fmt_offset(st.offset_ms)),
    );
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    add(MF_STRING | MF_DEFAULT, Cmd::OpenSettings, "Einstellungen …");
    add(if st.can_sync { MF_STRING } else { MF_STRING | MF_GRAYED }, Cmd::SyncSong, "Song synchronisieren …");
    add(MF_STRING, Cmd::OpenLrc, "LRC-Ordner öffnen");
    add(MF_STRING | check(st.autostart), Cmd::ToggleAutostart, "Mit Windows starten");
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    add(MF_STRING, Cmd::Quit, "Beenden");

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, Some(0), hwnd, None);
    let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
    let all = [
        Cmd::ToggleShow,
        Cmd::TogglePulse,
        Cmd::Earlier,
        Cmd::Later,
        Cmd::ResetOffset,
        Cmd::OpenSettings,
        Cmd::OpenLrc,
        Cmd::ToggleAutostart,
        Cmd::SyncSong,
        Cmd::InstallUpdate,
        Cmd::Quit,
    ];
    all.into_iter().find(|c| *c as i32 == id.0)
}

/// 32×32 icon: amber square with three dark "text lines" (lyrics), slightly rounded.
pub unsafe fn make_icon() -> HICON {
    const S: i32 = 32;
    let mut px = vec![0u32; (S * S) as usize];
    // Rounded-square coverage with 1 px anti-aliasing.
    let cover = |x: f32, y: f32| -> f32 {
        let r = 5.0f32;
        let (cx, cy) = (x.clamp(1.0 + r, 31.0 - r), y.clamp(1.0 + r, 31.0 - r));
        let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
        (r + 0.5 - d).clamp(0.0, 1.0) * if (1.0..=31.0).contains(&x) && (1.0..=31.0).contains(&y) { 1.0 } else { 0.0 }
    };
    let bars = [(8.0f32, 24.0f32, 9.0f32), (8.0, 20.0, 15.0), (8.0, 15.0, 21.0)]; // (x0, x1, y)
    for y in 0..S {
        for x in 0..S {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let a = cover(fx, fy);
            let mut ink = 0.0f32;
            for (x0, x1, by) in bars {
                let inside_x = (fx - x0 + 0.5).clamp(0.0, 1.0) * (x1 - fx + 0.5).clamp(0.0, 1.0);
                let inside_y = (1.75 - (fy - by).abs()).clamp(0.0, 1.0);
                ink = ink.max(inside_x * inside_y);
            }
            let (br, bg, bb) = (229.0, 161.0, 58.0); // #E5A13A
            let (ir, ig, ib) = (26.0, 23.0, 20.0); // #1A1714
            let r = br + (ir - br) * ink;
            let g = bg + (ig - bg) * ink;
            let b = bb + (ib - bb) * ink;
            px[(y * S + x) as usize] = (((a * 255.0) as u32) << 24) | (((r * a) as u32) << 16) | (((g * a) as u32) << 8) | ((b * a) as u32);
        }
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: S,
            biHeight: -S,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let hdc = GetDC(None);
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let color = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap_or_default();
    ReleaseDC(None, hdc);
    if !bits.is_null() {
        std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u32, px.len());
    }
    let mask_bits = vec![0u8; (S * S / 8) as usize];
    let mask = CreateBitmap(S, S, 1, 1, Some(mask_bits.as_ptr() as *const _));
    let info = ICONINFO { fIcon: TRUE, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
    let icon = CreateIconIndirect(&info).unwrap_or_default();
    let _ = DeleteObject(color.into());
    let _ = DeleteObject(mask.into());
    icon
}

pub struct Tray {
    pub hwnd: HWND,
    icon: HICON,
}

impl Tray {
    pub fn new() -> windows::core::Result<Self> {
        unsafe {
            TASKBAR_CREATED = RegisterWindowMessageW(w!("TaskbarCreated"));
            let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: hinst,
                lpszClassName: w!("LyricaTray"),
                ..Default::default()
            };
            RegisterClassExW(&class);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("LyricaTray"),
                w!("Lyrica"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinst),
                None,
            )?;
            let t = Tray { hwnd, icon: make_icon() };
            t.add();
            Ok(t)
        }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        for (i, c) in "Lyrica".encode_utf16().enumerate() {
            nid.szTip[i] = c;
        }
        nid
    }

    pub fn add(&self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &self.data());
        }
    }

    /// Windows notification from the tray icon.
    pub fn balloon(&self, title: &str, text: &str) {
        let mut nid = self.data();
        nid.uFlags = NIF_INFO;
        for (i, c) in title.encode_utf16().take(63).enumerate() {
            nid.szInfoTitle[i] = c;
        }
        for (i, c) in text.encode_utf16().take(255).enumerate() {
            nid.szInfo[i] = c;
        }
        nid.dwInfoFlags = NIIF_INFO;
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
        }
    }
}

pub fn open_path(p: &std::path::Path) {
    unsafe {
        let h = HSTRING::from(p.as_os_str());
        ShellExecuteW(None, w!("open"), &h, None, None, SW_SHOWNORMAL);
    }
}

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

pub fn autostart_enabled() -> bool {
    unsafe {
        let mut size = 0u32;
        RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, w!("Lyrica"), RRF_RT_REG_SZ, None, None, Some(&mut size)).is_ok()
    }
}

pub fn set_autostart(on: bool) {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, Some(0), KEY_SET_VALUE, &mut key).is_err() {
            return;
        }
        if on {
            if let Ok(exe) = std::env::current_exe() {
                let v = wide(&format!("\"{}\"", exe.display()));
                let bytes = std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2);
                let _ = RegSetValueExW(key, w!("Lyrica"), Some(0), REG_SZ, Some(bytes));
            }
        } else {
            let _ = RegDeleteValueW(key, w!("Lyrica"));
        }
        let _ = RegCloseKey(key);
    }
}

/// Windows 11 keeps per-app tray visibility in `HKCU\Control Panel\NotifyIconSettings\<id>\IsPromoted`.
/// Explorer creates the entry shortly after the icon is first added; returns true once it was set.
pub fn promote_icon() -> bool {
    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, w!("Control Panel\\NotifyIconSettings"), Some(0), KEY_READ | KEY_SET_VALUE, &mut root).is_err() {
            return false;
        }
        let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
        let mut found = false;
        let mut i = 0u32;
        loop {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(root, i, Some(windows::core::PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None).is_err() {
                break;
            }
            i += 1;
            let sub = PCWSTR(name.as_ptr());
            let mut buf = [0u16; 1024];
            let mut size = (buf.len() * 2) as u32;
            if RegGetValueW(root, sub, w!("ExecutablePath"), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut size)).is_err() {
                continue;
            }
            let n = (size as usize / 2).saturating_sub(1).min(buf.len());
            let path = String::from_utf16_lossy(&buf[..n]).to_lowercase();
            if path == exe || (exe.is_empty() && path.ends_with("\\lyrica.exe")) {
                let one: u32 = 1;
                let _ = RegSetKeyValueW(root, sub, w!("IsPromoted"), REG_DWORD.0, Some(&one as *const u32 as *const _), 4);
                found = true;
            }
        }
        let _ = RegCloseKey(root);
        found
    }
}
