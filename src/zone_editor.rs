//! Full-screen editor on the real monitor: drag red boxes where lyrics must not appear.
//! Drag on empty space = new box, drag a box = move, corner handle = resize, × or right click = delete.

use crate::config::{Area, Zones};
use crate::gfx::{color, rgb, Gfx};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Vector2;

const RED: u32 = 0xD9534F;
const ACCENT: u32 = 0xE5A13A;
const INK: u32 = 0x1A1714;
const CARD: u32 = 0x22211E;
const CARD_HI: u32 = 0x2C2A26;
const LINE: u32 = 0x3A3833;
const TEXT: u32 = 0xECE8E1;

enum Ev {
    Move(f32, f32),
    Down,
    Up,
    Right,
    Close,
}

#[derive(Clone, Copy, PartialEq)]
enum Cur {
    Cross,
    Hand,
    Size,
    Move,
}

thread_local! {
    static EVENTS: RefCell<VecDeque<Ev>> = RefCell::new(VecDeque::new());
    static CURSOR: Cell<Cur> = const { Cell::new(Cur::Cross) };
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
        WM_RBUTTONUP => {
            push(Ev::Move(x, y));
            push(Ev::Right);
            LRESULT(0)
        }
        WM_KEYDOWN if wp.0 as u16 == VK_ESCAPE.0 || wp.0 as u16 == VK_RETURN.0 => {
            push(Ev::Close);
            LRESULT(0)
        }
        WM_CLOSE => {
            push(Ev::Close);
            LRESULT(0)
        }
        WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
            let id = match CURSOR.with(|c| c.get()) {
                Cur::Cross => IDC_CROSS,
                Cur::Hand => IDC_HAND,
                Cur::Size => IDC_SIZENWSE,
                Cur::Move => IDC_SIZEALL,
            };
            if let Ok(c) = LoadCursorW(None, id) {
                SetCursor(Some(c));
            }
            LRESULT(1)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_ACTIVATE as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

#[derive(Clone, Copy)]
enum Drag {
    None,
    New(f32, f32),
    Move(usize, f32, f32),
    Resize(usize),
    Button(u8),
}

pub enum Out {
    Nothing,
    Changed(Vec<Area>),
    Closed,
}

pub struct ZoneEditor {
    hwnd: HWND,
    gfx: Gfx,
    swap: IDXGISwapChain1,
    _target: ID2D1Bitmap1,
    _dcomp_target: IDCompositionTarget,
    _visual: IDCompositionVisual,
    dcomp: IDCompositionDevice,
    brush: ID2D1SolidColorBrush,
    font: IDWriteTextFormat,
    big: IDWriteTextFormat,
    w: f32,
    h: f32,
    k: f32,
    zones: Zones,
    areas: Vec<Area>,
    mouse: (f32, f32),
    drag: Drag,
    dirty: bool,
    monitor_index: usize,
    monitors: Vec<RECT>,
}

impl Drop for ZoneEditor {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        EVENTS.with(|q| q.borrow_mut().clear());
    }
}

