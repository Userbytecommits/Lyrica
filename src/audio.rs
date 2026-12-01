//! WASAPI loopback: loudness only (RMS envelope), plus a coarse beat/BPM estimate from low-band flux.
//! Runs only while the player is playing; otherwise the thread sleeps and the stream is stopped.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

#[derive(Default)]
pub struct Shared {
    pub active: AtomicBool,
    /// 0..1000
    pub energy: AtomicU32,
    /// 0..1000, ~20 s average, used for mood
    pub energy_long: AtomicU32,
    /// BPM * 10, 0 = unknown
    pub bpm_x10: AtomicU32,
    /// 0..1000
    pub beat_conf: AtomicU32,
    /// crate::now_ms() of the last detected beat
    pub last_beat_ms: AtomicU64,
    /// Voice-band onset strength per 10 ms hop: (crate::now_ms(), flux), last ~30 s.
    pub onsets: std::sync::Mutex<std::collections::VecDeque<(u64, f32)>>,
}

impl Shared {
    pub fn energy(&self) -> f32 {
        self.energy.load(Ordering::Relaxed) as f32 / 1000.0
    }
    pub fn energy_long(&self) -> f32 {
        self.energy_long.load(Ordering::Relaxed) as f32 / 1000.0
    }
    pub fn bpm(&self) -> Option<f32> {
        let b = self.bpm_x10.load(Ordering::Relaxed);
        let c = self.beat_conf.load(Ordering::Relaxed);
        if b > 0 && c >= 350 { Some(b as f32 / 10.0) } else { None }
    }
}

const HOP_HZ: usize = 100; // analysis frames per second
const RING: usize = 512; // ~5 s of onset envelope

struct Analyzer {
    sr: f32,
    hop_len: usize,
    acc_n: usize,
    acc_sq: f64,
    acc_low_sq: f64,
    lp: f32,
    lp_a: f32,
    fast: f32,
    peak: f32,
    long: f32,
    low_avg: f32,
    ring: Vec<f32>,
    ring_pos: usize,
    filled: usize,
    hops: u64,
    period_hops: f32,
    conf: f32,
    last_beat_hop: u64,
    // Voice band (~300–3000 Hz) for the experimental timing check.
    hp_lp: f32,
    hp_a: f32,
    bp: f32,
    bp_a: f32,
    acc_voice_sq: f64,
    voice_avg: f32,
}

impl Analyzer {
    fn new(sr: f32) -> Self {
        let fc = 150.0;
        Self {
            sr,
            hop_len: (sr as usize / HOP_HZ).max(1),
            acc_n: 0,
            acc_sq: 0.0,
            acc_low_sq: 0.0,
            lp: 0.0,
            lp_a: 1.0 - (-2.0 * std::f32::consts::PI * fc / sr).exp(),
            fast: 0.0,
            peak: 0.05,
            long: 0.3,
            low_avg: 0.0,
            ring: vec![0.0; RING],
            ring_pos: 0,
            filled: 0,
            hops: 0,
            period_hops: 0.0,
            conf: 0.0,
            last_beat_hop: 0,
            hp_lp: 0.0,
            hp_a: 1.0 - (-2.0 * std::f32::consts::PI * 300.0 / sr).exp(),
            bp: 0.0,
            bp_a: 1.0 - (-2.0 * std::f32::consts::PI * 3000.0 / sr).exp().min(0.999),
            acc_voice_sq: 0.0,
            voice_avg: 0.0,
        }
    }

    #[inline]
    fn push(&mut self, s: f32, sh: &Shared) {
        self.lp += self.lp_a * (s - self.lp);
        self.acc_sq += (s * s) as f64;
        self.acc_low_sq += (self.lp * self.lp) as f64;
        self.hp_lp += self.hp_a * (s - self.hp_lp);
        let hp = s - self.hp_lp;
        self.bp += self.bp_a * (hp - self.bp);
        self.acc_voice_sq += (self.bp * self.bp) as f64;
        self.acc_n += 1;
        if self.acc_n >= self.hop_len {
            self.hop(sh);
        }
    }

