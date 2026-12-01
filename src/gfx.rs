//! Shared Direct2D renderer: device, DirectWrite, and the cached-sentence drawing used by both
//! the overlay and the settings preview.

use std::mem::ManuallyDrop;
use windows::core::{w, Interface, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows_numerics::{Matrix3x2, Vector2};

pub struct Gfx {
    pub d3d: ID3D11Device,
    pub dxgi: IDXGIDevice,
    pub dc: ID2D1DeviceContext,
    pub dwrite: IDWriteFactory,
    shadow_fx: ID2D1Effect,
    glow_fx: ID2D1Effect,
    outline_brush: ID2D1SolidColorBrush,
}

/// How the sung part is revealed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// Soft bright edge moving over the dimmed sentence.
    Sweep,
    /// Characters appear one by one, nothing shown ahead.
    Typewriter,
    /// Each word flies up into place when it is sung.
    FlyIn,
    /// Dimmed sentence; each word lights up with a small hop.
    Wave,
    /// The whole sentence at once.
    Whole,
}

impl Mode {
    pub fn from_name(s: &str) -> Mode {
        match s {
            "schreibmaschine" => Mode::Typewriter,
            "einfliegen" => Mode::FlyIn,
            "welle" => Mode::Wave,
            "ganz" => Mode::Whole,
            _ => Mode::Sweep,
        }
    }
}

pub struct Sentence {
    pub layout: IDWriteTextLayout,
    pub origin: Vector2,
    /// Shadow + outline + dimmed text.
    pub base: ID2D1Bitmap1,
    /// Bright text only (drawn over `base`).
    pub bright_bmp: ID2D1Bitmap1,
    /// Shadow + outline + bright text (for styles that show nothing ahead).
    pub full: ID2D1Bitmap1,
    pub glow: ID2D1Bitmap1,
    /// Next lyric line, small and dim, below the sentence.
    pub next: Option<ID2D1Bitmap1>,
    bright: ID2D1SolidColorBrush,
    grad: ID2D1LinearGradientBrush,
    /// (first utf16 index, length, top, height) per visual line
    pub lines: Vec<(u32, u32, f32, f32)>,
    /// (first utf16 index, length, box incl. shadow margin) per word
    pub words: Vec<(u32, u32, D2D_RECT_F)>,
    pub canvas: (u32, u32),
    pub len: u32,
    pub font_px: f32,
    /// Text box size (for placement).
    pub box_w: f32,
    pub box_h: f32,
}

pub struct Frame {
    pub alpha: f32,
    /// Relative to the sentence's own size (appear animation and beat pulse).
    pub scale: f32,
    /// Fractional UTF-16 position of the sweep.
    pub sweep: f32,
    pub glow: f32,
    pub mode: Mode,
}

/// Look of one sentence, fixed while it is on screen.
pub struct Style {
    /// Sung (bright) text.
    pub tint: [f32; 3],
    /// Text not sung yet, drawn with opacity `dim`.
    pub upcoming: [f32; 3],
    pub dim: f32,
    pub shadow: bool,
    pub shadow_rgba: [f32; 4],
    pub outline: bool,
    pub outline_rgba: [f32; 4],
    pub next_rgba: [f32; 4],
}

pub fn color(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

pub fn rgb(hex: u32, a: f32) -> D2D1_COLOR_F {
    color(
        ((hex >> 16) & 0xFF) as f32 / 255.0,
        ((hex >> 8) & 0xFF) as f32 / 255.0,
        (hex & 0xFF) as f32 / 255.0,
        a,
    )
}

fn scale_about(cx: f32, cy: f32, s: f32) -> Matrix3x2 {
    Matrix3x2::translation(-cx, -cy) * Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: 0.0, M32: 0.0 } * Matrix3x2::translation(cx, cy)
}

