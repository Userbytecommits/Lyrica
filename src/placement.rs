//! Random sentence placement with blocked zones (centre / crosshair, bottom / hotbar, margins).

use crate::config::Zones;
use windows::Win32::Foundation::RECT;

pub struct Rng(u64);

impl Rng {
    pub fn seeded() -> Self {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E3779B97F4A7C15);
        Rng(t | 1)
    }
    pub fn next_f32(&mut self) -> f32 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545F4914F6CDD1D) >> 40) as f32) / (1u64 << 24) as f32
    }
}

fn overlaps(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)) -> bool {
    a.0 < b.2 && a.2 > b.0 && a.1 < b.3 && a.3 > b.1
}

/// Returns the screen-space centre for a text box of `w`×`h` pixels.
pub fn choose(mon: &RECT, w: f32, h: f32, prev: Option<(f32, f32)>, z: &Zones, rng: &mut Rng) -> (f32, f32) {
    let ml = mon.left as f32;
    let mt = mon.top as f32;
    let mw = (mon.right - mon.left) as f32;
    let mh = (mon.bottom - mon.top) as f32;
    let left = ml + z.margin * mw;
    let right = ml + mw - z.margin * mw;
    let top = mt + z.margin * mh;
    let bottom = mt + mh * (1.0 - z.bottom.max(z.margin));
    let centre = (
        ml + mw * (0.5 - z.center_width / 2.0),
        mt + mh * (0.5 - z.center_height / 2.0),
        ml + mw * (0.5 + z.center_width / 2.0),
        mt + mh * (0.5 + z.center_height / 2.0),
    );
    let areas: Vec<(f32, f32, f32, f32)> = z
        .areas
        .iter()
        .map(|a| (ml + a.x * mw, mt + a.y * mh, ml + (a.x + a.w) * mw, mt + (a.y + a.h) * mh))
        .collect();
    let diag = (mw * mw + mh * mh).sqrt();
    let min_d = z.min_distance * diag;

    let x_lo = left + w / 2.0;
    let x_hi = (right - w / 2.0).max(x_lo);
    let y_lo = top + h / 2.0;
    let y_hi = (bottom - h / 2.0).max(y_lo);

    let mut fallback = None;
    for attempt in 0..120 {
        let cx = x_lo + (x_hi - x_lo) * rng.next_f32();
        let cy = y_lo + (y_hi - y_lo) * rng.next_f32();
        let rect = (cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0);
        if overlaps(rect, centre) || areas.iter().any(|b| overlaps(rect, *b)) {
            continue;
        }
        let far = prev.map(|(px, py)| ((cx - px).powi(2) + (cy - py).powi(2)).sqrt() >= min_d).unwrap_or(true);
        if far {
            return (cx, cy);
        }
        // Distance rule can't always be met (long text): remember a valid spot.
        if fallback.is_none() || attempt > 60 {
            fallback = Some((cx, cy));
        }
    }
    // Top band, horizontally centred, is always outside the crosshair zone if the text fits.
    fallback.unwrap_or((ml + mw / 2.0, y_lo))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avoids_own_areas() {
        let mon = RECT { left: -1920, top: 165, right: 0, bottom: 1245 };
        let mut z = Zones::default();
        z.areas.push(crate::config::Area { x: 0.0, y: 0.0, w: 0.5, h: 0.5 });
        z.areas.push(crate::config::Area { x: 0.6, y: 0.0, w: 0.4, h: 0.3 });
        let mut rng = Rng(777);
        for _ in 0..400 {
            let (cx, cy) = choose(&mon, 300.0, 60.0, None, &z, &mut rng);
            let r = (cx - 150.0, cy - 30.0, cx + 150.0, cy + 30.0);
            let a = (-1920.0, 165.0, -960.0, 705.0);
            let b = (-1920.0 + 0.6 * 1920.0, 165.0, 0.0, 165.0 + 0.3 * 1080.0);
            assert!(!overlaps(r, a) && !overlaps(r, b), "inside own area: {r:?}");
        }
    }

    #[test]
    fn avoids_center_and_bottom() {
        let mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let z = Zones::default();
        let mut rng = Rng(12345);
        let mut prev = None;
        for _ in 0..500 {
            let (cx, cy) = choose(&mon, 600.0, 90.0, prev, &z, &mut rng);
            let r = (cx - 300.0, cy - 45.0, cx + 300.0, cy + 45.0);
            assert!(r.3 <= 1080.0 * (1.0 - 0.18) + 0.5, "in bottom zone");
            assert!(r.0 >= 1920.0 * 0.04 - 0.5 && r.2 <= 1920.0 * 0.96 + 0.5, "outside margins");
            let c = (1920.0 * 0.35, 1080.0 * 0.35, 1920.0 * 0.65, 1080.0 * 0.65);
            assert!(!overlaps(r, c), "over crosshair");
            prev = Some((cx, cy));
        }
    }
}
