//! Small settings window: custom-drawn (Direct2D) dark UI with a live preview that uses the
//! same renderer as the overlay. Exists only while open.

use crate::config::{self, Config, Profile, ProfileSettings};
use crate::gfx::{color, Frame, Gfx, Sentence};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::time::Instant;
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Vector2};

const MOUSE_LEAVE: u32 = 0x02A3; // WM_MOUSELEAVE
const W: f32 = 440.0;
const H: f32 = 700.0;

// Warm charcoal, off-white, one amber accent; hairlines instead of filled cards.
const BG: u32 = 0x1A1917;
const CARD: u32 = 0x22211E;
const CARD_HI: u32 = 0x2C2A26;
const LINE: u32 = 0x3A3833;
const TEXT: u32 = 0xECE8E1;
const MUTED: u32 = 0x8E8A82;
const ACCENT: u32 = 0xE5A13A;
/// Text on the accent colour.
const INK: u32 = 0x1A1714;
const DANGER: u32 = 0xD9534F;

const FONTS: &[&str] = &[
    "Segoe UI Variable Display",
    "Segoe UI",
    "Bahnschrift",
    "Arial",
    "Verdana",
    "Georgia",
    "Trebuchet MS",
    "Comic Sans MS",
    "Consolas",
];

const SCHEMES: &[(&str, &str)] = &[
    ("#DCEBFF", "#FFEACC"),
    ("#7CF7FF", "#FF6BD6"),
    ("#FFD3A5", "#FF7A7A"),
    ("#C8F7C5", "#F7E8A4"),
    ("#FFFFFF", "#FFFFFF"),
];

const PICK_ROWS: usize = 7;

/// Media-session app id fragments per player group (lower case).
const PLAYER_GROUPS: &[(&str, &[&str])] = &[
    ("Spotify", &["spotify"]),
    ("Browser", &["chrome", "msedge", "firefox", "308046b0af4a39cb", "opera", "brave", "vivaldi"]),
    ("Weitere", &["vlc", "applemusic", "itunes", "tidal", "deezer", "foobar2000", "musicbee", "aimp", "zunemusic", "amazonmusic", "youtube-music"]),
];
const TABS: &[&str] = &["Text", "Farben", "Effekte", "Position", "Apps", "System"];
/// While a program is being edited the System tab (global only) is left out.
const TABS_EDIT: &[&str] = &["Text", "Farben", "Effekte", "Position", "Apps"];
const SAMPLE: &str = "So sieht dein Text aus";
const SAMPLE_NEXT: &str = "und so die nächste Zeile";

enum Ev {
    Move(f32, f32),
    Down,
    Up,
    Leave,
    Close,
    Paint,
    Dpi(u32, RECT),
    Wheel(i16),
}

thread_local! {
    static EVENTS: RefCell<VecDeque<Ev>> = RefCell::new(VecDeque::new());
    static HAND: Cell<bool> = const { Cell::new(false) };
}

