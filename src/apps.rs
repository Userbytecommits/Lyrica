//! Running programs for the profile picker: apps that output audio (like the volume mixer)
//! and apps with a normal visible window (like the taskbar).

use windows::core::Interface;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Debug)]
pub struct AppEntry {
    /// Name stored in the profile (`app = …`).
    pub key: String,
    /// Window title (for recognising the app in the list).
    pub title: String,
    /// The program currently has an audio session.
    pub audio: bool,
}

/// Process name without `.exe`, lower case.
pub fn process_name(pid: u32) -> String {
    unsafe {
        let Ok(ph) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let mut name = String::new();
        if QueryFullProcessImageNameW(ph, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len).is_ok() {
            let path = String::from_utf16_lossy(&buf[..len as usize]);
            name = std::path::Path::new(&path).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        }
        let _ = CloseHandle(ph);
        name
    }
}

/// Profile key: Java games (Minecraft) are named by the first word of their window title.
pub fn key_for(proc_name: &str, title: &str) -> String {
    if proc_name == "java" || proc_name == "javaw" {
        if let Some(w) = title.split_whitespace().next() {
            return w.to_lowercase();
        }
    }
    proc_name.to_string()
}

const SKIP: &[&str] = &[
    "",
    "lyrica",
    "explorer",
    "applicationframehost",
    "textinputhost",
    "shellexperiencehost",
    "startmenuexperiencehost",
    "searchhost",
    "searchapp",
    "lockapp",
    "systemsettings",
    "audiodg",
    "svchost",
    "dwm",
    "csrss",
];

fn window_title(h: HWND) -> String {
    unsafe {
        let mut tb = [0u16; 256];
        let n = GetWindowTextW(h, &mut tb);
        String::from_utf16_lossy(&tb[..n.max(0) as usize])
    }
}

unsafe extern "system" fn enum_cb(h: HWND, lp: LPARAM) -> windows::core::BOOL {
    let out = &mut *(lp.0 as *mut Vec<(u32, String)>);
    if !IsWindowVisible(h).as_bool() || GetWindow(h, GW_OWNER).map(|o| !o.0.is_null()).unwrap_or(false) {
        return windows::core::BOOL(1);
    }
    let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
    if ex & WS_EX_TOOLWINDOW.0 != 0 {
        return windows::core::BOOL(1);
    }
    let mut cloaked = 0u32;
    let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
    if cloaked != 0 {
        return windows::core::BOOL(1);
    }
    let title = window_title(h);
    if title.trim().is_empty() {
        return windows::core::BOOL(1);
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(h, Some(&mut pid));
    out.push((pid, title));
    windows::core::BOOL(1)
}

fn audio_pids() -> Vec<u32> {
    unsafe {
        let mut pids = Vec::new();
        let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return pids };
        let Ok(dev) = en.GetDefaultAudioEndpoint(eRender, eConsole) else { return pids };
        let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { return pids };
        let Ok(list) = mgr.GetSessionEnumerator() else { return pids };
        let n = list.GetCount().unwrap_or(0);
        for i in 0..n {
            let Ok(ctl) = list.GetSession(i) else { continue };
            let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
            if let Ok(pid) = ctl2.GetProcessId() {
                if pid != 0 && !pids.contains(&pid) {
                    pids.push(pid);
                }
            }
        }
        pids
    }
}

/// Programs to offer, audio sources first, then by name. Lyrica and shell processes are left out.
pub fn running_apps() -> Vec<AppEntry> {
    let mut wins: Vec<(u32, String)> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut wins as *mut _ as isize));
    }
    let audio = audio_pids();
    let me = unsafe { GetCurrentProcessId() };
    let mut out: Vec<AppEntry> = Vec::new();
    let mut add = |pid: u32, title: String, is_audio: bool| {
        if pid == me {
            return;
        }
        let name = process_name(pid);
        if SKIP.contains(&name.as_str()) {
            return;
        }
        let key = key_for(&name, &title);
        if let Some(e) = out.iter_mut().find(|e| e.key == key) {
            e.audio |= is_audio;
            if e.title.is_empty() {
                e.title = title;
            }
        } else {
            out.push(AppEntry { key, title, audio: is_audio });
        }
    };
    for (pid, title) in &wins {
        add(*pid, title.clone(), audio.contains(pid));
    }
    for pid in &audio {
        add(*pid, String::new(), true);
    }
    out.sort_by(|a, b| b.audio.cmp(&a.audio).then(a.key.cmp(&b.key)));
    out
}
