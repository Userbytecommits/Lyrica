//! Sync a song by hand: while it plays, press Space (or click) when each line starts.
//! The taps become an .lrc file in the user's LRC folder, which Lyrica then prefers.

use crate::gfx::{color, rgb, Gfx};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Vector2};

const W: f32 = 480.0;
const H: f32 = 380.0;
const BG: u32 = 0x1A1917;
const CARD: u32 = 0x22211E;
const CARD_HI: u32 = 0x2C2A26;
const LINE: u32 = 0x3A3833;
const TEXT: u32 = 0xECE8E1;
const MUTED: u32 = 0x8E8A82;
const ACCENT: u32 = 0xE5A13A;
const INK: u32 = 0x1A1714;
/// Typical reaction delay of a tap; taps are moved earlier by this much.
const REACTION_MS: i64 = 120;

enum Ev {
    Move(f32, f32),
    Down,
    Up,
    Tap,
    Undo,
    Save,
    Close,
    Paint,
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
            push(Ev::Move(x, y));
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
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
        WM_KEYDOWN => {
            // Ignore auto-repeat (bit 30) so holding Space does not tap many lines.
            let repeat = (lp.0 >> 30) & 1 == 1;
            match wp.0 as u16 {
                k if k == VK_SPACE.0 && !repeat => push(Ev::Tap),
                k if k == VK_BACK.0 => push(Ev::Undo),
                k if k == VK_RETURN.0 => push(Ev::Save),
                k if k == VK_ESCAPE.0 => push(Ev::Close),
                _ => {}
            }
            LRESULT(0)
        }
        WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
            let id = if HAND.with(|h| h.get()) { IDC_HAND } else { IDC_ARROW };
            if let Ok(c) = LoadCursorW(None, id) {
                SetCursor(Some(c));
            }
            LRESULT(1)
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
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[derive(Clone, Copy)]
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

pub enum Out {
    Nothing,
    /// Finished LRC text to store.
    Save(String),
    Closed,
}

pub struct SyncWindow {
    hwnd: HWND,
    gfx: Gfx,
    swap: IDXGISwapChain1,
    _target: ID2D1Bitmap1,
    k: f32,
    brush: ID2D1SolidColorBrush,
    f_small: IDWriteTextFormat,
    f_line: IDWriteTextFormat,
    f_big: IDWriteTextFormat,
    f_btn: IDWriteTextFormat,
    f_small_center: IDWriteTextFormat,
    title: String,
    artist: String,
    lines: Vec<String>,
    taps: Vec<i64>,
    mouse: (f32, f32),
    pressed: Option<u8>,
    hand: bool,
}

impl Drop for SyncWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        EVENTS.with(|q| q.borrow_mut().clear());
        HAND.with(|h| h.set(false));
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// Text currently on the clipboard (CF_UNICODETEXT), if any.
fn clipboard_text(owner: HWND) -> Option<String> {
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        OpenClipboard(Some(owner)).ok()?;
        let res = (|| {
            let h = GetClipboardData(CF_UNICODETEXT).ok()?;
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if p.is_null() {
                return None;
            }
            let mut n = 0usize;
            while *p.add(n) != 0 && n < 1_000_000 {
                n += 1;
            }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            let _ = GlobalUnlock(g);
            Some(text)
        })();
        let _ = CloseClipboard();
        res
    }
}

fn fmt_time(ms: i64) -> String {
    let ms = ms.max(0);
    format!("{}:{:02}.{}", ms / 60_000, (ms / 1000) % 60, (ms / 100) % 10)
}