    fn hop(&mut self, sh: &Shared) {
        let rms = (self.acc_sq / self.acc_n as f64).sqrt() as f32;
        let low = (self.acc_low_sq / self.acc_n as f64).sqrt() as f32;
        let voice = (self.acc_voice_sq / self.acc_n as f64).sqrt() as f32;
        self.acc_n = 0;
        self.acc_sq = 0.0;
        self.acc_low_sq = 0.0;
        self.acc_voice_sq = 0.0;
        // Voice-band onset: rise above the recent level.
        let vflux = (voice - self.voice_avg).max(0.0);
        self.voice_avg += 0.1 * (voice - self.voice_avg);
        if let Ok(mut q) = sh.onsets.lock() {
            q.push_back((crate::now_ms(), vflux));
            while q.len() > 3000 {
                q.pop_front();
            }
        }
        self.hops += 1;
        let _ = self.sr;

        // Loudness envelope: fast attack, ~300 ms release.
        let a = if rms > self.fast { 0.35 } else { 0.033 };
        self.fast += a * (rms - self.fast);
        self.peak = (self.peak * 0.9993).max(self.fast).max(0.02); // ~15 s decay
        let rel = (self.fast / self.peak).clamp(0.0, 1.0);
        let db = 20.0 * self.fast.max(1e-5).log10();
        let abs = ((db + 40.0) / 34.0).clamp(0.0, 1.0);
        let energy = 0.5 * rel + 0.5 * abs;
        self.long += 0.0005 * (energy - self.long); // ~20 s
        sh.energy.store((energy * 1000.0) as u32, Ordering::Relaxed);
        sh.energy_long.store((self.long * 1000.0) as u32, Ordering::Relaxed);

        // Onset envelope from low-band flux.
        let flux = (low - self.low_avg).max(0.0);
        self.low_avg += 0.15 * (low - self.low_avg);
        self.ring[self.ring_pos] = flux;
        self.ring_pos = (self.ring_pos + 1) % RING;
        self.filled = (self.filled + 1).min(RING);

        if self.hops % 50 == 0 && self.filled == RING {
            self.estimate_tempo();
            let bpm = if self.period_hops > 0.0 { 60.0 * HOP_HZ as f32 / self.period_hops } else { 0.0 };
            sh.bpm_x10.store((bpm * 10.0) as u32, Ordering::Relaxed);
            sh.beat_conf.store((self.conf * 1000.0) as u32, Ordering::Relaxed);
        }

        // Beat: strong onset, roughly on the expected grid.
        if self.filled == RING && self.period_hops > 0.0 {
            let (mean, sd) = self.stats();
            let since = (self.hops - self.last_beat_hop) as f32;
            if flux > mean + 1.6 * sd && since > 0.6 * self.period_hops {
                self.last_beat_hop = self.hops;
                sh.last_beat_ms.store(crate::now_ms(), Ordering::Relaxed);
                crate::wake();
            }
        }
    }

    fn stats(&self) -> (f32, f32) {
        let n = RING as f32;
        let mean = self.ring.iter().sum::<f32>() / n;
        let var = self.ring.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n;
        (mean, var.sqrt())
    }

    fn estimate_tempo(&mut self) {
        // Linearised copy of the ring, mean removed.
        let mut x = [0f32; RING];
        let mean = self.ring.iter().sum::<f32>() / RING as f32;
        for (i, v) in x.iter_mut().enumerate() {
            *v = self.ring[(self.ring_pos + i) % RING] - mean;
        }
        let e0: f32 = x.iter().map(|v| v * v).sum();
        if e0 < 1e-9 {
            self.conf = 0.0;
            return;
        }
        // 70..180 BPM
        let min_lag = (60.0 * HOP_HZ as f32 / 180.0) as usize;
        let max_lag = (60.0 * HOP_HZ as f32 / 70.0) as usize;
        let mut best = (0usize, f32::MIN);
        for lag in min_lag..=max_lag {
            let mut s = 0.0;
            for i in lag..RING {
                s += x[i] * x[i - lag];
            }
            // Mild preference for 90–140 BPM.
            let bpm = 60.0 * HOP_HZ as f32 / lag as f32;
            let w = if (90.0..=140.0).contains(&bpm) { 1.0 } else { 0.9 };
            let s = s * w;
            if s > best.1 {
                best = (lag, s);
            }
        }
        let norm = best.1 / e0 * RING as f32 / (RING - best.0) as f32;
        self.conf = norm.clamp(0.0, 1.0);
        self.period_hops = best.0 as f32;
    }
}