fn monitors() -> Vec<RECT> {
    unsafe extern "system" fn cb(h: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> windows::core::BOOL {
        let v = &mut *(lp.0 as *mut Vec<RECT>);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetMonitorInfoW(h, &mut mi).as_bool() {
            v.push(mi.rcMonitor);
        }
        windows::core::BOOL(1)
    }
    let mut v: Vec<RECT> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    // Left to right, like the monitor numbers people expect.
    v.sort_by_key(|r| (r.left, r.top));
    v
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

impl ZoneEditor {
    /// Opens on the monitor under the cursor.
    pub fn open(zones: &Zones, gpu: bool) -> windows::core::Result<Self> {
        let mons = monitors();
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let mut idx = mons.iter().position(|r| pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom).unwrap_or(0);
        // Test hook: LYRICA_EDITOR_MONITOR=n opens on monitor n (left to right) without taking focus.
        if let Some(n) = std::env::var("LYRICA_EDITOR_MONITOR").ok().and_then(|v| v.parse::<usize>().ok()) {
            idx = n.min(mons.len().saturating_sub(1));
        }
        Self::open_on(zones, gpu, mons, idx)
    }

    fn open_on(zones: &Zones, gpu: bool, mons: Vec<RECT>, idx: usize) -> windows::core::Result<Self> {
        unsafe {
            let r = mons.get(idx).copied().unwrap_or(RECT { left: 0, top: 0, right: 1920, bottom: 1080 });
            let (w, h) = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
            let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: hinst,
                lpszClassName: w!("LyricaZoneEditor"),
                ..Default::default()
            };
            RegisterClassExW(&class);
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP,
                w!("LyricaZoneEditor"),
                w!("Lyrica – Sperrflächen"),
                WS_POPUP,
                r.left,
                r.top,
                w as i32,
                h as i32,
                None,
                None,
                Some(hinst),
                None,
            )?;
            let gfx = Gfx::new(gpu)?;
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let swap = factory.CreateSwapChainForComposition(&gfx.d3d, &desc, None)?;
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&gfx.dxgi)?;
            let dcomp_target = dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = dcomp.CreateVisual()?;
            visual.SetContent(&swap)?;
            dcomp_target.SetRoot(&visual)?;
            dcomp.Commit()?;
            let target = gfx.target_for(&swap, D2D1_ALPHA_MODE_PREMULTIPLIED)?;
            gfx.dc.SetTarget(&target);
            let brush = gfx.dc.CreateSolidColorBrush(&color(1.0, 1.0, 1.0, 1.0), None)?;
            let hmon = MonitorFromPoint(POINT { x: r.left + 1, y: r.top + 1 }, MONITOR_DEFAULTTONEAREST);
            let (mut dx, mut dy) = (96u32, 96u32);
            let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let k = dx as f32 / 96.0;
            let mk = |size: f32| -> windows::core::Result<IDWriteTextFormat> {
                let f = gfx.dwrite.CreateTextFormat(
                    w!("Bahnschrift"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size * k,
                    w!(""),
                )?;
                f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                Ok(f)
            };
            let font = mk(13.0)?;
            let big = mk(18.0)?;
            let ed = ZoneEditor {
                hwnd,
                gfx,
                swap,
                _target: target,
                _dcomp_target: dcomp_target,
                _visual: visual,
                dcomp,
                brush,
                font,
                big,
                w: w as f32,
                h: h as f32,
                k,
                zones: zones.clone(),
                areas: zones.areas.clone(),
                mouse: (-1.0, -1.0),
                drag: Drag::None,
                dirty: true,
                monitor_index: idx,
                monitors: mons,
            };
            if std::env::var("LYRICA_EDITOR_MONITOR").is_ok() {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }
            Ok(ed)
        }
    }

    // ---------------------------------------------------------------- geometry

    fn px(&self, a: &Area) -> (f32, f32, f32, f32) {
        (a.x * self.w, a.y * self.h, (a.x + a.w) * self.w, (a.y + a.h) * self.h)
    }

    fn close_btn(&self, a: &Area) -> (f32, f32, f32) {
        let (_, t, r, _) = self.px(a);
        let rad = 11.0 * self.k;
        (r - rad - 4.0 * self.k, t + rad + 4.0 * self.k, rad)
    }

    fn handle(&self, a: &Area) -> (f32, f32, f32, f32) {
        let (_, _, r, b) = self.px(a);
        let s = 14.0 * self.k;
        (r - s, b - s, r, b)
    }

    fn inside(p: (f32, f32), r: (f32, f32, f32, f32)) -> bool {
        p.0 >= r.0 && p.0 <= r.2 && p.1 >= r.1 && p.1 <= r.3
    }

    /// Toolbar buttons: (id, rect, label).
    fn buttons(&self) -> Vec<(u8, (f32, f32, f32, f32), &'static str)> {
        let k = self.k;
        let mut items: Vec<(u8, f32, &'static str)> = vec![(1, 130.0, "Alle löschen")];
        if self.monitors.len() > 1 {
            items.push((2, 150.0, "Anderer Monitor"));
        }
        items.push((3, 110.0, "Fertig"));
        let gap = 8.0 * k;
        let total: f32 = items.iter().map(|i| i.1 * k).sum::<f32>() + gap * (items.len() as f32 - 1.0);
        let mut x = (self.w - total) / 2.0;
        let y = 24.0 * k;
        items
            .into_iter()
            .map(|(id, bw, label)| {
                let r = (x, y, x + bw * k, y + 38.0 * k);
                x += bw * k + gap;
                (id, r, label)
            })
            .collect()
    }

    fn hit_area(&self) -> Option<usize> {
        (0..self.areas.len()).rev().find(|&i| Self::inside(self.mouse, self.px(&self.areas[i])))
    }

    fn on_close_btn(&self, i: usize) -> bool {
        let (cx, cy, r) = self.close_btn(&self.areas[i]);
        (self.mouse.0 - cx).powi(2) + (self.mouse.1 - cy).powi(2) <= (r + 2.0).powi(2)
    }

    fn to_area(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Area {
        let (l, r) = (x0.min(x1).clamp(0.0, self.w), x0.max(x1).clamp(0.0, self.w));
        let (t, b) = (y0.min(y1).clamp(0.0, self.h), y0.max(y1).clamp(0.0, self.h));
        Area { x: l / self.w, y: t / self.h, w: (r - l) / self.w, h: (b - t) / self.h }
    }

    // ---------------------------------------------------------------- input

    pub fn frame(&mut self, gpu: bool) -> Out {
        let events: Vec<Ev> = EVENTS.with(|q| q.borrow_mut().drain(..).collect());
        let before = self.areas.clone();
        let mut close = false;
        let mut switch = false;
        for ev in events {
            self.dirty = true;
            match ev {
                Ev::Move(x, y) => {
                    self.mouse = (x, y);
                    match self.drag {
                        Drag::Move(i, ox, oy) => {
                            let a = &mut self.areas[i];
                            a.x = ((x - ox) / self.w).clamp(0.0, 1.0 - a.w);
                            a.y = ((y - oy) / self.h).clamp(0.0, 1.0 - a.h);
                        }
                        Drag::Resize(i) => {
                            let a = &mut self.areas[i];
                            a.w = (x / self.w - a.x).clamp(0.01, 1.0 - a.x);
                            a.h = (y / self.h - a.y).clamp(0.01, 1.0 - a.y);
                        }
                        _ => {}
                    }
                }
                Ev::Down => {
                    if let Some((id, _, _)) = self.buttons().into_iter().find(|b| Self::inside(self.mouse, b.1)) {
                        self.drag = Drag::Button(id);
                    } else if let Some(i) = self.hit_area() {
                        if self.on_close_btn(i) {
                            self.drag = Drag::Button(100 + i as u8);
                        } else if Self::inside(self.mouse, self.handle(&self.areas[i])) {
                            self.drag = Drag::Resize(i);
                        } else {
                            let (l, t, _, _) = self.px(&self.areas[i]);
                            self.drag = Drag::Move(i, self.mouse.0 - l, self.mouse.1 - t);
                        }
                    } else {
                        self.drag = Drag::New(self.mouse.0, self.mouse.1);
                    }
                }
                Ev::Up => {
                    match self.drag {
                        Drag::New(x0, y0) => {
                            let min = 12.0 * self.k;
                            if (self.mouse.0 - x0).abs() >= min && (self.mouse.1 - y0).abs() >= min {
                                let a = self.to_area(x0, y0, self.mouse.0, self.mouse.1);
                                self.areas.push(a);
                            }
                        }
                        Drag::Button(id) => {
                            let over_same = match id {
                                1..=3 => self.buttons().into_iter().any(|b| b.0 == id && Self::inside(self.mouse, b.1)),
                                _ => {
                                    let i = (id - 100) as usize;
                                    i < self.areas.len() && self.on_close_btn(i)
                                }
                            };
                            if over_same {
                                match id {
                                    1 => self.areas.clear(),
                                    2 => switch = true,
                                    3 => close = true,
                                    _ => {
                                        self.areas.remove((id - 100) as usize);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                    self.drag = Drag::None;
                }
                Ev::Right => {
                    if let Some(i) = self.hit_area() {
                        self.areas.remove(i);
                    }
                }
                Ev::Close => close = true,
            }
        }
        self.update_cursor();
        if self.dirty {
            self.draw();
            self.dirty = false;
        }
        if switch {
            let next = (self.monitor_index + 1) % self.monitors.len().max(1);
            let mut z = self.zones.clone();
            z.areas = self.areas.clone();
            if let Ok(ed) = Self::open_on(&z, gpu, self.monitors.clone(), next) {
                *self = ed;
            }
        }
        if close {
            return Out::Closed;
        }
        if self.areas != before {
            // Also while dragging, so the overlay and the settings preview follow live.
            return Out::Changed(self.areas.clone());
        }
        Out::Nothing
    }

    fn update_cursor(&self) {
        let c = match self.drag {
            Drag::Move(..) => Cur::Move,
            Drag::Resize(_) => Cur::Size,
            Drag::Button(_) => Cur::Hand,
            Drag::New(..) => Cur::Cross,
            Drag::None => {
                if self.buttons().iter().any(|b| Self::inside(self.mouse, b.1)) {
                    Cur::Hand
                } else if let Some(i) = self.hit_area() {
                    if self.on_close_btn(i) {
                        Cur::Hand
                    } else if Self::inside(self.mouse, self.handle(&self.areas[i])) {
                        Cur::Size
                    } else {
                        Cur::Move
                    }
                } else {
                    Cur::Cross
                }
            }
        };
        CURSOR.with(|x| x.set(c));
    }

    // ---------------------------------------------------------------- drawing

    unsafe fn fill(&self, r: (f32, f32, f32, f32), rad: f32, c: u32, a: f32) {
        self.brush.SetColor(&rgb(c, a));
        let rr = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: r.0, top: r.1, right: r.2, bottom: r.3 }, radiusX: rad, radiusY: rad };
        self.gfx.dc.FillRoundedRectangle(&rr, &self.brush);
    }

    unsafe fn stroke(&self, r: (f32, f32, f32, f32), rad: f32, c: u32, a: f32, wd: f32) {
        self.brush.SetColor(&rgb(c, a));
        let rr = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: r.0, top: r.1, right: r.2, bottom: r.3 }, radiusX: rad, radiusY: rad };
        self.gfx.dc.DrawRoundedRectangle(&rr, &self.brush, wd, None);
    }

    unsafe fn text(&self, s: &str, r: (f32, f32, f32, f32), f: &IDWriteTextFormat, c: u32, a: f32) {
        self.brush.SetColor(&rgb(c, a));
        let rt: &ID2D1RenderTarget = &self.gfx.dc;
        let rect = D2D_RECT_F { left: r.0, top: r.1, right: r.2, bottom: r.3 };
        rt.DrawText(&wide(s), f, &rect, &self.brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
    }

    fn draw(&self) {
        unsafe {
            let dc = &self.gfx.dc;
            let k = self.k;
            dc.BeginDraw();
            dc.Clear(Some(&color(0.0, 0.0, 0.0, 0.30)));

            // Built-in zones from the sliders: shown faintly for orientation, not editable here.
            let z = &self.zones;
            let (w, h) = (self.w, self.h);
            let faint = |s: &Self, r: (f32, f32, f32, f32)| s.fill(r, 0.0, RED, 0.12);
            let mx = w * z.margin;
            let my = h * z.margin;
            faint(self, (0.0, 0.0, w, my));
            faint(self, (0.0, my, mx, h));
            faint(self, (w - mx, my, w, h));
            let bh = h * z.bottom.max(z.margin);
            faint(self, (mx, h - bh, w - mx, h));
            let cw = w * z.center_width;
            let ch = h * z.center_height;
            faint(self, ((w - cw) / 2.0, (h - ch) / 2.0, (w + cw) / 2.0, (h + ch) / 2.0));

            // Own areas.
            let hover = if matches!(self.drag, Drag::None) { self.hit_area() } else { None };
            for (i, a) in self.areas.iter().enumerate() {
                let r = self.px(a);
                let hot = hover == Some(i) || matches!(self.drag, Drag::Move(j, ..) | Drag::Resize(j) if j == i);
                self.fill(r, 2.0 * k, RED, if hot { 0.45 } else { 0.32 });
                self.stroke(r, 2.0 * k, RED, 0.95, 1.5 * k);
                if hot {
                    let (cx, cy, rad) = self.close_btn(a);
                    let e = D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: rad, radiusY: rad };
                    self.brush.SetColor(&rgb(0x16161B, 0.9));
                    dc.FillEllipse(&e, &self.brush);
                    self.text("×", (cx - rad, cy - rad - 1.5 * k, cx + rad, cy + rad), &self.big, 0xFFFFFF, 1.0);
                    let hd = self.handle(a);
                    self.fill(hd, 3.0 * k, 0xFFFFFF, 0.9);
                }
            }
            // Box being drawn.
            if let Drag::New(x0, y0) = self.drag {
                let r = (x0.min(self.mouse.0), y0.min(self.mouse.1), x0.max(self.mouse.0), y0.max(self.mouse.1));
                self.fill(r, 6.0 * k, RED, 0.25);
                self.stroke(r, 6.0 * k, 0xFFFFFF, 0.9, 1.5 * k);
            }

            // Toolbar.
            let btns = self.buttons();
            if let (Some(first), Some(last)) = (btns.first(), btns.last()) {
                let bar = (first.1 .0 - 8.0 * k, first.1 .1 - 8.0 * k, last.1 .2 + 8.0 * k, last.1 .3 + 8.0 * k);
                self.fill(bar, 3.0 * k, 0x1A1917, 0.95);
                self.stroke(bar, 3.0 * k, LINE, 1.0, 1.0);
            }
            for (id, r, label) in &btns {
                let over = Self::inside(self.mouse, *r);
                let (bg, fg) = match id {
                    3 => (ACCENT, INK),
                    _ => (if over { CARD_HI } else { CARD }, TEXT),
                };
                self.fill(*r, 3.0 * k, bg, if *id == 3 && !over { 0.92 } else { 1.0 });
                self.text(label, *r, &self.font, fg, 1.0);
            }
            let _ = dc.EndDraw(None, None);
            let _ = self.swap.Present(0, DXGI_PRESENT(0));
            let _ = self.dcomp.Commit();
        }
    }
}