impl SyncWindow {
    pub fn open(title: &str, artist: &str, lines: Vec<String>, gpu: bool) -> windows::core::Result<Self> {
        unsafe {
            let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
            let icon = crate::tray::make_icon();
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: hinst,
                hIcon: icon,
                hIconSm: icon,
                lpszClassName: w!("LyricaSync"),
                ..Default::default()
            };
            RegisterClassExW(&class);
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut mi);
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let k = dx as f32 / 96.0;
            let mut r = RECT { left: 0, top: 0, right: (W * k).round() as i32, bottom: (H * k).round() as i32 };
            let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), dx);
            let (ww, wh) = (r.right - r.left, r.bottom - r.top);
            let wa = mi.rcWork;
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("LyricaSync"),
                &HSTRING::from(format!("Lyrica – Synchronisieren: {title}")),
                style,
                wa.left + ((wa.right - wa.left) - ww) / 2,
                wa.top + ((wa.bottom - wa.top) - wh) / 2,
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
            let (pw, ph) = ((cr.right - cr.left).max(1) as u32, (cr.bottom - cr.top).max(1) as u32);
            let gfx = Gfx::new(gpu)?;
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
            let target = gfx.target_for(&swap, D2D1_ALPHA_MODE_IGNORE)?;
            gfx.dc.SetTarget(&target);
            let brush = gfx.dc.CreateSolidColorBrush(&color(1.0, 1.0, 1.0, 1.0), None)?;
            let mk = |size: f32, weight: DWRITE_FONT_WEIGHT, align: DWRITE_TEXT_ALIGNMENT, wrap: bool| -> windows::core::Result<IDWriteTextFormat> {
                let f = gfx.dwrite.CreateTextFormat(if weight.0 >= 600 { w!("Bahnschrift") } else { w!("Segoe UI Variable Text") }, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!(""))?;
                f.SetTextAlignment(align)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                f.SetWordWrapping(if wrap { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP })?;
                if !wrap {
                    let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                    let _ = f.SetTrimming(&trim, None);
                }
                Ok(f)
            };
            let s = SyncWindow {
                hwnd,
                f_small: mk(12.5, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, false)?,
                f_line: mk(14.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_LEADING, false)?,
                f_big: mk(20.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_LEADING, true)?,
                f_btn: mk(13.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER, false)?,
                f_small_center: mk(12.5, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_CENTER, false)?,
                gfx,
                swap,
                _target: target,
                k,
                brush,
                title: title.to_string(),
                artist: artist.to_string(),
                lines,
                taps: Vec::new(),
                mouse: (-1.0, -1.0),
                pressed: None,
                hand: false,
            };
            // Test hook shared with the settings window: open at x,y without taking focus.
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

    pub fn focus(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    fn lrc(&self) -> String {
        let mut out = format!("[ti:{}]\n[ar:{}]\n[by:Lyrica]\n", self.title, self.artist);
        for (t, line) in self.taps.iter().zip(&self.lines) {
            let ms = (*t).max(0);
            out.push_str(&format!("[{:02}:{:02}.{:02}]{}\n", ms / 60_000, (ms / 1000) % 60, (ms / 10) % 100, line));
        }
        out
    }

    fn buttons(&self) -> [(u8, R, &'static str); 4] {
        let y = H - 54.0;
        [
            (1, R::new(16.0, y, 100.0, 36.0), "Zurück"),
            (2, R::new(124.0, y, 100.0, 36.0), "Von vorn"),
            (3, R::new(W - 16.0 - 120.0 - 8.0 - 110.0, y, 110.0, 36.0), "Abbrechen"),
            (4, R::new(W - 16.0 - 120.0, y, 120.0, 36.0), "Speichern"),
        ]
    }

    fn paste_button(&self) -> R {
        if self.lines.is_empty() {
            R::new(W / 2.0 - 110.0, 140.0, 220.0, 40.0)
        } else {
            R::new(W - 16.0 - 150.0, 46.0 - 34.0, 150.0, 28.0)
        }
    }

    fn tap_button(&self) -> R {
        R::new(16.0, H - 118.0, W - 32.0, 52.0)
    }

    /// `pos_ms`: current playback position of the song (no offsets applied).
    pub fn frame(&mut self, pos_ms: Option<i64>) -> Out {
        let events: Vec<Ev> = EVENTS.with(|q| q.borrow_mut().drain(..).collect());
        let mut action: Option<u8> = None;
        for ev in events {
            match ev {
                Ev::Move(x, y) => self.mouse = (x / self.k, y / self.k),
                Ev::Down => {
                    self.pressed = if self.paste_button().has(self.mouse) {
                        Some(5)
                    } else if self.tap_button().has(self.mouse) && !self.lines.is_empty() {
                        Some(9)
                    } else {
                        self.buttons().iter().find(|b| b.1.has(self.mouse)).map(|b| b.0)
                    };
                    // Tapping reacts on press, not release: timing matters.
                    if self.pressed == Some(9) {
                        action = Some(9);
                    }
                }
                Ev::Up => {
                    if let Some(id) = self.pressed.take() {
                        if id == 5 && self.paste_button().has(self.mouse) {
                            action = Some(5);
                        } else if id != 9 && self.buttons().iter().any(|b| b.0 == id && b.1.has(self.mouse)) {
                            action = Some(id);
                        }
                    }
                }
                Ev::Tap => action = Some(9),
                Ev::Undo => action = Some(1),
                Ev::Save => action = Some(4),
                Ev::Close => action = Some(3),
                Ev::Paint => {}
            }
            match action.take() {
                Some(9) => {
                    if let Some(p) = pos_ms {
                        if self.taps.len() < self.lines.len() {
                            let t = (p - REACTION_MS).max(self.taps.last().copied().unwrap_or(0));
                            self.taps.push(t);
                        }
                    }
                }
                Some(1) => {
                    self.taps.pop();
                }
                Some(2) => self.taps.clear(),
                Some(5) => {
                    // Lyrics copied from a website: one line per lyric line.
                    if let Some(t) = clipboard_text(self.hwnd) {
                        let lines = crate::lyrics::plain_lines(&t);
                        if !lines.is_empty() {
                            self.lines = lines;
                            self.taps.clear();
                        }
                    }
                }
                Some(3) => return Out::Closed,
                Some(4) => {
                    if !self.taps.is_empty() {
                        return Out::Save(self.lrc());
                    }
                }
                _ => {}
            }
        }
        self.draw(pos_ms);
        Out::Nothing
    }

    fn f_small_c(&self) -> IDWriteTextFormat {
        self.f_small_center.clone()
    }

    unsafe fn fill(&self, r: R, rad: f32, c: u32, a: f32) {
        self.brush.SetColor(&rgb(c, a));
        let rad = rad.min(3.0);
        self.gfx.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: rad, radiusY: rad }, &self.brush);
    }

    unsafe fn text(&self, s: &str, r: R, f: &IDWriteTextFormat, c: u32, a: f32) {
        self.brush.SetColor(&rgb(c, a));
        let rt: &ID2D1RenderTarget = &self.gfx.dc;
        rt.DrawText(&wide(s), f, &r.d2d(), &self.brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
    }

    fn draw(&mut self, pos_ms: Option<i64>) {
        unsafe {
            let dc = self.gfx.dc.clone();
            self.hand = false;
            dc.BeginDraw();
            dc.SetTransform(&Matrix3x2 { M11: self.k, M12: 0.0, M21: 0.0, M22: self.k, M31: 0.0, M32: 0.0 });
            dc.Clear(Some(&rgb(BG, 1.0)));
            let head = if self.artist.is_empty() { self.title.clone() } else { format!("{} – {}", self.title, self.artist) };
            self.text(&head, R::new(20.0, 10.0, W - 160.0, 26.0), &self.f_small, MUTED, 1.0);
            let pos = pos_ms.map(fmt_time).unwrap_or_else(|| "–".into());
            let count = format!("{}  ·  {} / {}", pos, self.taps.len(), self.lines.len());
            let fr = R::new(W - 360.0, 10.0, 170.0, 26.0);
            let rt: &ID2D1RenderTarget = &dc;
            self.brush.SetColor(&rgb(MUTED, 1.0));
            let f = &self.f_small;
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
            rt.DrawText(&wide(&count), f, &fr.d2d(), &self.brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);

            // Previous (tapped), current (to tap), following lines.
            let cur = self.taps.len();
            let card = R::new(16.0, 44.0, W - 32.0, H - 44.0 - 128.0);
            self.fill(card, 10.0, CARD, 1.0);
            if cur > 0 {
                let t = self.taps[cur - 1];
                self.text(&fmt_time(t), R::new(30.0, 52.0, 70.0, 26.0), &self.f_small, ACCENT, 1.0);
                self.text(&self.lines[cur - 1], R::new(100.0, 52.0, W - 140.0, 26.0), &self.f_line, MUTED, 1.0);
            }
            let pb = self.paste_button();
            let over_p = pb.has(self.mouse);
            self.hand |= over_p;
            if self.lines.is_empty() {
                self.text("Kein Text gefunden", R::new(42.0, 80.0, W - 84.0, 50.0), &self.f_big, TEXT, 1.0);
                self.fill(pb, 3.0, ACCENT, if over_p { 1.0 } else { 0.92 });
                self.text("Text aus Zwischenablage", pb, &self.f_btn, INK, 1.0);
            } else if cur < self.lines.len() {
                self.fill(R::new(28.0, 86.0, 4.0, 62.0), 2.0, ACCENT, 1.0);
                self.text(&self.lines[cur], R::new(42.0, 84.0, W - 84.0, 66.0), &self.f_big, TEXT, 1.0);
                for (j, line) in self.lines.iter().skip(cur + 1).take(2).enumerate() {
                    self.text(line, R::new(42.0, 156.0 + j as f32 * 26.0, W - 84.0, 24.0), &self.f_line, MUTED, 0.8 - j as f32 * 0.25);
                }
            } else {
                self.text("Alle Zeilen gesetzt", R::new(42.0, 84.0, W - 84.0, 66.0), &self.f_big, TEXT, 1.0);
            }
            if !self.lines.is_empty() {
                self.fill(pb, 7.0, if over_p { CARD_HI } else { CARD }, 1.0);
                self.text("Text einfügen", pb, &self.f_small_c(), TEXT, 0.9);
            }

            // Big tap button (also Space).
            let tb = self.tap_button();
            let over = tb.has(self.mouse);
            self.hand |= over;
            let done = cur >= self.lines.len() || self.lines.is_empty();
            let flash = self.pressed == Some(9);
            self.fill(tb, 10.0, if flash { ACCENT } else if over && !done { CARD_HI } else { CARD }, if done { 0.5 } else { 1.0 });
            self.brush.SetColor(&rgb(if flash { ACCENT } else { LINE }, 1.0));
            dc.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: tb.d2d(), radiusX: 3.0, radiusY: 3.0 }, &self.brush, 1.0, None);
            self.text("Leertaste", tb, &self.f_btn, if flash { INK } else { TEXT }, if done { 0.5 } else { 1.0 });

            for (id, r, label) in self.buttons() {
                let over = r.has(self.mouse);
                self.hand |= over;
                let enabled = match id {
                    1 | 2 | 4 => !self.taps.is_empty(),
                    _ => true,
                };
                let (bg, fg) = if id == 4 { (ACCENT, INK) } else { (if over { CARD_HI } else { CARD }, TEXT) };
                self.fill(r, 8.0, bg, if enabled { 1.0 } else { 0.4 });
                self.text(label, r, &self.f_btn, fg, if enabled { 1.0 } else { 0.5 });
            }
            let _ = dc.EndDraw(None, None);
            let _ = self.swap.Present(1, DXGI_PRESENT(0));
            HAND.with(|h| h.set(self.hand));
            let _ = Vector2 { X: 0.0, Y: 0.0 };
        }
    }
}
