//! Click-through, never-activating topmost window. Each sentence is rendered once into
//! DirectComposition surfaces; the sweep, fades, word animations and beat pulse are DirectComposition
//! animations that Windows (DWM) plays back on its own, so Lyrica does not redraw per frame.

use crate::gfx::{Gfx, Mode, Sentence, Style};
use std::mem::ManuallyDrop;
use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

pub struct Overlay {
    pub hwnd: HWND,
    gfx: Gfx,
    dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    root: IDCompositionVisual,
    root_fx: IDCompositionEffectGroup,
    root_scale: IDCompositionScaleTransform,
    pub width: u32,
    pub height: u32,
    visible: bool,
    scene: Option<Scene>,
    /// Last opacity the root was animated to.
    opacity: f32,
}

/// Uploaded surfaces of the current sentence plus the visuals built from them.
struct Scene {
    base: IDCompositionSurface,
    bright: IDCompositionSurface,
    full: IDCompositionSurface,
    glow: IDCompositionSurface,
    next: Option<IDCompositionSurface>,
    glow_fx: Option<IDCompositionEffectGroup>,
    /// Keeps visuals/animations alive until the next rebuild.
    _keep: Vec<windows::core::IUnknown>,
}

/// Timing for one sentence: everything in lyric milliseconds.
pub struct Plan {
    /// Lyric time "now" (when the animations are committed).
    pub now_ms: f64,
    /// Time each UTF-16 position is reached by the sweep (len + 1 entries).
    pub char_ms: Vec<f64>,
    pub mode: Mode,
    /// Paused: everything stays where it is at `now_ms`.
    pub playing: bool,
}

/// Piecewise-linear key list (seconds relative to commit, value) -> DirectComposition animation.
/// Keys before 0 are folded into the value at 0. Returns None if the value is constant.
fn keys_to_anim(dcomp: &IDCompositionDevice, keys: &[(f64, f32)], step: bool) -> windows::core::Result<Option<IDCompositionAnimation>> {
    if keys.is_empty() {
        return Ok(None);
    }
    let value_at = |t: f64| -> f32 {
        if t <= keys[0].0 {
            return keys[0].1;
        }
        for w in keys.windows(2) {
            let (t0, v0) = w[0];
            let (t1, v1) = w[1];
            if t <= t1 {
                if step || t1 <= t0 {
                    return if t >= t1 { v1 } else { v0 };
                }
                return v0 + (v1 - v0) * ((t - t0) / (t1 - t0)) as f32;
            }
        }
        keys[keys.len() - 1].1
    };
    let last = keys[keys.len() - 1];
    if last.0 <= 0.0 {
        return Ok(None);
    }
    // Points from "now" on: value at 0, then every key after 0.
    let mut pts: Vec<(f64, f32)> = vec![(0.0, value_at(0.0))];
    for k in keys {
        if k.0 > pts[pts.len() - 1].0 + 1e-6 {
            pts.push((k.0, value_at(k.0)));
        }
    }
    unsafe {
        let a = dcomp.CreateAnimation()?;
        for i in 0..pts.len() - 1 {
            let (t0, v0) = pts[i];
            let (t1, v1) = pts[i + 1];
            let slope = if step { 0.0 } else { (v1 - v0) / (t1 - t0) as f32 };
            a.AddCubic(t0, v0, slope, 0.0, 0.0)?;
        }
        let (tl, vl) = pts[pts.len() - 1];
        a.End(tl + 0.001, vl)?;
        Ok(Some(a))
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// The overlay window itself lives for the whole session; graphics (`Overlay`) are created on demand.
pub fn create_window() -> windows::core::Result<HWND> {
        unsafe {
            let (width, height) = (64u32, 32u32);
            let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: hinst,
                lpszClassName: w!("LyricaOverlay"),
                ..Default::default()
            };
            RegisterClassExW(&class);
            let ex = WS_EX_TOPMOST
                | WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_NOACTIVATE
                | WS_EX_TOOLWINDOW
                | WS_EX_NOREDIRECTIONBITMAP;
            let hwnd = CreateWindowExW(
                ex,
                w!("LyricaOverlay"),
                w!("Lyrica"),
                WS_POPUP,
                0,
                0,
                width as i32,
                height as i32,
                None,
                None,
                Some(hinst),
                None,
            )?;
            // Layered + transparent = mouse passes through. Alpha 255: DirectComposition does the blending.
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
            Ok(hwnd)
        }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }
}