impl Gfx {
    /// `gpu = false` uses WARP (software): less CPU than the driver path here, ~50 MB less RAM and no GPU load.
    pub fn new(gpu: bool) -> windows::core::Result<Self> {
        unsafe {
            let mut d3d = None;
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
            let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_9_3];
            let drv = if gpu { D3D_DRIVER_TYPE_HARDWARE } else { D3D_DRIVER_TYPE_WARP };
            if D3D11CreateDevice(None, drv, HMODULE::default(), flags, Some(&levels), D3D11_SDK_VERSION, Some(&mut d3d), None, None).is_err() {
                D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), flags, Some(&levels), D3D11_SDK_VERSION, Some(&mut d3d), None, None)?;
            }
            let d3d = d3d.unwrap();
            let dxgi: IDXGIDevice = d3d.cast()?;
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d_dev = factory.CreateDevice(&dxgi)?;
            let dc = d2d_dev.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let shadow_fx = dc.CreateEffect(&CLSID_D2D1Shadow)?;
            let glow_fx = dc.CreateEffect(&CLSID_D2D1Shadow)?;
            let outline_brush = dc.CreateSolidColorBrush(&color(0.0, 0.0, 0.0, 0.6), None)?;
            Ok(Gfx { d3d, dxgi, dc, dwrite, shadow_fx, glow_fx, outline_brush })
        }
    }

    /// Wraps a swap chain back buffer as a D2D target bitmap.
    pub unsafe fn target_for(&self, swap: &IDXGISwapChain1, alpha: D2D1_ALPHA_MODE) -> windows::core::Result<ID2D1Bitmap1> {
        let surface: IDXGISurface = swap.GetBuffer(0)?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: alpha },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: ManuallyDrop::new(None),
        };
        self.dc.CreateBitmapFromDxgiSurface(&surface, Some(&props))
    }

    unsafe fn new_bitmap(&self, w: u32, h: u32) -> windows::core::Result<ID2D1Bitmap1> {
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: ManuallyDrop::new(None),
        };
        self.dc.CreateBitmap(D2D_SIZE_U { width: w.max(1), height: h.max(1) }, None, 0, &props)
    }

    /// Renders `f` into a fresh offscreen bitmap, then restores `restore` as target.
    unsafe fn offscreen(&self, w: u32, h: u32, restore: Option<&ID2D1Bitmap1>, f: impl FnOnce(&ID2D1DeviceContext)) -> windows::core::Result<ID2D1Bitmap1> {
        let bmp = self.new_bitmap(w, h)?;
        self.dc.SetTarget(&bmp);
        self.dc.BeginDraw();
        self.dc.SetTransform(&Matrix3x2::identity());
        self.dc.Clear(Some(&color(0.0, 0.0, 0.0, 0.0)));
        f(&self.dc);
        let r = self.dc.EndDraw(None, None);
        match restore {
            Some(t) => self.dc.SetTarget(t),
            None => self.dc.SetTarget(None),
        }
        r?;
        Ok(bmp)
    }

    unsafe fn set_shadow(fx: &ID2D1Effect, blur: f32, rgba: [f32; 4]) {
        let _ = fx.SetValue(D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION.0 as u32, D2D1_PROPERTY_TYPE_FLOAT, &blur.to_le_bytes());
        let mut b = [0u8; 16];
        for (i, v) in rgba.iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        let _ = fx.SetValue(D2D1_SHADOW_PROP_COLOR.0 as u32, D2D1_PROPERTY_TYPE_VECTOR4, &b);
    }

    /// Lays out one sentence on a `canvas` (shrinking it to at most two lines) and pre-renders
    /// everything that does not change per frame: shadow, outline, dimmed text and glow halo.
    #[allow(clippy::too_many_arguments)]
    pub fn sentence(
        &self,
        canvas: (u32, u32),
        restore: Option<&ID2D1Bitmap1>,
        text: &[u16],
        font: &str,
        weight: u32,
        font_px: f32,
        max_w: f32,
        st: &Style,
        next: Option<&[u16]>,
    ) -> windows::core::Result<Sentence> {
        unsafe {
            let (cw, ch) = canvas;
            let pad = font_px * 0.9;
            let next_room = if next.is_some() { font_px * 0.62 * 1.4 + font_px * 0.3 } else { 0.0 };
            let avail_h = (ch as f32 / 1.08 - 2.0 * pad - next_room).max(font_px * 1.4);
            let avail_w = max_w.min(cw as f32 / 1.08 - 2.0 * pad).max(font_px * 2.0);
            let mut size = font_px;
            let fmt = self.dwrite.CreateTextFormat(
                &HSTRING::from(font),
                None,
                DWRITE_FONT_WEIGHT(weight as i32),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!(""),
            )?;
            fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            let layout = self.dwrite.CreateTextLayout(text, &fmt, avail_w, avail_h.max(size * 2.0))?;
            let range = DWRITE_TEXT_RANGE { startPosition: 0, length: text.len() as u32 };
            let mut metrics = DWRITE_TEXT_METRICS::default();
            for _ in 0..12 {
                layout.SetFontSize(size, range)?;
                layout.GetMetrics(&mut metrics)?;
                if (metrics.lineCount <= 2 && metrics.height <= avail_h) || size < font_px * 0.55 {
                    break;
                }
                size *= 0.92;
            }
            let mut count = 0u32;
            let _ = layout.GetLineMetrics(None, &mut count);
            let mut lm = vec![DWRITE_LINE_METRICS::default(); count as usize];
            layout.GetLineMetrics(Some(&mut lm), &mut count)?;
            // Optional next line, laid out small under the sentence.
            let next_layout = match next {
                Some(t) if !t.is_empty() => {
                    let nl = self.dwrite.CreateTextLayout(t, &fmt, avail_w, size * 2.0)?;
                    let r = DWRITE_TEXT_RANGE { startPosition: 0, length: t.len() as u32 };
                    nl.SetFontSize(size * 0.62, r)?;
                    nl.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                    let mut nm = DWRITE_TEXT_METRICS::default();
                    nl.GetMetrics(&mut nm)?;
                    Some((nl, nm))
                }
                _ => None,
            };
            let gap = size * 0.3;
            let total_h = metrics.height + next_layout.as_ref().map(|(_, m)| gap + m.height).unwrap_or(0.0);
            let origin = Vector2 {
                X: ((cw as f32 - avail_w) / 2.0).round(),
                Y: ((ch as f32 - total_h) / 2.0 - metrics.top).round(),
            };
            let mut lines = Vec::with_capacity(lm.len());
            let mut pos = 0u32;
            let mut top = origin.Y + metrics.top;
            for m in &lm {
                lines.push((pos, m.length, top, m.height));
                pos += m.length;
                top += m.height;
            }

            // Word boxes (for fly-in / wave), with room for shadow and outline.
            let mut words = Vec::new();
            {
                let mut k = 0usize;
                while k < text.len() {
                    let ws = |u: u16| u == 32 || u == 9 || u == 0x3000 || u == 0xA0;
                    if ws(text[k]) {
                        k += 1;
                        continue;
                    }
                    let start = k;
                    while k < text.len() && !ws(text[k]) {
                        k += 1;
                    }
                    let mut hm = [DWRITE_HIT_TEST_METRICS::default(); 4];
                    let mut n = 0u32;
                    if layout.HitTestTextRange(start as u32, (k - start) as u32, origin.X, origin.Y, Some(&mut hm), &mut n).is_ok() && n > 0 {
                        let m = hm[0];
                        words.push((start as u32, (k - start) as u32, D2D_RECT_F { left: m.left, top: m.top, right: m.left + m.width, bottom: m.top + m.height }));
                    }
                }
            }
            // Grow the boxes so they tile the canvas without overlapping: horizontally up to the middle
            // of the gap to the neighbour word (first/last word of a line to the canvas edge), vertically
            // to the line boundaries (first/last line to the canvas edge). Overhanging glyphs (f, t, j),
            // outline and shadow then stay inside a box, and no area is drawn twice.
            {
                let line_of = |k: u32| lines.iter().position(|(s, l, _, _)| k < s + l).unwrap_or(lines.len().saturating_sub(1));
                let n = words.len();
                let raw: Vec<(u32, u32, D2D_RECT_F)> = words.clone();
                for i in 0..n {
                    let li = line_of(raw[i].0);
                    let (_, _, top, h) = lines[li];
                    let t = if li == 0 { 0.0 } else { top };
                    let b = if li + 1 == lines.len() { ch as f32 } else { top + h };
                    let prev_same = i > 0 && line_of(raw[i - 1].0) == li;
                    let next_same = i + 1 < n && line_of(raw[i + 1].0) == li;
                    let l = if prev_same { (raw[i - 1].2.right + raw[i].2.left) / 2.0 } else { 0.0 };
                    let r = if next_same { (raw[i].2.right + raw[i + 1].2.left) / 2.0 } else { cw as f32 };
                    words[i].2 = D2D_RECT_F { left: l, top: t, right: r, bottom: b };
                }
            }

            // White text mask feeds the blur effects.
            let white = self.dc.CreateSolidColorBrush(&color(1.0, 1.0, 1.0, 1.0), None)?;
            let mask = self.offscreen(cw, ch, restore, |dc| dc.DrawTextLayout(origin, &layout, &white, D2D1_DRAW_TEXT_OPTIONS_NONE))?;
            self.shadow_fx.SetInput(0, &mask, true);
            self.glow_fx.SetInput(0, &mask, true);
            Self::set_shadow(&self.shadow_fx, (size / 14.0).max(1.5), st.shadow_rgba);
            Self::set_shadow(&self.glow_fx, (size / 5.0).max(4.0), [st.tint[0], st.tint[1], st.tint[2], 0.6]);
            let shadow_img = self.shadow_fx.GetOutput()?;
            let glow_img = self.glow_fx.GetOutput()?;
            let dim_brush = self.dc.CreateSolidColorBrush(&color(st.upcoming[0], st.upcoming[1], st.upcoming[2], st.dim), None)?;
            let ob = &self.outline_brush;
            ob.SetColor(&color(st.outline_rgba[0], st.outline_rgba[1], st.outline_rgba[2], st.outline_rgba[3]));
            let base = self.offscreen(cw, ch, restore, |dc| {
                if st.shadow {
                    dc.DrawImage(&shadow_img, Some(&Vector2 { X: 0.0, Y: (size / 20.0).max(1.0) }), None, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_COMPOSITE_MODE_SOURCE_OVER);
                }
                if st.outline {
                    let d = (size / 32.0).max(1.0);
                    for (dx, dy) in [(-d, 0.0), (d, 0.0), (0.0, -d), (0.0, d), (-0.7 * d, -0.7 * d), (0.7 * d, -0.7 * d), (-0.7 * d, 0.7 * d), (0.7 * d, 0.7 * d)] {
                        dc.DrawTextLayout(Vector2 { X: origin.X + dx, Y: origin.Y + dy }, &layout, ob, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    }
                }
                dc.DrawTextLayout(origin, &layout, &dim_brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            })?;
            let glow = self.offscreen(cw, ch, restore, |dc| {
                dc.DrawImage(&glow_img, None, None, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_COMPOSITE_MODE_SOURCE_OVER);
            })?;
            let bright_brush = self.dc.CreateSolidColorBrush(&color(st.tint[0], st.tint[1], st.tint[2], 1.0), None)?;
            let full = self.offscreen(cw, ch, restore, |dc| {
                if st.shadow {
                    dc.DrawImage(&shadow_img, Some(&Vector2 { X: 0.0, Y: (size / 20.0).max(1.0) }), None, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_COMPOSITE_MODE_SOURCE_OVER);
                }
                if st.outline {
                    let d = (size / 32.0).max(1.0);
                    for (dx, dy) in [(-d, 0.0), (d, 0.0), (0.0, -d), (0.0, d), (-0.7 * d, -0.7 * d), (0.7 * d, -0.7 * d), (-0.7 * d, 0.7 * d), (0.7 * d, 0.7 * d)] {
                        dc.DrawTextLayout(Vector2 { X: origin.X + dx, Y: origin.Y + dy }, &layout, ob, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    }
                }
                dc.DrawTextLayout(origin, &layout, &bright_brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            })?;
            let bright_bmp = self.offscreen(cw, ch, restore, |dc| {
                dc.DrawTextLayout(origin, &layout, &bright_brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            })?;
            let next_bmp = match &next_layout {
                Some((nl, nm)) => {
                    let no = Vector2 {
                        X: origin.X,
                        Y: (origin.Y + metrics.top + metrics.height + gap - nm.top).round(),
                    };
                    let nb = self.dc.CreateSolidColorBrush(&color(st.next_rgba[0], st.next_rgba[1], st.next_rgba[2], st.next_rgba[3]), None)?;
                    let d = (size * 0.62 / 32.0).max(1.0);
                    Some(self.offscreen(cw, ch, restore, |dc| {
                        for (dx, dy) in [(-d, 0.0), (d, 0.0), (0.0, -d), (0.0, d)] {
                            dc.DrawTextLayout(Vector2 { X: no.X + dx, Y: no.Y + dy }, nl, ob, D2D1_DRAW_TEXT_OPTIONS_NONE);
                        }
                        dc.DrawTextLayout(no, nl, &nb, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    })?)
                }
                None => None,
            };
            // Effects keep a reference to the mask; detach so it can be freed.
            self.shadow_fx.SetInput(0, None, false);
            self.glow_fx.SetInput(0, None, false);
            drop(mask);

            let bright = self.dc.CreateSolidColorBrush(&color(st.tint[0], st.tint[1], st.tint[2], 1.0), None)?;
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: color(st.tint[0], st.tint[1], st.tint[2], 1.0) },
                D2D1_GRADIENT_STOP { position: 1.0, color: color(st.tint[0], st.tint[1], st.tint[2], 0.0) },
            ];
            let rt: &ID2D1RenderTarget = &self.dc;
            let coll = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: Vector2 { X: 0.0, Y: 0.0 }, endPoint: Vector2 { X: 1.0, Y: 0.0 } };
            let grad = self.dc.CreateLinearGradientBrush(&props, None, &coll)?;

            Ok(Sentence {
                layout,
                origin,
                base,
                bright_bmp,
                full,
                glow,
                next: next_bmp,
                bright,
                grad,
                lines,
                words,
                canvas,
                len: text.len() as u32,
                font_px: size,
                box_w: metrics.width,
                box_h: metrics.height,
            })
        }
    }

    /// Draws a sentence with its canvas' top-left at `at`. Must be called between BeginDraw/EndDraw.
    /// Per frame: two cached bitmaps plus at most two text draws for the bright part.
    pub fn draw_sentence(&self, s: &Sentence, f: &Frame, at: Vector2) {
        unsafe {
            let dc = &self.dc;
            let rt: &ID2D1RenderTarget = dc;
            let cx = s.canvas.0 as f32 / 2.0;
            let cy = s.canvas.1 as f32 / 2.0;
            let m = if (f.scale - 1.0).abs() > 1e-3 { scale_about(cx, cy, f.scale) } else { Matrix3x2::identity() };
            dc.SetTransform(&(m * Matrix3x2::translation(at.X, at.Y)));
            let a = f.alpha.clamp(0.0, 1.0);
            if f.glow > 0.02 && !matches!(f.mode, Mode::Typewriter | Mode::FlyIn) {
                rt.DrawBitmap(&s.glow, None, (f.glow * a).min(1.0), D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            }
            let sweep = f.sweep.clamp(0.0, s.len as f32);
            let font = s.font_px;
            match f.mode {
                Mode::Sweep => {
                    rt.DrawBitmap(&s.base, None, a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                    if sweep > 0.0 && !s.lines.is_empty() {
                        let (line, x) = sweep_point(s, sweep);
                        let (_, _, line_top, line_h) = s.lines[line];
                        if line > 0 {
                            s.bright.SetOpacity(a);
                            let clip = D2D_RECT_F { left: -1.0e5, top: s.lines[0].2 - s.font_px, right: 1.0e5, bottom: line_top };
                            dc.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
                            dc.DrawTextLayout(s.origin, &s.layout, &s.bright, D2D1_DRAW_TEXT_OPTIONS_NONE);
                            dc.PopAxisAlignedClip();
                        }
                        let soft = s.font_px * 0.6;
                        s.grad.SetOpacity(a);
                        s.grad.SetStartPoint(Vector2 { X: x - soft, Y: 0.0 });
                        s.grad.SetEndPoint(Vector2 { X: x + soft, Y: 0.0 });
                        let bottom = if line + 1 == s.lines.len() { line_top + line_h + s.font_px } else { line_top + line_h };
                        let clip = D2D_RECT_F { left: -1.0e5, top: line_top, right: x + soft, bottom };
                        dc.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
                        dc.DrawTextLayout(s.origin, &s.layout, &s.grad, D2D1_DRAW_TEXT_OPTIONS_NONE);
                        dc.PopAxisAlignedClip();
                    }
                }
                Mode::Typewriter => {
                    if sweep > 0.0 && !s.lines.is_empty() {
                        let k = sweep.floor();
                        for (li, (start, len, top, h)) in s.lines.iter().enumerate() {
                            let end = (*start + *len) as f32;
                            let right = if k >= end {
                                1.0e5
                            } else if k <= *start as f32 {
                                continue;
                            } else {
                                s.x_at(k as u32)
                            };
                            let bottom = if li + 1 == s.lines.len() { top + h + font } else { top + h };
                            let topc = if li == 0 { top - font } else { *top };
                            let clip = D2D_RECT_F { left: -1.0e5, top: topc, right, bottom };
                            dc.PushAxisAlignedClip(&clip, D2D1_ANTIALIAS_MODE_ALIASED);
                            rt.DrawBitmap(&s.full, None, a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                            dc.PopAxisAlignedClip();
                        }
                    }
                }
                Mode::FlyIn | Mode::Wave => {
                    if f.mode == Mode::Wave {
                        rt.DrawBitmap(&s.base, None, a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                    }
                    let src = if f.mode == Mode::Wave { &s.bright_bmp } else { &s.full };
                    for (start, len, r) in &s.words {
                        let p = ((sweep - *start as f32) / (*len as f32).max(3.0)).clamp(0.0, 1.0);
                        if p <= 0.0 {
                            continue;
                        }
                        let (dy, op) = if f.mode == Mode::FlyIn {
                            let e = 1.0 - (1.0 - p) * (1.0 - p);
                            (font * 0.4 * (1.0 - e), e)
                        } else {
                            (-font * 0.22 * (std::f32::consts::PI * p).sin(), 1.0)
                        };
                        let base_m = if (f.scale - 1.0).abs() > 1e-3 { scale_about(cx, cy, f.scale) } else { Matrix3x2::identity() };
                        dc.SetTransform(&(base_m * Matrix3x2::translation(at.X, at.Y + dy)));
                        dc.PushAxisAlignedClip(r, D2D1_ANTIALIAS_MODE_ALIASED);
                        rt.DrawBitmap(src, None, a * op, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                        dc.PopAxisAlignedClip();
                    }
                    dc.SetTransform(&(m * Matrix3x2::translation(at.X, at.Y)));
                }
                Mode::Whole => {
                    rt.DrawBitmap(&s.full, None, a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                }
            }
            if let Some(nb) = &s.next {
                rt.DrawBitmap(nb, None, a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            }
            dc.SetTransform(&Matrix3x2::identity());
        }
    }
}

impl Sentence {
    /// Leading x of UTF-16 position `k` (k == len: trailing edge of the last character).
    pub fn x_at(&self, k: u32) -> f32 {
        let mut x = 0f32;
        let mut y = 0f32;
        let mut hm = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            if k >= self.len {
                let _ = self.layout.HitTestTextPosition(self.len.saturating_sub(1), true, &mut x, &mut y, &mut hm);
            } else {
                let _ = self.layout.HitTestTextPosition(k, false, &mut x, &mut y, &mut hm);
            }
        }
        self.origin.X + x
    }

    /// Trailing x of the character at `k`.
    pub fn x_at_trailing(&self, k: u32) -> f32 {
        let mut x = 0f32;
        let mut y = 0f32;
        let mut hm = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            let _ = self.layout.HitTestTextPosition(k.min(self.len.saturating_sub(1)), true, &mut x, &mut y, &mut hm);
        }
        self.origin.X + x
    }

}

fn sweep_point(s: &Sentence, sweep: f32) -> (usize, f32) {
    if s.len == 0 || s.lines.is_empty() {
        return (0, 0.0);
    }
    let idx = (sweep.floor() as u32).min(s.len);
    let frac = sweep - idx as f32;
    let mut line = s.lines.len() - 1;
    for (i, (start, len, _, _)) in s.lines.iter().enumerate() {
        if idx < start + len {
            line = i;
            break;
        }
    }
    let mut x = 0f32;
    let mut y = 0f32;
    let mut hm = DWRITE_HIT_TEST_METRICS::default();
    unsafe {
        if idx >= s.len {
            let _ = s.layout.HitTestTextPosition(s.len - 1, true, &mut x, &mut y, &mut hm);
            return (s.lines.len() - 1, s.origin.X + x + s.font_px);
        }
        let _ = s.layout.HitTestTextPosition(idx, false, &mut x, &mut y, &mut hm);
    }
    // At the very start of a line keep the soft edge left of the first glyph.
    let base = s.origin.X + x + frac * hm.width;
    let (start, _, _, _) = s.lines[line];
    if sweep <= start as f32 + 0.01 {
        return (line, base - s.font_px * 0.6);
    }
    (line, base)
}