fn push(e: Ev) {
    EVENTS.with(|q| q.borrow_mut().push_back(e));
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let x = (lp.0 & 0xFFFF) as i16 as f32;
    let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f32;
    match msg {
        WM_MOUSEMOVE => {
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut t);
            push(Ev::Move(x, y));
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            SetCapture(hwnd);
            push(Ev::Move(x, y));
            push(Ev::Down);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            push(Ev::Move(x, y));
            push(Ev::Up);
            LRESULT(0)
        }
        MOUSE_LEAVE => {
            push(Ev::Leave);
            LRESULT(0)
        }
        WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
            let id = if HAND.with(|h| h.get()) { IDC_HAND } else { IDC_ARROW };
            if let Ok(c) = LoadCursorW(None, id) {
                SetCursor(Some(c));
            }
            LRESULT(1)
        }
        WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 => {
            push(Ev::Close);
            LRESULT(0)
        }
        WM_CLOSE => {
            push(Ev::Close);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(hwnd, &mut ps);
            let _ = EndPaint(hwnd, &ps);
            push(Ev::Paint);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEWHEEL => {
            push(Ev::Wheel(((wp.0 >> 16) & 0xFFFF) as u16 as i16));
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let r = *(lp.0 as *const RECT);
            push(Ev::Dpi((wp.0 & 0xFFFF) as u32, r));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[derive(Clone, Copy, Default)]
struct R {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl R {
    fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        R { x, y, w, h }
    }
    fn has(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.x + self.w && p.1 >= self.y && p.1 < self.y + self.h
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}

/// Colours that can be edited in the picker.
#[derive(Clone, Copy, PartialEq, Debug)]
enum CField {
    Calm,
    Energetic,
    Plain,
    Upcoming,
    Outline,
    Shadow,
    Next,
    Title,
}

impl CField {
    fn name(self) -> &'static str {
        match self {
            CField::Calm => "Ruhig",
            CField::Energetic => "Energisch",
            CField::Plain => "Gesungener Text",
            CField::Upcoming => "Kommender Text",
            CField::Outline => "Kontur",
            CField::Shadow => "Schatten",
            CField::Next => "Nächste Zeile",
            CField::Title => "Titel",
        }
    }
    /// May be left on "automatic" (follows another colour).
    fn optional(self) -> bool {
        matches!(self, CField::Upcoming | CField::Next | CField::Title)
    }
    fn get(self, c: &Config) -> String {
        let k = &c.colors;
        match self {
            CField::Calm => k.calm.clone(),
            CField::Energetic => k.energetic.clone(),
            CField::Plain => k.plain.clone(),
            CField::Upcoming => k.upcoming.clone(),
            CField::Outline => k.outline.clone(),
            CField::Shadow => k.shadow.clone(),
            CField::Next => k.next.clone(),
            CField::Title => k.title.clone(),
        }
    }
    fn set(self, c: &mut Config, v: String) {
        let k = &mut c.colors;
        match self {
            CField::Calm => k.calm = v,
            CField::Energetic => k.energetic = v,
            CField::Plain => k.plain = v,
            CField::Upcoming => k.upcoming = v,
            CField::Outline => k.outline = v,
            CField::Shadow => k.shadow = v,
            CField::Next => k.next = v,
            CField::Title => k.title = v,
        }
    }
    /// Colour actually used (automatic ones resolved).
    fn effective(self, c: &Config) -> [f32; 3] {
        let sung = c.sung_color(0.0);
        let st = c.text_style(sung);
        match self {
            CField::Upcoming => st.upcoming,
            CField::Next => [st.next_rgba[0], st.next_rgba[1], st.next_rgba[2]],
            CField::Title => c.title_color(sung),
            _ => config::parse_color(&self.get(c), [1.0; 3]),
        }
    }
}

fn rgb_to_hsv(c: [f32; 3]) -> [f32; 3] {
    let (r, g, b) = (c[0], c[1], c[2]);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d < 1e-6 {
        0.0
    } else if max == r {
        ((g - b) / d).rem_euclid(6.0) / 6.0
    } else if max == g {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    let s = if max < 1e-6 { 0.0 } else { d / max };
    [h, s, max]
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    let h6 = (h.rem_euclid(1.0)) * 6.0;
    let i = h6.floor() as i32;
    let f = h6 - i as f32;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    match i % 6 {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

fn to_hex(c: [f32; 3]) -> String {
    let b = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u32;
    format!("#{:02X}{:02X}{:02X}", b(c[0]), b(c[1]), b(c[2]))
}

const QUICK_COLORS: &[&str] = &[
    "#FFFFFF", "#DCEBFF", "#FFEACC", "#7CF7FF", "#FF6BD6", "#FFD3A5",
    "#FF7A7A", "#C8F7C5", "#F7E8A4", "#B79CFF", "#9AA0AB", "#000000",
];

pub enum Out {
    Nothing,
    Changed(Config),
    Closed,
    /// Open the full-screen editor for blocked areas (of the general settings or the edited program).
    EditAreas(config::Zones),
    /// Open the window to sync the current song by hand.
    SyncSong,
    CheckUpdate,
    InstallUpdate,
}

pub struct Settings {
    hwnd: HWND,
    gfx: Gfx,
    swap: IDXGISwapChain1,
    target: Option<ID2D1Bitmap1>,
    pw: u32,
    ph: u32,
    k: f32,
    brush: ID2D1SolidColorBrush,
    checker: ID2D1BitmapBrush,
    /// Colour picker gradients: white→clear (saturation), clear→black (value), hue rainbow.
    pick_white: ID2D1LinearGradientBrush,
    pick_black: ID2D1LinearGradientBrush,
    pick_hue: ID2D1LinearGradientBrush,
    /// Open colour picker: which colour and its HSV while editing.
    color_edit: Option<(CField, [f32; 3])>,
    f_label: IDWriteTextFormat,
    f_value: IDWriteTextFormat,
    f_center: IDWriteTextFormat,
    f_bold: IDWriteTextFormat,
    font_fmt: Option<(String, u32, IDWriteTextFormat)>,
    cfg: Config,
    tab: usize,
    mouse: (f32, f32),
    down: bool,
    pressed: bool,
    released: bool,
    active: Option<u32>,
    hand: bool,
    changed: bool,
    preview: Option<(String, Sentence)>,
    cycle_start: Instant,
    cycle: u64,
    mon_h: f32,
    monitors: u32,
    autostart: bool,
    reset_armed: Option<Instant>,
    spot: (f32, f32),
    rng: crate::placement::Rng,
    last_draw: Option<Instant>,
    /// Open program picker: entries and scroll offset.
    picker: Option<(Vec<crate::apps::AppEntry>, usize)>,
    picker_rows: usize,
    want_editor: bool,
    want_sync: bool,
    want_update: Option<bool>,
    /// (status text, newer version) from the updater.
    update_info: (String, Option<String>),
    /// Profile being edited; `self.cfg` then shows that program's settings and `global` holds the real config.
    editing: Option<usize>,
    global: Option<Config>,
    /// NVIDIA Minecraft fix: None = not available; refreshed while the System tab is open.
    nv: Option<bool>,
    nv_checked: Option<Instant>,
    nv_pending_until: Option<Instant>,
    sel_profile: usize,
}

impl Drop for Settings {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        HAND.with(|h| h.set(false));
        EVENTS.with(|q| q.borrow_mut().clear());
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn monitor_count() -> u32 {
    unsafe { GetSystemMetrics(SM_CMONITORS).max(1) as u32 }
}

fn pct(v: f32) -> String {
    let s = format!("{:.1}", v * 100.0);
    let s = s.strip_suffix(".0").unwrap_or(&s).replace('.', ",");
    format!("{s} %")
}

impl Settings {
    pub fn open(cfg: &Config) -> windows::core::Result<Self> {
        unsafe {
            let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
            let icon = crate::tray::make_icon();
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(wndproc),
                hInstance: hinst,
                hIcon: icon,
                hIconSm: icon,
                lpszClassName: w!("LyricaSettings"),
                ..Default::default()
            };
            RegisterClassExW(&class);
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
            // Centre on the monitor under the cursor.
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            let mut dpi_x = 96u32;
            let mut dpi_y = 96u32;
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
            let k = dpi_x as f32 / 96.0;
            let mut r = RECT { left: 0, top: 0, right: (W * k).round() as i32, bottom: (H * k).round() as i32 };
            let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), dpi_x);
            let ww = r.right - r.left;
            let wh = r.bottom - r.top;
            let wa = mi.rcWork;
            let x = wa.left + ((wa.right - wa.left) - ww) / 2;
            let y = wa.top + ((wa.bottom - wa.top) - wh) / 2;
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("LyricaSettings"),
                w!("Lyrica – Einstellungen"),
                style,
                x,
                y,
                ww,
                wh,
                None,
                None,
                Some(hinst),
                None,
            )?;
            let dark = windows::core::BOOL(1);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
            let cap = COLORREF(((BG & 0xFF) << 16) | (BG & 0xFF00) | ((BG >> 16) & 0xFF));
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &cap as *const _ as *const _, 4);

            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            let pw = (cr.right - cr.left).max(1) as u32;
            let ph = (cr.bottom - cr.top).max(1) as u32;

            let gfx = Gfx::new(cfg.gpu)?;
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: pw,
                Height: ph,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            };
            let swap = factory.CreateSwapChainForHwnd(&gfx.d3d, hwnd, &desc, None, None)?;
            let brush = gfx.dc.CreateSolidColorBrush(&color(1.0, 1.0, 1.0, 1.0), None)?;
            let rt: &ID2D1RenderTarget = &gfx.dc;
            let grad = |stops: &[(f32, D2D1_COLOR_F)]| -> windows::core::Result<ID2D1LinearGradientBrush> {
                let st: Vec<D2D1_GRADIENT_STOP> = stops.iter().map(|(p, c)| D2D1_GRADIENT_STOP { position: *p, color: *c }).collect();
                let coll = rt.CreateGradientStopCollection(&st, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
                gfx.dc.CreateLinearGradientBrush(
                    &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: Vector2 { X: 0.0, Y: 0.0 }, endPoint: Vector2 { X: 1.0, Y: 0.0 } },
                    None,
                    &coll,
                )
            };
            let pick_white = grad(&[(0.0, color(1.0, 1.0, 1.0, 1.0)), (1.0, color(1.0, 1.0, 1.0, 0.0))])?;
            let pick_black = grad(&[(0.0, color(0.0, 0.0, 0.0, 0.0)), (1.0, color(0.0, 0.0, 0.0, 1.0))])?;
            let pick_hue = grad(&[
                (0.0, color(1.0, 0.0, 0.0, 1.0)),
                (1.0 / 6.0, color(1.0, 1.0, 0.0, 1.0)),
                (2.0 / 6.0, color(0.0, 1.0, 0.0, 1.0)),
                (3.0 / 6.0, color(0.0, 1.0, 1.0, 1.0)),
                (4.0 / 6.0, color(0.0, 0.0, 1.0, 1.0)),
                (5.0 / 6.0, color(1.0, 0.0, 1.0, 1.0)),
                (1.0, color(1.0, 0.0, 0.0, 1.0)),
            ])?;
            // 2×2 checker cell, wrapped as a brush.
            let checker = {
                let (a, b) = (0xFF2A2926u32, 0xFF22211Fu32);
                let n = 12usize;
                let mut px = vec![0u32; 4 * n * n];
                for y in 0..2 * n {
                    for x in 0..2 * n {
                        px[y * 2 * n + x] = if (x / n + y / n) % 2 == 0 { a } else { b };
                    }
                }
                let props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                    colorContext: std::mem::ManuallyDrop::new(None),
                };
                let bmp = gfx.dc.CreateBitmap(D2D_SIZE_U { width: 2 * n as u32, height: 2 * n as u32 }, Some(px.as_ptr() as *const _), (8 * n) as u32, &props)?;
                let bp = D2D1_BITMAP_BRUSH_PROPERTIES {
                    extendModeX: D2D1_EXTEND_MODE_WRAP,
                    extendModeY: D2D1_EXTEND_MODE_WRAP,
                    interpolationMode: D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                };
                rt.CreateBitmapBrush(&bmp, Some(&bp), None)?
            };
            let fmt_f = |family: windows::core::PCWSTR, size: f32, weight: DWRITE_FONT_WEIGHT, align: DWRITE_TEXT_ALIGNMENT| -> windows::core::Result<IDWriteTextFormat> {
                let f = gfx.dwrite.CreateTextFormat(family, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!(""))?;
                f.SetTextAlignment(align)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                Ok(f)
            };
            // Labels in Segoe, controls in Bahnschrift (DIN-like), numbers in Cascadia Mono.
            let f_label = fmt_f(w!("Segoe UI Variable Text"), 13.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING)?;
            let f_value = fmt_f(w!("Cascadia Mono"), 11.5, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING)?;
            let f_center = fmt_f(w!("Bahnschrift"), 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER)?;
            let f_bold = fmt_f(w!("Bahnschrift"), 13.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING)?;

            let mon_h = {
                let r = mi.rcMonitor;
                (r.bottom - r.top) as f32
            };
            let mut s = Settings {
                hwnd,
                gfx,
                swap,
                target: None,
                pw,
                ph,
                k,
                brush,
                checker,
                pick_white,
                pick_black,
                pick_hue,
                color_edit: None,
                f_label,
                f_value,
                f_center,
                f_bold,
                font_fmt: None,
                cfg: cfg.clone(),
                tab: 0,
                mouse: (-1.0, -1.0),
                down: false,
                pressed: false,
                released: false,
                active: None,
                hand: false,
                changed: false,
                preview: None,
                cycle_start: Instant::now(),
                cycle: 0,
                mon_h,
                monitors: monitor_count(),
                autostart: crate::tray::autostart_enabled(),
                reset_armed: None,
                spot: (0.5, 0.2),
                rng: crate::placement::Rng::seeded(),
                last_draw: None,
                picker: None,
                picker_rows: 0,
                want_editor: false,
                want_sync: false,
                want_update: None,
                update_info: (String::new(), None),
                editing: None,
                global: None,
                nv: None,
                nv_checked: None,
                nv_pending_until: None,
                sel_profile: 0,
            };
            s.bind()?;
            // Test hook: LYRICA_SETTINGS_AT="x,y" shows the window there without taking focus.
            let at = std::env::var("LYRICA_SETTINGS_AT").ok().and_then(|v| {
                let (a, b) = v.split_once(',')?;
                Some((a.trim().parse::<i32>().ok()?, b.trim().parse::<i32>().ok()?))
            });
            if let Some((ax, ay)) = at {
                let _ = SetWindowPos(hwnd, None, ax, ay, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }
            Ok(s)
        }
    }

    pub fn set_update_info(&mut self, status: &str, available: Option<&str>) {
        self.update_info = (status.to_string(), available.map(|s| s.to_string()));
    }

    pub fn focus(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    /// The app changed the settings (file edit, tray toggle): show them.
    pub fn sync(&mut self, cfg: &Config) {
        match self.editing {
            Some(i) => {
                if self.global.as_ref() != Some(cfg) {
                    if i < cfg.profiles.len() {
                        self.global = Some(cfg.clone());
                        self.cfg = cfg.with_profile(cfg.profiles.get(i));
                    } else {
                        self.editing = None;
                        self.global = None;
                        self.cfg = cfg.clone();
                        self.set_title();
                    }
                }
            }
            None => {
                if *cfg != self.cfg {
                    self.cfg = cfg.clone();
                }
            }
        }
    }

    /// Areas from the full-screen editor, for whatever is being edited.
    pub fn set_areas(&mut self, areas: Vec<config::Area>) {
        self.set(|c| c.zones.areas = areas);
    }

    /// The real settings: general config, with the edited program's settings stored in its profile.
    fn real(&self) -> Config {
        self.global.clone().unwrap_or_else(|| self.cfg.clone())
    }

    fn set_title(&self) {
        let t = match self.editing.and_then(|i| self.global.as_ref()?.profiles.get(i)) {
            Some(p) => format!("Lyrica – Einstellungen für {}", p.app),
            None => "Lyrica – Einstellungen".to_string(),
        };
        unsafe {
            let _ = SetWindowTextW(self.hwnd, &HSTRING::from(t));
        }
    }

    fn begin_edit(&mut self, i: usize) {
        self.end_edit();
        let g = self.cfg.clone();
        if i >= g.profiles.len() {
            return;
        }
        self.cfg = g.with_profile(g.profiles.get(i));
        self.global = Some(g);
        self.editing = Some(i);
        self.picker = None;
        self.tab = 0;
        self.preview = None;
        self.set_title();
    }

    fn end_edit(&mut self) {
        if let Some(g) = self.global.take() {
            self.cfg = g;
        }
        self.editing = None;
        self.preview = None;
        if self.tab >= TABS.len() {
            self.tab = 0;
        }
        self.set_title();
    }

    unsafe fn bind(&mut self) -> windows::core::Result<()> {
        let bmp = self.gfx.target_for(&self.swap, D2D1_ALPHA_MODE_IGNORE)?;
        self.gfx.dc.SetTarget(&bmp);
        self.target = Some(bmp);
        Ok(())
    }

    fn on_dpi(&mut self, dpi: u32, r: RECT) {
        unsafe {
            self.k = dpi as f32 / 96.0;
            let _ = SetWindowPos(self.hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            let mut cr = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut cr);
            self.pw = (cr.right - cr.left).max(1) as u32;
            self.ph = (cr.bottom - cr.top).max(1) as u32;
            self.gfx.dc.SetTarget(None);
            self.target = None;
            if self.swap.ResizeBuffers(2, self.pw, self.ph, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SWAP_CHAIN_FLAG(0)).is_ok() {
                let _ = self.bind();
            }
            self.preview = None;
        }
    }

    /// Handles queued input and draws (throttled to ~60 fps). Returns what the app must do.
    pub fn frame(&mut self, now: Instant) -> Out {
        let mut close = false;
        let mut force = false;
        let events: Vec<Ev> = EVENTS.with(|q| q.borrow_mut().drain(..).collect());
        let mut queue: VecDeque<Ev> = events.into();
        let mut out = Out::Nothing;
        // Process input in order; a press and release in the same batch still register.
        loop {
            let ev = queue.pop_front();
            match ev {
                Some(Ev::Move(x, y)) => self.mouse = (x / self.k, y / self.k),
                Some(Ev::Down) => {
                    self.down = true;
                    self.pressed = true;
                    // Run one UI pass right away so the press is handled before a quick release.
                    self.draw(now, false);
                    self.pressed = false;
                }
                Some(Ev::Up) => {
                    self.down = false;
                    self.released = true;
                    self.draw(now, false);
                    self.released = false;
                    self.active = None;
                    force = true;
                }
                // While dragging, keep tracking even outside the window (capture is held).
                Some(Ev::Leave) if !self.down => self.mouse = (-1.0, -1.0),
                Some(Ev::Leave) => {}
                Some(Ev::Close) => close = true,
                Some(Ev::Paint) => force = true,
                Some(Ev::Dpi(d, r)) => self.on_dpi(d, r),
                Some(Ev::Wheel(d)) => {
                    let rows = self.picker_rows;
                    if let Some((_, off)) = &mut self.picker {
                        let max = rows.saturating_sub(PICK_ROWS);
                        *off = if d > 0 { off.saturating_sub(1) } else { (*off + 1).min(max) };
                    }
                }
                None => break,
            }
        }
        if close {
            return Out::Closed;
        }
        let due = self.last_draw.map(|t| now.duration_since(t).as_millis() >= 15).unwrap_or(true);
        if due || force {
            self.draw(now, true);
        }
        if self.changed {
            self.changed = false;
            out = Out::Changed(self.real());
        } else if self.want_editor {
            self.want_editor = false;
            out = Out::EditAreas(self.cfg.zones.clone());
        } else if self.want_sync {
            self.want_sync = false;
            out = Out::SyncSong;
        } else if let Some(install) = self.want_update.take() {
            out = if install { Out::InstallUpdate } else { Out::CheckUpdate };
        }
        out
    }

    // ------------------------------------------------------------------ drawing helpers

    unsafe fn fill(&self, r: R, radius: f32, c: u32, a: f32) {
        self.brush.SetColor(&crate::gfx::rgb(c, a));
        let radius = radius.min(3.0);
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        self.gfx.dc.FillRoundedRectangle(&rr, &self.brush);
    }

    unsafe fn stroke(&self, r: R, radius: f32, c: u32, a: f32, wdt: f32) {
        self.brush.SetColor(&crate::gfx::rgb(c, a));
        let radius = radius.min(3.0);
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        self.gfx.dc.DrawRoundedRectangle(&rr, &self.brush, wdt, None);
    }

    unsafe fn circle(&self, x: f32, y: f32, rad: f32, c: u32, a: f32) {
        self.brush.SetColor(&crate::gfx::rgb(c, a));
        let e = D2D1_ELLIPSE { point: Vector2 { X: x, Y: y }, radiusX: rad, radiusY: rad };
        self.gfx.dc.FillEllipse(&e, &self.brush);
    }

    unsafe fn text(&self, s: &str, r: R, f: &IDWriteTextFormat, c: u32, a: f32) {
        self.brush.SetColor(&crate::gfx::rgb(c, a));
        let rt: &ID2D1RenderTarget = &self.gfx.dc;
        rt.DrawText(&wide(s), f, &r.d2d(), &self.brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
    }

    fn hot(&mut self, id: u32, r: R) -> bool {
        let over = r.has(self.mouse);
        if over && (self.active.is_none() || self.active == Some(id)) {
            self.hand = true;
            if self.pressed {
                self.active = Some(id);
            }
        }
        over
    }

    // ------------------------------------------------------------------ widgets

    unsafe fn row_label(&self, y: f32, label: &str) {
        self.text(label, R::new(28.0, y, 160.0, 40.0), &self.f_label, TEXT, 1.0);
    }

    /// Returns the new value while dragging.
    #[allow(clippy::too_many_arguments)]
    unsafe fn slider(&mut self, id: u32, y: f32, label: &str, v: f32, min: f32, max: f32, step: f32, shown: &str) -> Option<f32> {
        self.slider_at(id, y, label, v, min, max, step, shown, 190.0, 170.0)
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn slider_at(&mut self, id: u32, y: f32, label: &str, v: f32, min: f32, max: f32, step: f32, shown: &str, tx: f32, tw: f32) -> Option<f32> {
        self.row_label(y, label);
        let track = R::new(tx, y + 14.0, tw, 12.0);
        let hit = R::new(tx - 8.0, y + 4.0, tw + 16.0, 32.0);
        let over = self.hot(id, hit);
        let mut out = None;
        if self.active == Some(id) && self.down {
            let t = ((self.mouse.0 - track.x) / track.w).clamp(0.0, 1.0);
            let mut nv = min + t * (max - min);
            if step > 0.0 {
                nv = (nv / step).round() * step;
            }
            let nv = nv.clamp(min, max);
            if (nv - v).abs() > 1e-6 {
                out = Some(nv);
            }
        }
        let v = out.unwrap_or(v);
        let t = ((v - min) / (max - min)).clamp(0.0, 1.0);
        let cy = track.y + track.h / 2.0;
        self.fill(R::new(track.x, cy - 1.0, track.w, 2.0), 0.0, LINE, 1.0);
        self.fill(R::new(track.x, cy - 1.0, track.w * t, 2.0), 0.0, ACCENT, 1.0);
        // Ticks at quarter steps.
        for q in 1..4 {
            let x = track.x + track.w * q as f32 / 4.0;
            self.fill(R::new(x - 0.5, cy + 4.0, 1.0, 3.0), 0.0, LINE, 1.0);
        }
        let kx = track.x + track.w * t;
        let hot = self.active == Some(id) || over;
        let knob = R::new(kx - 4.0, cy - 8.0, 8.0, 16.0);
        self.fill(knob, 1.5, if hot { ACCENT } else { TEXT }, 1.0);
        self.stroke(knob, 1.5, BG, 1.0, 1.0);
        self.text(shown, R::new(362.0, y, 54.0, 40.0), &self.f_value, MUTED, 1.0);
        out
    }

    unsafe fn toggle(&mut self, id: u32, y: f32, label: &str, on: bool) -> bool {
        self.row_label(y, label);
        let r = R::new(378.0, y + 12.0, 36.0, 18.0);
        let hit = R::new(180.0, y + 2.0, 240.0, 36.0);
        let over = self.hot(id, hit);
        let click = over && self.released && self.active == Some(id);
        let on2 = if click { !on } else { on };
        if on2 {
            self.fill(r, 2.0, ACCENT, 1.0);
            self.fill(R::new(r.x + r.w - 15.0, r.y + 3.0, 12.0, 12.0), 1.0, INK, 1.0);
        } else {
            self.stroke(r, 2.0, if over { MUTED } else { LINE }, 1.0, 1.0);
            self.fill(R::new(r.x + 3.0, r.y + 3.0, 12.0, 12.0), 1.0, MUTED, 1.0);
        }
        click
    }

    /// Segmented control; returns the clicked index.
    unsafe fn segmented(&mut self, id: u32, r: R, items: &[&str], sel: Option<usize>) -> Option<usize> {
        let even = vec![1.0; items.len()];
        self.segmented_w(id, r, items, sel, &even)
    }

    /// Segmented control with relative cell widths.
    unsafe fn segmented_w(&mut self, id: u32, r: R, items: &[&str], sel: Option<usize>, weights: &[f32]) -> Option<usize> {
        let tabs = id == 1;
        if tabs {
            // Tabs: plain text with an underline, one hairline across.
            self.fill(R::new(r.x, r.y + r.h - 1.0, r.w, 1.0), 0.0, LINE, 1.0);
        } else {
            self.stroke(r, 3.0, LINE, 1.0, 1.0);
        }
        let total: f32 = weights.iter().sum::<f32>().max(1e-3);
        let mut x = r.x;
        let mut out = None;
        for (i, it) in items.iter().enumerate() {
            let iw = r.w * weights.get(i).copied().unwrap_or(1.0) / total;
            let cell = R::new(x, r.y, iw, r.h);
            x += iw;
            let cid = 1000 + id * 16 + i as u32;
            let over = self.hot(cid, cell);
            if over && self.released && self.active == Some(cid) {
                out = Some(i);
            }
            let is_sel = out.map(|o| o == i).unwrap_or(sel == Some(i) && out.is_none());
            if tabs {
                if is_sel {
                    self.fill(R::new(cell.x + 8.0, cell.y + cell.h - 2.0, cell.w - 16.0, 2.0), 0.0, ACCENT, 1.0);
                }
                self.text(it, cell, &self.f_center, if is_sel || over { TEXT } else { MUTED }, 1.0);
                continue;
            }
            if i > 0 {
                self.fill(R::new(cell.x, cell.y + 6.0, 1.0, cell.h - 12.0), 0.0, LINE, 1.0);
            }
            let inner = R::new(cell.x + 1.0, cell.y + 1.0, cell.w - 2.0, cell.h - 2.0);
            if is_sel {
                self.fill(inner, 2.0, CARD_HI, 1.0);
                self.fill(R::new(inner.x + 6.0, inner.y + inner.h - 3.0, inner.w - 12.0, 2.0), 0.0, ACCENT, 1.0);
            } else if over {
                self.fill(inner, 2.0, CARD, 1.0);
            }
            self.text(it, cell, &self.f_center, if is_sel { TEXT } else { MUTED }, 1.0);
        }
        out
    }

    unsafe fn button(&mut self, id: u32, r: R, label: &str, kind: u8) -> bool {
        let over = self.hot(id, r);
        let click = over && self.released && self.active == Some(id);
        match kind {
            1 => self.fill(r, 3.0, ACCENT, if over { 1.0 } else { 0.9 }),
            2 => self.fill(r, 3.0, DANGER, if over { 1.0 } else { 0.9 }),
            _ => {
                if over {
                    self.fill(r, 3.0, CARD, 1.0);
                }
                self.stroke(r, 3.0, if over { MUTED } else { LINE }, 1.0, 1.0);
            }
        }
        let fg = match kind {
            1 => INK,
            2 => 0xFFFFFF,
            _ => TEXT,
        };
        self.text(label, r, &self.f_center, fg, 1.0);
        click
    }

    fn font_format(&mut self, name: &str) -> Option<IDWriteTextFormat> {
        let weight = self.cfg.font_weight;
        if let Some((n, wgt, f)) = &self.font_fmt {
            if n == name && *wgt == weight {
                return Some(f.clone());
            }
        }
        unsafe {
            let f = self
                .gfx
                .dwrite
                .CreateTextFormat(&HSTRING::from(name), None, DWRITE_FONT_WEIGHT(weight as i32), DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 14.0, w!(""))
                .ok()?;
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            self.font_fmt = Some((name.to_string(), weight, f.clone()));
            Some(f)
        }
    }

    // ------------------------------------------------------------------ preview

    fn style_key(&self, tint: [f32; 3], px: f32) -> String {
        let c = &self.cfg;
        format!("{}|{}|{:.2}|{:.3}|{}|{}|{:?}|{:?}|{}|{}|{}", c.font, c.font_weight, px, c.dim_opacity, c.shadow, c.outline, tint, c.colors, self.pw, self.k, c.next_line)
    }

    fn tint(&self) -> [f32; 3] {
        // Alternate calm / energetic per loop so both moods can be seen.
        self.cfg.sung_color(if self.cycle % 2 == 0 { 0.0 } else { 1.0 })
    }

    unsafe fn draw_preview(&mut self, card: R, now: Instant) {
        let dc = self.gfx.dc.clone();
        // Checkerboard like in image editors: the overlay itself is transparent.
        self.checker.SetTransform(&Matrix3x2::translation(card.x, card.y));
        dc.FillRectangle(&card.d2d(), &self.checker);
        self.stroke(card, 0.0, LINE, 1.0, 1.0);

        if self.tab == 3 {
            self.draw_zone_map(card, now);
            return;
        }

        // Loop: fade in, sweep, hold, fade out.
        const SWEEP: f32 = 2400.0;
        const HOLD: f32 = 900.0;
        const FADE: f32 = 220.0;
        let total = FADE + SWEEP + HOLD + FADE;
        let mut t = now.duration_since(self.cycle_start).as_secs_f32() * 1000.0;
        if t >= total {
            self.cycle += 1;
            self.cycle_start = now;
            t = 0.0;
        }
        let alpha = if t < FADE {
            t / FADE
        } else if t > total - FADE {
            (total - t) / FADE
        } else {
            1.0
        };
        let tint = self.tint();
        let size = self.cfg.size;
        let px = (size * self.mon_h).clamp(10.0, card.h * self.k * 0.3);
        let key = self.style_key(tint, px);
        if self.preview.as_ref().map(|(k, _)| k != &key).unwrap_or(true) {
            let canvas = ((card.w * self.k) as u32, (card.h * self.k) as u32);
            let style = self.cfg.text_style(tint);
            // Building the sentence switches targets; do it outside the frame's BeginDraw.
            self.preview = None;
            let _ = dc.EndDraw(None, None);
            let next = wide(SAMPLE_NEXT);
            let made = self.gfx.sentence(
                canvas,
                self.target.as_ref(),
                &wide(SAMPLE),
                &self.cfg.font,
                self.cfg.font_weight,
                px,
                canvas.0 as f32 * 0.86,
                &style,
                if self.cfg.next_line { Some(&next) } else { None },
            );
            dc.BeginDraw();
            if let Ok(s) = made {
                self.preview = Some((key, s));
            }
        }
        let Some((_, s)) = &self.preview else { return };
        let p = ((t - FADE) / SWEEP).clamp(0.0, 1.0);
        let sweep = p * s.len as f32;
        let mut scale = 1.0;
        if self.cfg.pulse_and_color {
            let beat = (t % 500.0) / 500.0; // 120 BPM
            if beat < 0.36 {
                let k = 1.0 - beat / 0.36;
                scale += 0.03 * k * k;
            }
        }
        let glow = if self.cfg.pulse_and_color { 0.25 + 0.2 * (t / 700.0).sin().abs() } else { 0.0 };
        let f = Frame { alpha, scale, sweep, glow, mode: crate::gfx::Mode::from_name(&self.cfg.style) };
        self.gfx.draw_sentence(s, &f, Vector2 { X: card.x * self.k, Y: card.y * self.k });
        dc.SetTransform(&Matrix3x2 { M11: self.k, M12: 0.0, M21: 0.0, M22: self.k, M31: 0.0, M32: 0.0 });
    }

    /// Position tab: a miniature screen with the blocked zones and where a sentence may land.
    unsafe fn draw_zone_map(&mut self, card: R, now: Instant) {
        let z = &self.cfg.zones;
        let mh = card.h - 28.0;
        let mw = mh * 16.0 / 9.0;
        let m = R::new(card.x + (card.w - mw) / 2.0, card.y + 14.0, mw, mh);
        self.fill(m, 6.0, 0x0C0B16, 0.55);
        self.stroke(m, 0.0, MUTED, 1.0, 1.0);
        let red = |s: &Self, r: R| s.fill(r, 3.0, DANGER, 0.30);
        // margins
        let mx = m.w * z.margin;
        let my = m.h * z.margin;
        red(self, R::new(m.x, m.y, m.w, my));
        red(self, R::new(m.x, m.y + my, mx, m.h - my));
        red(self, R::new(m.x + m.w - mx, m.y + my, mx, m.h - my));
        // bottom
        let bh = m.h * z.bottom.max(z.margin);
        red(self, R::new(m.x + mx, m.y + m.h - bh, m.w - 2.0 * mx, bh));
        // centre
        let cw = m.w * z.center_width;
        let ch = m.h * z.center_height;
        red(self, R::new(m.x + (m.w - cw) / 2.0, m.y + (m.h - ch) / 2.0, cw, ch));
        // own areas, stronger red
        for a in &z.areas {
            let r = R::new(m.x + a.x * m.w, m.y + a.y * m.h, a.w * m.w, a.h * m.h);
            self.fill(r, 2.0, DANGER, 0.6);
            self.stroke(r, 2.0, DANGER, 1.0, 1.0);
        }
        // crosshair
        self.brush.SetColor(&crate::gfx::rgb(0xFFFFFF, 0.8));
        let (cx, cy) = (m.x + m.w / 2.0, m.y + m.h / 2.0);
        self.gfx.dc.DrawLine(Vector2 { X: cx - 4.0, Y: cy }, Vector2 { X: cx + 4.0, Y: cy }, &self.brush, 1.0, None);
        self.gfx.dc.DrawLine(Vector2 { X: cx, Y: cy - 4.0 }, Vector2 { X: cx, Y: cy + 4.0 }, &self.brush, 1.0, None);

        // A sample sentence box, re-placed every 1.2 s with the real placement rules.
        let bw = m.w * self.cfg.max_width * 0.8;
        let bh2 = m.h * (self.cfg.size * 2.2).max(0.04);
        if now.duration_since(self.cycle_start).as_millis() > 1200 {
            self.cycle_start = now;
            let screen = RECT { left: 0, top: 0, right: 1600, bottom: 900 };
            let prev = Some((self.spot.0 * 1600.0, self.spot.1 * 900.0));
            let c = crate::placement::choose(&screen, bw / m.w * 1600.0, bh2 / m.h * 900.0, prev, z, &mut self.rng);
            self.spot = (c.0 / 1600.0, c.1 / 900.0);
        }
        let sb = R::new(m.x + m.w * self.spot.0 - bw / 2.0, m.y + m.h * self.spot.1 - bh2 / 2.0, bw, bh2);
        self.fill(sb, 1.0, ACCENT, 0.95);
    }

    /// Colour square that opens the picker. Automatic colours show a small "A".
    unsafe fn swatch(&mut self, id: u32, r: R, field: CField) {
        let col = field.effective(&self.cfg);
        let auto = field.optional() && field.get(&self.cfg).trim().is_empty();
        let over = self.hot(id, r);
        if over && self.released && self.active == Some(id) {
            self.color_edit = Some((field, rgb_to_hsv(col)));
        }
        self.stroke(R::new(r.x - 2.0, r.y - 2.0, r.w + 4.0, r.h + 4.0), 2.0, if over { TEXT } else { LINE }, 1.0, 1.0);
        self.brush.SetColor(&color(col[0], col[1], col[2], 1.0));
        self.gfx.dc.FillRectangle(&r.d2d(), &self.brush);
        if auto {
            let lum = 0.3 * col[0] + 0.6 * col[1] + 0.1 * col[2];
            self.text("A", r, &self.f_center, if lum > 0.55 { INK } else { TEXT }, 0.85);
        }
    }

    /// Row: label, colour square, slider.
    #[allow(clippy::too_many_arguments)]
    unsafe fn color_row(&mut self, id: u32, y: f32, label: &str, field: CField, v: f32, min: f32, max: f32, shown: &str) -> Option<f32> {
        self.swatch(id + 500, R::new(190.0, y + 9.0, 26.0, 26.0), field);
        self.slider_at(id, y, label, v, min, max, 0.01, shown, 232.0, 128.0)
    }

    unsafe fn colors_tab(&mut self, mut y: f32, step: f32) {
        if self.color_edit.is_some() {
            self.draw_color_picker(y);
            return;
        }
        let dc = self.gfx.dc.clone();
        self.row_label(y, "Vorlagen");
        for (i, (calm, hot)) in SCHEMES.iter().enumerate() {
            let cx = 204.0 + i as f32 * 43.0;
            let cy = y + 21.0;
            let r = R::new(cx - 16.0, cy - 16.0, 32.0, 32.0);
            let id = 30 + i as u32;
            let over = self.hot(id, r);
            let sel = self.cfg.colors.calm.eq_ignore_ascii_case(calm) && self.cfg.colors.energetic.eq_ignore_ascii_case(hot);
            if over && self.released && self.active == Some(id) {
                self.set(|c| {
                    c.colors.calm = calm.to_string();
                    c.colors.energetic = hot.to_string();
                    c.colors.plain = calm.to_string();
                });
            }
            let a = config::parse_color(calm, [1.0; 3]);
            let b = config::parse_color(hot, [1.0; 3]);
            // Two-tone square: calm left, energetic right.
            self.brush.SetColor(&color(a[0], a[1], a[2], 1.0));
            dc.FillRectangle(&D2D_RECT_F { left: cx - 11.0, top: cy - 11.0, right: cx, bottom: cy + 11.0 }, &self.brush);
            self.brush.SetColor(&color(b[0], b[1], b[2], 1.0));
            dc.FillRectangle(&D2D_RECT_F { left: cx, top: cy - 11.0, right: cx + 11.0, bottom: cy + 11.0 }, &self.brush);
            if sel || over {
                self.stroke(R::new(cx - 14.0, cy - 14.0, 28.0, 28.0), 2.0, if sel { ACCENT } else { MUTED }, 1.0, if sel { 2.0 } else { 1.0 });
            }
        }
        y += step;
        let on = self.cfg.colors.mood;
        if self.toggle(31, y, "Stimmungsfarben", on) {
            self.set(|c| c.colors.mood = !on);
        }
        y += step;
        if self.cfg.colors.mood {
            self.row_label(y, "Ruhig / Energisch");
            self.swatch(540, R::new(190.0, y + 9.0, 26.0, 26.0), CField::Calm);
            self.swatch(541, R::new(226.0, y + 9.0, 26.0, 26.0), CField::Energetic);
        } else {
            self.row_label(y, "Gesungener Text");
            self.swatch(542, R::new(190.0, y + 9.0, 26.0, 26.0), CField::Plain);
        }
        y += step;
        let v = self.cfg.dim_opacity;
        if let Some(nv) = self.color_row(32, y, "Kommender Text", CField::Upcoming, v, 0.0, 1.0, &format!("{:.0} %", v * 100.0)) {
            self.set(|c| c.dim_opacity = nv);
        }
        y += step;
        let v = self.cfg.colors.outline_alpha;
        if let Some(nv) = self.color_row(33, y, "Kontur", CField::Outline, v, 0.0, 1.0, &format!("{:.0} %", v * 100.0)) {
            self.set(|c| c.colors.outline_alpha = nv);
        }
        y += step;
        let v = self.cfg.colors.shadow_alpha;
        if let Some(nv) = self.color_row(34, y, "Schatten", CField::Shadow, v, 0.0, 1.0, &format!("{:.0} %", v * 100.0)) {
            self.set(|c| c.colors.shadow_alpha = nv);
        }
        y += step;
        let v = self.cfg.colors.glow;
        if let Some(nv) = self.slider_at(35, y, "Glühen", v, 0.0, 2.0, 0.05, &format!("{:.0} %", v * 100.0), 232.0, 128.0) {
            self.set(|c| c.colors.glow = nv);
        }
        y += step;
        let v = self.cfg.colors.next_opacity;
        if let Some(nv) = self.color_row(36, y, "Nächste Zeile", CField::Next, v, 0.05, 1.0, &format!("{:.0} %", v * 100.0)) {
            self.set(|c| c.colors.next_opacity = nv);
        }
        y += step;
        self.row_label(y, "Titel");
        self.swatch(543, R::new(190.0, y + 9.0, 26.0, 26.0), CField::Title);
    }

    /// Colour picker: saturation/brightness square, hue bar, quick colours.
    unsafe fn draw_color_picker(&mut self, y0: f32) {
        let Some((field, mut hsv)) = self.color_edit else { return };
        let dc = self.gfx.dc.clone();
        let panel = R::new(16.0, y0, W - 32.0, 290.0);
        self.fill(panel, 10.0, CARD, 1.0);
        self.stroke(panel, 10.0, LINE, 1.0, 1.0);
        self.text(field.name(), R::new(30.0, y0 + 6.0, 220.0, 30.0), &self.f_bold, TEXT, 1.0);
        let sq = R::new(30.0, y0 + 40.0, 210.0, 170.0);
        let hue = R::new(252.0, y0 + 40.0, 18.0, 170.0);
        let mut changed = false;

        // Square: hue colour, white fade to the right, black fade downwards.
        let base = hsv_to_rgb(hsv[0], 1.0, 1.0);
        let rr = D2D1_ROUNDED_RECT { rect: sq.d2d(), radiusX: 6.0, radiusY: 6.0 };
        self.brush.SetColor(&color(base[0], base[1], base[2], 1.0));
        dc.FillRoundedRectangle(&rr, &self.brush);
        self.pick_white.SetStartPoint(Vector2 { X: sq.x, Y: 0.0 });
        self.pick_white.SetEndPoint(Vector2 { X: sq.x + sq.w, Y: 0.0 });
        dc.FillRoundedRectangle(&rr, &self.pick_white);
        self.pick_black.SetStartPoint(Vector2 { X: 0.0, Y: sq.y });
        self.pick_black.SetEndPoint(Vector2 { X: 0.0, Y: sq.y + sq.h });
        dc.FillRoundedRectangle(&rr, &self.pick_black);
        self.hot(300, sq);
        if self.active == Some(300) && self.down {
            hsv[1] = ((self.mouse.0 - sq.x) / sq.w).clamp(0.0, 1.0);
            hsv[2] = 1.0 - ((self.mouse.1 - sq.y) / sq.h).clamp(0.0, 1.0);
            changed = true;
        }
        let kx = sq.x + hsv[1] * sq.w;
        let ky = sq.y + (1.0 - hsv[2]) * sq.h;
        self.circle(kx, ky, 8.0, 0x000000, 0.5);
        self.circle(kx, ky, 6.5, 0xFFFFFF, 1.0);
        let cur = hsv_to_rgb(hsv[0], hsv[1], hsv[2]);
        self.brush.SetColor(&color(cur[0], cur[1], cur[2], 1.0));
        dc.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: kx, Y: ky }, radiusX: 4.5, radiusY: 4.5 }, &self.brush);

        // Hue bar.
        let hr = D2D1_ROUNDED_RECT { rect: hue.d2d(), radiusX: 5.0, radiusY: 5.0 };
        self.pick_hue.SetStartPoint(Vector2 { X: 0.0, Y: hue.y });
        self.pick_hue.SetEndPoint(Vector2 { X: 0.0, Y: hue.y + hue.h });
        dc.FillRoundedRectangle(&hr, &self.pick_hue);
        self.hot(301, R::new(hue.x - 6.0, hue.y, hue.w + 12.0, hue.h));
        if self.active == Some(301) && self.down {
            hsv[0] = ((self.mouse.1 - hue.y) / hue.h).clamp(0.0, 0.999);
            changed = true;
        }
        let hy = hue.y + hsv[0] * hue.h;
        self.stroke(R::new(hue.x - 3.0, hy - 4.0, hue.w + 6.0, 8.0), 3.0, 0xFFFFFF, 1.0, 2.0);

        // Quick colours.
        for (i, hex) in QUICK_COLORS.iter().enumerate() {
            let col = (i % 3) as f32;
            let row = (i / 3) as f32;
            let cx = 300.0 + col * 38.0;
            let cy = y0 + 56.0 + row * 40.0;
            let id = 310 + i as u32;
            let r = R::new(cx - 15.0, cy - 15.0, 30.0, 30.0);
            let over = self.hot(id, r);
            if over && self.released && self.active == Some(id) {
                hsv = rgb_to_hsv(config::parse_color(hex, [1.0; 3]));
                changed = true;
            }
            let c = config::parse_color(hex, [1.0; 3]);
            self.brush.SetColor(&color(c[0], c[1], c[2], 1.0));
            dc.FillRectangle(&D2D_RECT_F { left: cx - 12.0, top: cy - 12.0, right: cx + 12.0, bottom: cy + 12.0 }, &self.brush);
            self.stroke(R::new(cx - 12.5, cy - 12.5, 25.0, 25.0), 0.0, if over { TEXT } else { LINE }, 1.0, 1.0);
        }

        // Current value and buttons.
        let hex = to_hex(cur);
        self.fill(R::new(30.0, y0 + 222.0, 26.0, 26.0), 6.0, 0, 0.0);
        self.brush.SetColor(&color(cur[0], cur[1], cur[2], 1.0));
        dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: R::new(30.0, y0 + 224.0, 24.0, 24.0).d2d(), radiusX: 5.0, radiusY: 5.0 }, &self.brush);
        self.text(&hex, R::new(62.0, y0 + 220.0, 100.0, 30.0), &self.f_label, TEXT, 1.0);
        if field.optional() && self.button(320, R::new(150.0, y0 + 250.0, 130.0, 32.0), "Automatisch", 0) {
            self.set(|c| field.set(c, String::new()));
            self.color_edit = None;
            return;
        }
        if self.button(321, R::new(292.0, y0 + 250.0, 110.0, 32.0), "Fertig", 1) {
            self.color_edit = None;
            return;
        }
        if changed {
            let new_hex = to_hex(hsv_to_rgb(hsv[0], hsv[1], hsv[2]));
            self.set(|c| field.set(c, new_hex));
        }
        self.color_edit = Some((field, hsv));
    }

    /// List of running programs; picking one adds (or selects) its profile.
    unsafe fn draw_picker(&mut self, y0: f32) {
        let Some((list, off)) = self.picker.clone() else { return };
        let panel = R::new(16.0, y0, W - 32.0, PICK_ROWS as f32 * 40.0 + 8.0);
        self.fill(panel, 10.0, CARD, 1.0);
        self.stroke(panel, 10.0, LINE, 1.0, 1.0);
        if list.is_empty() {
            self.text("Keine Programme gefunden", panel, &self.f_center, MUTED, 1.0);
        }
        // Rows: group headers ("Spielt Ton" / "Weitere Fenster") and programs.
        let mut rows: Vec<Option<usize>> = Vec::new();
        for (i, e) in list.iter().enumerate() {
            if i == 0 || list[i - 1].audio != e.audio {
                rows.push(None);
            }
            rows.push(Some(i));
        }
        let mut chosen: Option<String> = None;
        let mut y = panel.y + 4.0;
        let bottom = panel.y + panel.h - 4.0;
        for (ri, row) in rows.iter().enumerate().skip(off) {
            let h = if row.is_none() { 26.0 } else { 40.0 };
            if y + h > bottom {
                break;
            }
            let r = R::new(panel.x + 4.0, y, panel.w - 8.0, h);
            y += h;
            let Some(i) = *row else {
                let next_audio = rows.get(ri + 1).and_then(|n| *n).map(|n| list[n].audio).unwrap_or(false);
                let label = if next_audio { "Spielt Ton" } else { "Weitere Fenster" };
                self.text(label, R::new(r.x + 12.0, r.y + 4.0, 200.0, r.h - 4.0), &self.f_label, MUTED, 0.9);
                continue;
            };
            let e = &list[i];
            let id = 200 + (ri % 64) as u32;
            let over = self.hot(id, r);
            if over {
                self.fill(r, 7.0, CARD_HI, 1.0);
            }
            if over && self.released && self.active == Some(id) {
                chosen = Some(e.key.clone());
            }
            if e.audio {
                self.fill(R::new(r.x + 13.0, r.y + 17.0, 6.0, 6.0), 0.0, ACCENT, 1.0);
            }
            let exists = self.cfg.profiles.iter().any(|p| p.app == e.key);
            self.text(&e.key, R::new(r.x + 30.0, r.y, 130.0, 40.0), &self.f_label, TEXT, 1.0);
            let mut t: String = e.title.chars().take(34).collect();
            if e.title.chars().count() > 34 {
                t.push('…');
            }
            if exists {
                t = "✓".to_string();
            }
            self.text(&t, R::new(r.x + 160.0, r.y, r.w - 172.0, 40.0), &self.f_value, MUTED, 1.0);
        }
        self.picker_rows = rows.len();
        if rows.len() > PICK_ROWS {
            let track_h = panel.h - 16.0;
            let bar_h = track_h * PICK_ROWS as f32 / rows.len() as f32;
            let top = panel.y + 8.0 + (track_h - bar_h) * (off as f32 / (rows.len() - PICK_ROWS) as f32).min(1.0);
            self.fill(R::new(panel.x + panel.w - 6.0, top, 3.0, bar_h), 1.5, MUTED, 0.6);
        }
        if let Some(key) = chosen {
            if !self.cfg.profiles.iter().any(|p| p.app == key) {
                let k = key.clone();
                self.set(|c| c.profiles.push(Profile { app: k, ..Default::default() }));
            }
            let i = self.cfg.profiles.iter().position(|p| p.app == key).unwrap_or(0);
            self.picker = None;
            self.begin_edit(i);
        } else if self.released && !panel.has(self.mouse) && self.active.is_none_or(|a| !(200..264).contains(&a)) {
            self.picker = None;
        }
    }

    unsafe fn programs_tab(&mut self, mut y: f32, step: f32) {
        if self.picker.is_some() {
            self.draw_picker(y);
            return;
        }
        if let Some(i) = self.editing {
            self.edit_programs_tab(i, y, step);
            return;
        }
        self.row_label(y, "Programme");
        if self.button(70, R::new(264.0, y + 5.0, 150.0, 32.0), "Hinzufügen …", 1) {
            self.picker = Some((crate::apps::running_apps(), 0));
        }
        y += step;
        // One row per program: name, what applies there, edit, remove.
        let n = self.cfg.profiles.len();
        let per_page = 6usize;
        let pages = n.div_ceil(per_page).max(1);
        self.sel_profile = self.sel_profile.min(pages - 1);
        let page = self.sel_profile;
        for row in 0..per_page {
            let i = page * per_page + row;
            if i >= n {
                break;
            }
            let p = self.cfg.profiles[i].clone();
            let r = R::new(16.0, y + 2.0, W - 32.0, 40.0);
            self.fill(r, 8.0, CARD, 1.0);
            self.text(&p.app, R::new(30.0, y, 150.0, 44.0), &self.f_label, TEXT, 1.0);
            let state = if p.hide {
                "ausgeblendet"
            } else if p.settings.is_some() {
                "eigene Einstellungen"
            } else {
                "wie allgemein"
            };
            self.text(state, R::new(130.0, y, 140.0, 44.0), &self.f_value, MUTED, 1.0);
            if self.button(80 + row as u32, R::new(282.0, y + 7.0, 96.0, 30.0), "Bearbeiten", 0) {
                self.begin_edit(i);
                return;
            }
            if self.button(90 + row as u32 + 10, R::new(382.0, y + 7.0, 30.0, 30.0), "×", 0) {
                self.set(|c| {
                    c.profiles.remove(i);
                });
                return;
            }
            y += step;
        }
        if pages > 1 {
            if self.button(78, R::new(150.0, y + 6.0, 30.0, 30.0), "‹", 0) {
                self.sel_profile = (page + pages - 1) % pages;
            }
            self.text(&format!("{}/{}", page + 1, pages), R::new(182.0, y, 76.0, 42.0), &self.f_center, MUTED, 1.0);
            if self.button(79, R::new(260.0, y + 6.0, 30.0, 30.0), "›", 0) {
                self.sel_profile = (page + 1) % pages;
            }
        }
    }

    /// Programme tab while one program is being edited.
    unsafe fn edit_programs_tab(&mut self, i: usize, mut y: f32, step: f32) {
        let Some(g) = self.global.clone() else { return };
        let Some(p) = g.profiles.get(i).cloned() else { return };
        self.row_label(y, "Lyrics hier");
        if let Some(k) = self.segmented(74, R::new(190.0, y + 4.0, 224.0, 34.0), &["Anzeigen", "Ausblenden"], Some(p.hide as usize)) {
            if let Some(g) = &mut self.global {
                g.profiles[i].hide = k == 1;
                self.changed = true;
            }
        }
        y += step;
        self.row_label(y, "Einstellungen");
        if p.settings.is_some() {
            if self.button(75, R::new(264.0, y + 5.0, 150.0, 32.0), "Wie allgemein", 0) {
                self.reset_profile(i);
            }
        } else {
            self.text("wie allgemein", R::new(190.0, y, 224.0, 42.0), &self.f_value, MUTED, 1.0);
        }
        y += step;
        if self.button(76, R::new(190.0, y + 5.0, 224.0, 32.0), "Zurück zu allgemein", 1) {
            self.end_edit();
        }
    }

    /// Drops the program's own settings; it follows the general settings again.
    fn reset_profile(&mut self, i: usize) {
        if let Some(g) = &mut self.global {
            if let Some(p) = g.profiles.get_mut(i) {
                p.settings = None;
            }
            let g2 = g.clone();
            self.cfg = g2.with_profile(g2.profiles.get(i));
            self.preview = None;
            self.changed = true;
        }
    }

    // ------------------------------------------------------------------ main pass

    fn set(&mut self, f: impl FnOnce(&mut Config)) {
        let before = self.cfg.clone();
        f(&mut self.cfg);
        self.cfg = self.cfg.clone().sanitize();
        if self.cfg != before {
            self.changed = true;
            // Editing a program: its profile keeps a full copy of the tab settings.
            if let (Some(i), Some(g)) = (self.editing, &mut self.global) {
                if let Some(p) = g.profiles.get_mut(i) {
                    p.settings = Some(ProfileSettings::from_config(&self.cfg));
                }
            }
        }
    }

    fn draw(&mut self, now: Instant, present: bool) {
        unsafe {
            self.hand = false;
            let dc = self.gfx.dc.clone();
            dc.BeginDraw();
            dc.SetTransform(&Matrix3x2 { M11: self.k, M12: 0.0, M21: 0.0, M22: self.k, M31: 0.0, M32: 0.0 });
            dc.Clear(Some(&crate::gfx::rgb(BG, 1.0)));

            let card = R::new(16.0, 16.0, W - 32.0, 150.0);
            self.draw_preview(card, now);
            // Which program is being edited (nothing for the general settings).
            if let Some(name) = self.editing.and_then(|i| self.global.as_ref()?.profiles.get(i).map(|p| p.app.clone())) {
                let tw = (name.chars().count() as f32 * 8.0 + 60.0).clamp(100.0, 260.0);
                let pill = R::new(card.x, card.y, tw, 28.0);
                self.fill(pill, 0.0, ACCENT, 1.0);
                self.text(&name.to_uppercase(), R::new(pill.x + 10.0, pill.y, pill.w - 38.0, pill.h), &self.f_bold, INK, 1.0);
                let x = R::new(pill.x + pill.w - 28.0, pill.y, 28.0, 28.0);
                let over = self.hot(95, x);
                if over {
                    self.fill(x, 0.0, INK, 0.15);
                }
                self.text("×", x, &self.f_center, INK, 1.0);
                if over && self.released && self.active == Some(95) {
                    self.end_edit();
                }
            }

            // Tabs
            let tabs = if self.editing.is_some() { TABS_EDIT } else { TABS };
            if let Some(i) = self.segmented(1, R::new(16.0, 180.0, W - 32.0, 36.0), tabs, Some(self.tab)) {
                if i != self.tab {
                    self.tab = i;
                    self.picker = None;
                    self.color_edit = None;
                    self.cycle_start = now;
                }
            }

            let mut y = 228.0;
            let step = 44.0;
            match self.tab {
                0 => {
                    // Font picker
                    self.row_label(y, "Schrift");
                    let cur = FONTS.iter().position(|f| *f == self.cfg.font);
                    if self.button(20, R::new(190.0, y + 6.0, 30.0, 30.0), "‹", 0) {
                        let i = cur.map(|i| (i + FONTS.len() - 1) % FONTS.len()).unwrap_or(0);
                        self.set(|c| c.font = FONTS[i].into());
                    }
                    if self.button(21, R::new(384.0, y + 6.0, 30.0, 30.0), "›", 0) {
                        let i = cur.map(|i| (i + 1) % FONTS.len()).unwrap_or(0);
                        self.set(|c| c.font = FONTS[i].into());
                    }
                    let name = self.cfg.font.clone();
                    if let Some(ff) = self.font_format(&name) {
                        let short = name.replace(" Variable Display", "");
                        self.text(&short, R::new(222.0, y, 160.0, 42.0), &ff, TEXT, 1.0);
                    }
                    y += step;

                    self.row_label(y, "Stärke");
                    let wsel = match self.cfg.font_weight {
                        0..=499 => 0,
                        500..=649 => 1,
                        _ => 2,
                    };
                    if let Some(i) = self.segmented(2, R::new(190.0, y + 4.0, 224.0, 34.0), &["Normal", "Halbfett", "Fett"], Some(wsel)) {
                        self.set(|c| c.font_weight = [400, 600, 750][i]);
                    }
                    y += step;

                    let v = self.cfg.size;
                    if let Some(nv) = self.slider(3, y, "Größe", v, 0.015, 0.07, 0.001, &pct(v)) {
                        self.set(|c| c.size = nv);
                    }
                    y += step;

                    let on = self.cfg.shadow;
                    if self.toggle(5, y, "Schatten", on) {
                        self.set(|c| c.shadow = !on);
                    }
                    y += step;

                    let on = self.cfg.outline;
                    if self.toggle(6, y, "Kontur", on) {
                        self.set(|c| c.outline = !on);
                    }
                }
                1 => self.colors_tab(y, step),
                2 => {
                    self.row_label(y, "Stil");
                    let cur = config::STYLES.iter().position(|s| *s == self.cfg.style).unwrap_or(0);
                    let n = config::STYLES.len();
                    if self.button(43, R::new(190.0, y + 6.0, 30.0, 30.0), "‹", 0) {
                        self.set(|c| c.style = config::STYLES[(cur + n - 1) % n].into());
                        self.cycle_start = now;
                    }
                    if self.button(44, R::new(384.0, y + 6.0, 30.0, 30.0), "›", 0) {
                        self.set(|c| c.style = config::STYLES[(cur + 1) % n].into());
                        self.cycle_start = now;
                    }
                    let label = ["Verlauf", "Schreibmaschine", "Wörter einfliegen", "Welle", "Ganzer Satz"][cur.min(4)];
                    self.text(label, R::new(222.0, y, 160.0, 42.0), &self.f_center, TEXT, 1.0);
                    y += step;
                    let on = self.cfg.pulse_and_color;
                    if self.toggle(40, y, "Pulsieren und Farbe", on) {
                        self.set(|c| c.pulse_and_color = !on);
                    }
                    y += step;
                    let v = self.cfg.lead_ms as f32;
                    if let Some(nv) = self.slider(41, y, "Vorlauf", v, 0.0, 1000.0, 50.0, &format!("{} ms", v as i64)) {
                        self.set(|c| c.lead_ms = nv as i64);
                    }
                    y += step;
                    let on = self.cfg.next_line;
                    if self.toggle(42, y, "Nächste Zeile darunter", on) {
                        self.set(|c| c.next_line = !on);
                    }
                    y += step;
                    // Global only (not per program).
                    if self.editing.is_none() {
                        self.row_label(y, "Aktueller Song");
                        if self.button(48, R::new(264.0, y + 5.0, 150.0, 32.0), "Synchronisieren", 0) {
                            self.want_sync = true;
                        }
                        y += step;
                        let on = self.cfg.auto_sync;
                        if self.toggle(47, y, "Auto-Abgleich (experimentell)", on) {
                            self.set(|c| c.auto_sync = !on);
                        }
                        y += step;
                    }
                    let on = self.cfg.show_title;
                    if self.toggle(45, y, "Titel beim Songstart", on) {
                        self.set(|c| c.show_title = !on);
                    }
                    if on {
                        y += step;
                        self.row_label(y, "Titel-Position");
                        let opts = ["zufall", "mitte", "oben"];
                        let sel = opts.iter().position(|o| *o == self.cfg.title_position);
                        if let Some(i) = self.segmented(46, R::new(190.0, y + 4.0, 224.0, 34.0), &["Zufällig", "Mitte", "Oben"], sel) {
                            self.set(|c| c.title_position = opts[i].into());
                        }
                    }
                }
                3 => {
                    self.row_label(y, "Monitor");
                    let n = self.monitors.min(4);
                    let mut items: Vec<String> = vec!["Aktives Fenster".into()];
                    for i in 1..=n {
                        items.push(i.to_string());
                    }
                    let refs: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
                    let sel = Some((self.cfg.monitor as usize).min(n as usize));
                    let mut wts = vec![2.6f32];
                    wts.extend(std::iter::repeat_n(1.0, n as usize));
                    if let Some(i) = self.segmented_w(50, R::new(150.0, y + 4.0, 264.0, 34.0), &refs, sel, &wts) {
                        self.set(|c| c.monitor = i as u32);
                    }
                    y += step;
                    let v = self.cfg.max_width;
                    if let Some(nv) = self.slider(51, y, "Satzbreite", v, 0.2, 0.7, 0.01, &pct(v)) {
                        self.set(|c| c.max_width = nv);
                    }
                    y += step;
                    let v = self.cfg.zones.center_width;
                    if let Some(nv) = self.slider(52, y, "Mitte frei", v, 0.0, 0.6, 0.01, &pct(v)) {
                        self.set(|c| {
                            c.zones.center_width = nv;
                            c.zones.center_height = nv;
                        });
                    }
                    y += step;
                    let v = self.cfg.zones.bottom;
                    if let Some(nv) = self.slider(53, y, "Unten frei", v, 0.0, 0.45, 0.01, &pct(v)) {
                        self.set(|c| c.zones.bottom = nv);
                    }
                    y += step;
                    let v = self.cfg.zones.margin;
                    if let Some(nv) = self.slider(54, y, "Rand", v, 0.0, 0.12, 0.005, &pct(v)) {
                        self.set(|c| c.zones.margin = nv);
                    }
                    y += step;
                    let v = self.cfg.zones.min_distance;
                    if let Some(nv) = self.slider(55, y, "Abstand", v, 0.0, 0.5, 0.01, &pct(v)) {
                        self.set(|c| c.zones.min_distance = nv);
                    }
                    y += step;
                    self.row_label(y, "Eigene Sperrflächen");
                    let n = self.cfg.zones.areas.len();
                    self.text(&n.to_string(), R::new(180.0, y, 70.0, 42.0), &self.f_value, MUTED, 1.0);
                    if self.button(56, R::new(264.0, y + 5.0, 150.0, 32.0), "Einzeichnen", 1) {
                        self.want_editor = true;
                    }
                }
                4 => self.programs_tab(y, step),
                _ => {
                    self.row_label(y, "Zeichnen mit");
                    let sel = Some(if self.cfg.gpu { 1 } else { 0 });
                    if let Some(i) = self.segmented(60, R::new(190.0, y + 4.0, 224.0, 34.0), &["Prozessor", "Grafikkarte"], sel) {
                        self.set(|c| c.gpu = i == 1);
                    }
                    y += step;
                    let on = self.autostart;
                    if self.toggle(61, y, "Mit Windows starten", on) {
                        crate::tray::set_autostart(!on);
                        self.autostart = crate::tray::autostart_enabled();
                    }
                    y += step;
                    // Version and updates.
                    self.row_label(y, &format!("Version {}", crate::updater::VERSION));
                    let (status, avail) = self.update_info.clone();
                    match avail {
                        Some(v) => {
                            if self.button(69, R::new(244.0, y + 5.0, 170.0, 32.0), &format!("Update {v} installieren"), 1) {
                                self.want_update = Some(true);
                            }
                        }
                        None => {
                            self.text(&status, R::new(130.0, y, 110.0, 42.0), &self.f_value, MUTED, 1.0);
                            if self.button(69, R::new(304.0, y + 5.0, 110.0, 32.0), "Jetzt prüfen", 0) {
                                self.want_update = Some(false);
                            }
                        }
                    }
                    y += step;
                    let on = self.cfg.auto_update;
                    if self.toggle(70, y, "Automatisch nach Updates suchen", on) {
                        self.set(|c| c.auto_update = !on);
                    }
                    y += step;
                    self.row_label(y, "Dateien");
                    if self.button(62, R::new(190.0, y + 5.0, 110.0, 32.0), "Einstellungen", 0) {
                        crate::tray::open_path(&config::config_path());
                    }
                    if self.button(63, R::new(304.0, y + 5.0, 110.0, 32.0), "LRC-Ordner", 0) {
                        crate::tray::open_path(&config::lrc_dir());
                    }
                    y += step;
                    // Players: Spotify, browsers (YouTube Music etc.), other music apps.
                    self.row_label(y, "Player");
                    for (gi, (label, keys)) in PLAYER_GROUPS.iter().enumerate() {
                        let on = keys.iter().any(|k| self.cfg.players.iter().any(|p| p == k));
                        let r = R::new(150.0 + gi as f32 * 90.0, y + 5.0, 84.0, 32.0);
                        let id = 65 + gi as u32;
                        let over = self.hot(id, r);
                        if over && self.released && self.active == Some(id) {
                            self.set(|c| {
                                if on {
                                    c.players.retain(|p| !keys.contains(&p.as_str()));
                                } else {
                                    for k in keys.iter() {
                                        if !c.players.iter().any(|p| p == k) {
                                            c.players.push(k.to_string());
                                        }
                                    }
                                }
                            });
                        }
                        let on = keys.iter().any(|k| self.cfg.players.iter().any(|p| p == k));
                        if on {
                            self.fill(r, 3.0, CARD_HI, 1.0);
                            self.fill(R::new(r.x + 6.0, r.y + r.h - 3.0, r.w - 12.0, 2.0), 0.0, ACCENT, 1.0);
                        } else if over {
                            self.fill(r, 3.0, CARD, 1.0);
                        }
                        self.stroke(r, 3.0, LINE, 1.0, 1.0);
                        self.text(label, r, &self.f_center, if on { TEXT } else { MUTED }, 1.0);
                    }
                    y += step;
                    // Re-read the driver state on entering the tab, and every second while a change is pending.
                    let pending = self.nv_pending_until.map(|t| now < t).unwrap_or(false);
                    let stale = self.nv_checked.map(|t| now.duration_since(t).as_millis() > if pending { 1000 } else { 5000 }).unwrap_or(true);
                    if stale {
                        self.nv = crate::nvidia::status();
                        self.nv_checked = Some(now);
                    }
                    if let Some(on) = self.nv {
                        if self.toggle(64, y, "Minecraft-Vollbild (NVIDIA)", on) {
                            match crate::nvidia::set(!on) {
                                crate::nvidia::SetResult::Done => crate::log("nvidia: changed directly"),
                                crate::nvidia::SetResult::NeedsAdmin => {
                                    crate::log("nvidia: asking for admin rights");
                                    crate::nvidia::set_elevated(!on);
                                }
                                crate::nvidia::SetResult::Failed(e) => crate::log(&format!("nvidia: failed {e}")),
                            }
                            self.nv_checked = None;
                            self.nv_pending_until = Some(now + std::time::Duration::from_secs(20));
                        }
                    }
                }
            }

            // Footer
            self.brush.SetColor(&crate::gfx::rgb(LINE, 1.0));
            dc.DrawLine(Vector2 { X: 16.0, Y: H - 62.0 }, Vector2 { X: W - 16.0, Y: H - 62.0 }, &self.brush, 1.0, None);
            if self.reset_armed.map(|t| now.duration_since(t).as_secs() >= 3).unwrap_or(false) {
                self.reset_armed = None;
            }
            let armed = self.reset_armed.is_some();
            if self.button(90, R::new(16.0, H - 48.0, 170.0, 34.0), if armed { "Wirklich zurücksetzen?" } else { "Zurücksetzen" }, if armed { 2 } else { 0 }) {
                if armed {
                    self.reset_armed = None;
                    if let Some(i) = self.editing {
                        // Editing a program: back to the general settings for it.
                        self.reset_profile(i);
                    } else {
                        // Keep the per-program profiles; reset everything else.
                        let mut d = Config::default();
                        d.profiles = self.cfg.profiles.clone();
                        if d != self.cfg {
                            self.cfg = d;
                            self.changed = true;
                        }
                    }
                } else {
                    self.reset_armed = Some(now);
                }
            }
            if self.button(91, R::new(W - 16.0 - 120.0, H - 48.0, 120.0, 34.0), "Fertig", 1) {
                push(Ev::Close);
            }

            let _ = dc.EndDraw(None, None);
            if present {
                let _ = self.swap.Present(1, DXGI_PRESENT(0));
                self.last_draw = Some(now);
            }
            HAND.with(|h| h.set(self.hand));
        }
    }
}