impl Overlay {
    pub fn new(hwnd: HWND, width: u32, height: u32, gpu: bool) -> windows::core::Result<Self> {
        unsafe {
            let gfx = Gfx::new(gpu)?;
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&gfx.dxgi)?;
            let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
            let root = dcomp.CreateVisual()?;
            let root_fx = dcomp.CreateEffectGroup()?;
            let root_scale = dcomp.CreateScaleTransform()?;
            root.SetEffect(&root_fx)?;
            root.SetTransform(&root_scale)?;
            target.SetRoot(&root)?;
            dcomp.Commit()?;
            Ok(Overlay {
                hwnd,
                gfx,
                dcomp,
                _target: target,
                root,
                root_fx,
                root_scale,
                width,
                height,
                visible: false,
                scene: None,
                opacity: 0.0,
            })
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) -> windows::core::Result<()> {
        self.width = width;
        self.height = height;
        Ok(())
    }

    /// Places the window so its centre is at (cx, cy) in screen pixels.
    pub fn move_center(&self, cx: i32, cy: i32) {
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                cx - self.width as i32 / 2,
                cy - self.height as i32 / 2,
                self.width as i32,
                self.height as i32,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }

    pub fn raise(&self) {
        if self.visible {
            unsafe {
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER);
            }
        }
    }

    pub fn set_visible(&mut self, v: bool) {
        if v == self.visible {
            return;
        }
        self.visible = v;
        unsafe {
            let _ = ShowWindow(self.hwnd, if v { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sentence(&self, text: &[u16], font: &str, weight: u32, font_px: f32, max_w: f32, st: &Style, next: Option<&[u16]>) -> windows::core::Result<Sentence> {
        self.gfx.sentence((self.width, self.height), None, text, font, weight, font_px, max_w, st, next)
    }

    /// Copies a D2D bitmap into a new composition surface.
    unsafe fn upload(&self, bmp: &ID2D1Bitmap1, w: u32, h: u32) -> windows::core::Result<IDCompositionSurface> {
        let surf = self.dcomp.CreateSurface(w, h, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED)?;
        let mut off = POINT::default();
        let dxgi: IDXGISurface = surf.BeginDraw(None, &mut off)?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            colorContext: ManuallyDrop::new(None),
        };
        let tgt = self.gfx.dc.CreateBitmapFromDxgiSurface(&dxgi, Some(&props))?;
        let dc = &self.gfx.dc;
        dc.SetTarget(&tgt);
        dc.BeginDraw();
        dc.SetTransform(&windows_numerics::Matrix3x2::identity());
        // The surface may live inside a shared atlas: only touch our rectangle.
        let r = D2D_RECT_F { left: off.x as f32, top: off.y as f32, right: (off.x + w as i32) as f32, bottom: (off.y + h as i32) as f32 };
        dc.PushAxisAlignedClip(&r, D2D1_ANTIALIAS_MODE_ALIASED);
        dc.Clear(Some(&crate::gfx::color(0.0, 0.0, 0.0, 0.0)));
        let rt: &ID2D1RenderTarget = dc;
        rt.DrawBitmap(bmp, Some(&r), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
        dc.PopAxisAlignedClip();
        let res = dc.EndDraw(None, None);
        dc.SetTarget(None);
        res?;
        surf.EndDraw()?;
        Ok(surf)
    }

    /// Uploads a new sentence and starts its animations.
    pub fn show(&mut self, s: &Sentence, plan: &Plan, glow: f32, fade_ms: f32, appear: bool) -> windows::core::Result<()> {
        unsafe {
            let (w, h) = s.canvas;
            let scene = Scene {
                base: self.upload(&s.base, w, h)?,
                bright: self.upload(&s.bright_bmp, w, h)?,
                full: self.upload(&s.full, w, h)?,
                glow: self.upload(&s.glow, w, h)?,
                next: match &s.next {
                    Some(b) => Some(self.upload(b, w, h)?),
                    None => None,
                },
                glow_fx: None,
                _keep: Vec::new(),
            };
            self.scene = Some(scene);
            self.root_scale.SetCenterX2(w as f32 / 2.0)?;
            self.root_scale.SetCenterY2(h as f32 / 2.0)?;
            self.build(s, plan, glow)?;
            if appear {
                self.fade_to(1.0, fade_ms)?;
                let d = (fade_ms * 1.5 / 1000.0) as f64;
                let a = self.dcomp.CreateAnimation()?;
                // ease-out from 0.96 to 1.0
                a.AddCubic(0.0, 0.96, (0.08 / d) as f32, (-0.04 / (d * d)) as f32, 0.0)?;
                a.End(d, 1.0)?;
                self.root_scale.SetScaleX(&a)?;
                self.root_scale.SetScaleY(&a)?;
            } else {
                self.root_fx.SetOpacity2(1.0)?;
                self.opacity = 1.0;
                self.root_scale.SetScaleX2(1.0)?;
                self.root_scale.SetScaleY2(1.0)?;
            }
            self.dcomp.Commit()?;
        }
        Ok(())
    }

    /// Rebuilds the animations for a new timing (pause, resume, seek, offset change).
    pub fn replan(&mut self, s: &Sentence, plan: &Plan, glow: f32) -> windows::core::Result<()> {
        if self.scene.is_none() {
            return Ok(());
        }
        unsafe {
            self.build(s, plan, glow)?;
            self.dcomp.Commit()?;
        }
        Ok(())
    }

    unsafe fn build(&mut self, s: &Sentence, plan: &Plan, glow: f32) -> windows::core::Result<()> {
        let dcomp = self.dcomp.clone();
        let Some(scene) = self.scene.as_mut() else { return Ok(()) };
        self.root.RemoveAllVisuals()?;
        let mut keep: Vec<windows::core::IUnknown> = Vec::new();
        let rel = |ms: f64| -> f64 {
            if plan.playing { (ms - plan.now_ms) / 1000.0 } else if ms <= plan.now_ms { -1.0 } else { 1.0e6 }
        };
        let add = |root: &IDCompositionVisual, v: &IDCompositionVisual| root.AddVisual(v, false, None::<&IDCompositionVisual>);

        // Glow halo (static intensity per sentence; updated on beats).
        let gv = dcomp.CreateVisual()?;
        gv.SetContent(&scene.glow)?;
        let gfx = dcomp.CreateEffectGroup()?;
        // The halo would reveal text that is not shown yet in these styles.
        let glow = if matches!(plan.mode, Mode::Typewriter | Mode::FlyIn) { 0.0 } else { glow };
        gfx.SetOpacity2(glow.clamp(0.0, 1.0))?;
        gv.SetEffect(&gfx)?;
        add(&self.root, &gv)?;
        scene.glow_fx = Some(gfx.clone());
        keep.push(gv.into());

        let font = s.font_px;
        let ch = s.canvas.1 as f32;
        let line_box = |li: usize| -> (f32, f32) {
            let (_, _, top, h) = s.lines[li];
            let t = if li == 0 { top - font } else { top };
            let b = if li + 1 == s.lines.len() { top + h + font } else { top + h };
            (t.max(0.0), b.min(ch))
        };
        let line_end_x = |li: usize| -> f32 {
            let (start, len, _, _) = s.lines[li];
            if len == 0 { s.x_at(start) } else { s.x_at_trailing(start + len - 1) }
        };

        match plan.mode {
            Mode::Sweep | Mode::Typewriter => {
                if plan.mode == Mode::Sweep {
                    let bv = dcomp.CreateVisual()?;
                    bv.SetContent(&scene.base)?;
                    add(&self.root, &bv)?;
                    keep.push(bv.into());
                }
                let soft = font * 0.6;
                // Sweep: three bright bands give a soft edge; typewriter: one hard step band.
                let bands: &[(f32, f32)] = if plan.mode == Mode::Sweep { &[(0.0, 1.0), (soft * 0.35, 0.6), (soft * 0.7, 0.3)] } else { &[(0.0, 1.0)] };
                for li in 0..s.lines.len() {
                    let (start, len, _, _) = s.lines[li];
                    let left = s.x_at(start);
                    let end_x = line_end_x(li);
                    let mut keys: Vec<(f64, f32)> = Vec::new();
                    let t_start = rel(plan.char_ms[start as usize]);
                    keys.push((t_start - 0.001, left - soft));
                    for k in start..=start + len {
                        let x = if k == start + len { end_x } else { s.x_at(k) };
                        keys.push((rel(plan.char_ms[k as usize]), x));
                    }
                    if let Some(last) = keys.last_mut() {
                        last.1 = end_x + soft * 1.2;
                    }
                    let (top, bottom) = line_box(li);
                    for (offset, op) in bands {
                        let v = dcomp.CreateVisual()?;
                        v.SetContent(if plan.mode == Mode::Sweep { &scene.bright } else { &scene.full })?;
                        let clip = dcomp.CreateRectangleClip()?;
                        clip.SetLeft2(0.0)?;
                        clip.SetTop2(top)?;
                        clip.SetBottom2(bottom)?;
                        let shifted: Vec<(f64, f32)> = keys.iter().map(|(t, x)| (*t, x + offset)).collect();
                        match keys_to_anim(&dcomp, &shifted, plan.mode == Mode::Typewriter)? {
                            Some(a) => {
                                clip.SetRight(&a)?;
                                keep.push(a.into());
                            }
                            None => {
                                // Constant: value at "now".
                                let past = shifted.iter().rev().find(|(t, _)| *t <= 0.0).map(|k| k.1).unwrap_or(shifted[0].1);
                                clip.SetRight2(past)?;
                            }
                        }
                        v.SetClip(&clip)?;
                        if *op < 1.0 {
                            let fx = dcomp.CreateEffectGroup()?;
                            fx.SetOpacity2(*op)?;
                            v.SetEffect(&fx)?;
                            keep.push(fx.into());
                        }
                        add(&self.root, &v)?;
                        keep.push(clip.into());
                        keep.push(v.into());
                    }
                }
            }
            Mode::FlyIn | Mode::Wave => {
                if plan.mode == Mode::Wave {
                    let bv = dcomp.CreateVisual()?;
                    bv.SetContent(&scene.base)?;
                    add(&self.root, &bv)?;
                    keep.push(bv.into());
                }
                for (start, _len, r) in &s.words {
                    let t0 = rel(plan.char_ms[*start as usize]);
                    let v = dcomp.CreateVisual()?;
                    v.SetContent(if plan.mode == Mode::Wave { &scene.bright } else { &scene.full })?;
                    v.SetClip2(r)?;
                    let fx = dcomp.CreateEffectGroup()?;
                    let fade = if plan.mode == Mode::Wave { 0.06 } else { 0.18 };
                    match keys_to_anim(&dcomp, &[(t0, 0.0), (t0 + fade, 1.0)], false)? {
                        Some(a) => {
                            fx.SetOpacity(&a)?;
                            keep.push(a.into());
                        }
                        None => fx.SetOpacity2(if t0 + fade <= 0.0 { 1.0 } else { 0.0 })?,
                    }
                    v.SetEffect(&fx)?;
                    // Vertical motion: fly up into place, or a small hop.
                    let d = if plan.mode == Mode::Wave { 0.32 } else { 0.26 };
                    if plan.playing && t0 + d > 0.0 {
                        let a = dcomp.CreateAnimation()?;
                        let amp = if plan.mode == Mode::Wave { -font * 0.22 } else { font * 0.4 };
                        let begin = t0.max(0.0);
                        let el = (begin - t0) as f32; // already elapsed part
                        let df = d as f32;
                        if plan.mode == Mode::Wave {
                            // y = 4*amp*(u - u^2), u = t/d
                            if t0 > 0.0 {
                                a.AddCubic(0.0, 0.0, 0.0, 0.0, 0.0)?;
                            }
                            let u0 = el / df;
                            let c0 = 4.0 * amp * (u0 - u0 * u0);
                            let c1 = 4.0 * amp * (1.0 - 2.0 * u0) / df;
                            let c2 = -4.0 * amp / (df * df);
                            a.AddCubic(begin, c0, c1, c2, 0.0)?;
                        } else {
                            // y = amp*(1-u)^2 (ease-out into place)
                            if t0 > 0.0 {
                                a.AddCubic(0.0, amp, 0.0, 0.0, 0.0)?;
                            }
                            let u0 = el / df;
                            let c0 = amp * (1.0 - u0) * (1.0 - u0);
                            let c1 = -2.0 * amp * (1.0 - u0) / df;
                            let c2 = amp / (df * df);
                            a.AddCubic(begin, c0, c1, c2, 0.0)?;
                        }
                        a.End(t0 + d, 0.0)?;
                        v.SetOffsetY(&a)?;
                        keep.push(a.into());
                    } else if plan.mode == Mode::FlyIn && t0 > 0.0 {
                        v.SetOffsetY2(font * 0.4)?;
                    }
                    add(&self.root, &v)?;
                    keep.push(fx.into());
                    keep.push(v.into());
                }
            }
            Mode::Whole => {
                let v = dcomp.CreateVisual()?;
                v.SetContent(&scene.full)?;
                add(&self.root, &v)?;
                keep.push(v.into());
            }
        }
        if let Some(n) = &scene.next {
            let v = dcomp.CreateVisual()?;
            v.SetContent(n)?;
            add(&self.root, &v)?;
            keep.push(v.into());
        }
        scene._keep = keep;
        Ok(())
    }

    /// Animates the whole sentence's opacity.
    pub fn fade_to(&mut self, target: f32, ms: f32) -> windows::core::Result<()> {
        unsafe {
            let from = self.opacity;
            if ms <= 1.0 || (from - target).abs() < 1e-3 {
                self.root_fx.SetOpacity2(target)?;
            } else {
                let d = (ms / 1000.0) as f64;
                let a = self.dcomp.CreateAnimation()?;
                // ease-out cubic-ish: quadratic ease-out
                let dv = target - from;
                a.AddCubic(0.0, from, (2.0 * dv as f64 / d) as f32, (-dv as f64 / (d * d)) as f32, 0.0)?;
                a.End(d, target)?;
                self.root_fx.SetOpacity(&a)?;
            }
            self.opacity = target;
            self.dcomp.Commit()?;
        }
        Ok(())
    }

    /// Short scale kick on a beat.
    pub fn pulse(&self, amount: f32) -> windows::core::Result<()> {
        unsafe {
            let d = 0.18f64;
            let a = self.dcomp.CreateAnimation()?;
            // 1 + amount*(1-u)^2
            a.AddCubic(0.0, 1.0 + amount, (-2.0 * amount as f64 / d) as f32, (amount as f64 / (d * d)) as f32, 0.0)?;
            a.End(d, 1.0)?;
            self.root_scale.SetScaleX(&a)?;
            self.root_scale.SetScaleY(&a)?;
            self.dcomp.Commit()?;
        }
        Ok(())
    }

    pub fn set_glow(&self, v: f32, mode: Mode) {
        if matches!(mode, Mode::Typewriter | Mode::FlyIn) {
            return;
        }
        if let Some(fx) = self.scene.as_ref().and_then(|s| s.glow_fx.as_ref()) {
            unsafe {
                let _ = fx.SetOpacity2(v.clamp(0.0, 1.0));
                let _ = self.dcomp.Commit();
            }
        }
    }

    pub fn clear(&mut self) {
        unsafe {
            let _ = self.root.RemoveAllVisuals();
            self.scene = None;
            let _ = self.root_fx.SetOpacity2(0.0);
            self.opacity = 0.0;
            let _ = self.dcomp.Commit();
        }
    }
}