unsafe fn capture_session(sh: &Shared) -> windows::core::Result<()> {
    let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
    let id_of = |d: &IMMDevice| d.GetId().ok().and_then(|p| { let s = p.to_string().ok(); CoTaskMemFree(Some(p.0 as *const _)); s });
    let dev_id = id_of(&device);
    let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
    let fmt_ptr = client.GetMixFormat()?;
    let fmt = *fmt_ptr;
    let channels = fmt.nChannels.max(1) as usize;
    let bits = fmt.wBitsPerSample;
    let tag = fmt.wFormatTag as u32;
    let is_float = if tag == windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT {
        true
    } else if tag == windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE {
        let ext = *(fmt_ptr as *const windows::Win32::Media::Audio::WAVEFORMATEXTENSIBLE);
        let sub = ext.SubFormat;
        sub == windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
    } else {
        false
    };
    let sr = fmt.nSamplesPerSec as f32;
    client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 2_000_000, 0, fmt_ptr, None)?;
    CoTaskMemFree(Some(fmt_ptr as *const _));
    let capture: IAudioCaptureClient = client.GetService()?;
    client.Start()?;
    crate::log(&format!("audio: loopback {} Hz, {} ch, {} bit, float={}", sr, channels, bits, is_float));
    // Loudness and a 150 Hz low band need nowhere near 48 kHz: analyse every n-th frame.
    let step = ((sr / 12_000.0).floor() as usize).max(1);
    let mut an = Analyzer::new(sr / step as f32);
    let mut phase = 0usize;
    let result = (|| -> windows::core::Result<()> {
        let mut ticks = 0u32;
        while sh.active.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(15));
            ticks += 1;
            if ticks % 133 == 0 {
                // ~2 s: follow a changed default output (e.g. headset plugged in).
                let now_id = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok().and_then(|d| id_of(&d));
                if now_id != dev_id {
                    crate::log("audio: default device changed");
                    return Ok(());
                }
            }
            loop {
                let n = capture.GetNextPacketSize()?;
                if n == 0 {
                    break;
                }
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let silent = flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
                let frames_us = frames as usize;
                let first = (step - phase % step) % step;
                let count = if frames_us > first { (frames_us - first).div_ceil(step) } else { 0 };
                phase = (phase + frames_us) % step;
                if silent || data.is_null() {
                    for _ in 0..count {
                        an.push(0.0, sh);
                    }
                } else if is_float && bits == 32 {
                    let s = std::slice::from_raw_parts(data as *const f32, frames_us * channels);
                    for f in s.chunks_exact(channels).skip(first).step_by(step) {
                        an.push(f.iter().sum::<f32>() / channels as f32, sh);
                    }
                } else if bits == 16 {
                    let s = std::slice::from_raw_parts(data as *const i16, frames_us * channels);
                    for f in s.chunks_exact(channels).skip(first).step_by(step) {
                        an.push(f.iter().map(|v| *v as f32 / 32768.0).sum::<f32>() / channels as f32, sh);
                    }
                }
                capture.ReleaseBuffer(frames)?;
            }
        }
        Ok(())
    })();
    let _ = client.Stop();
    result
}

pub fn run(sh: Arc<Shared>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    loop {
        if !sh.active.load(Ordering::Relaxed) {
            sh.energy.store(0, Ordering::Relaxed);
            std::thread::park_timeout(Duration::from_secs(2));
            continue;
        }
        if let Err(e) = unsafe { capture_session(&sh) } {
            // Device changed or unavailable – retry shortly.
            crate::log(&format!("audio: {e:?}"));
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}
