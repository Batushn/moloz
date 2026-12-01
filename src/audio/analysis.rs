//! The ears of someone who cannot listen: a spectrogram picture and numbers that tell
//! whether a sound is what it should be — and whether it sounds *synthetic* (a static
//! harmonic stack, no noise, identical repeats, clicks).
//!
//! `sfx render` (examples/sfx.rs) writes both for every sound it renders.

use super::dsp::to_db;
use anyhow::Result;
use std::f32::consts::PI;
use std::fmt::Write as _;
use std::path::Path;

/// In-place radix-2 FFT (re, im); `n` must be a power of two.
pub fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -2.0 * PI / len as f32;
        let (wr, wi) = (ang.cos(), ang.sin());
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0f32, 0.0f32);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let tr = re[b] * cr - im[b] * ci;
                let ti = re[b] * ci + im[b] * cr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                let ncr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = ncr;
            }
        }
        len <<= 1;
    }
}

/// Power spectra (dB) of hann-windowed frames: `frames[i][bin]`.
pub struct Stft {
    pub n: usize,
    pub hop: usize,
    pub sr: f32,
    pub frames: Vec<Vec<f32>>,
}

pub fn stft(mono: &[f32], sr: f32, n: usize, hop: usize) -> Stft {
    let win: Vec<f32> = (0..n).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / n as f32).cos()).collect();
    let mut frames = Vec::new();
    let mut pos = 0;
    let norm = 2.0 / win.iter().sum::<f32>();
    while pos < mono.len().max(1) {
        let mut re: Vec<f32> = (0..n).map(|i| mono.get(pos + i).copied().unwrap_or(0.0) * win[i]).collect();
        let mut im = vec![0.0; n];
        fft(&mut re, &mut im);
        frames.push((0..n / 2).map(|k| to_db((re[k] * re[k] + im[k] * im[k]).sqrt() * norm)).collect());
        pos += hop;
    }
    Stft { n, hop, sr, frames }
}

/// What a sound measures.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub seconds: f32,
    /// Until the level falls 60 dB under the peak for good.
    pub active: f32,
    pub peak: f32,
    pub rms: f32,
    pub attack_ms: f32,
    /// Estimated time to fall 60 dB after the peak (s); 0 if it never falls.
    pub t60: f32,
    pub centroid: f32,
    /// 0 = pure tones .. 1 = white noise.
    pub flatness: f32,
    /// Strongest narrow peaks of the average spectrum (Hz, dB over the surroundings).
    pub peaks: Vec<(f32, f32)>,
    /// A harmonic series (f0, partials found) if there is one.
    pub harmonic: Option<(f32, usize)>,
    /// How much the spectrum changes over time (dB per frame, average).
    pub flux: f32,
    /// L/R correlation (1 = mono).
    pub correlation: f32,
    pub clipped: usize,
    pub dc: f32,
    pub warnings: Vec<String>,
    /// Energy per octave band (dB): 31, 63, 125, 250, 500, 1k, 2k, 4k, 8k, 16k.
    pub bands: [f32; 10],
}

pub fn analyse(data: &[[f32; 2]], sr: f32) -> Report {
    let mut r = Report { seconds: data.len() as f32 / sr, ..Default::default() };
    if data.is_empty() {
        r.warnings.push("empty".into());
        return r;
    }
    let mono: Vec<f32> = data.iter().map(|s| (s[0] + s[1]) * 0.5).collect();
    let peak = data.iter().map(|s| s[0].abs().max(s[1].abs())).fold(0.0, f32::max);
    r.peak = to_db(peak);
    r.clipped = data.iter().filter(|s| s[0].abs() >= 0.999 || s[1].abs() >= 0.999).count();
    r.dc = mono.iter().sum::<f32>() / mono.len() as f32;
    // 5 ms envelope.
    let w = (0.005 * sr) as usize;
    let env: Vec<f32> = mono.chunks(w.max(1)).map(|c| to_db(c.iter().fold(0.0f32, |m, x| m.max(x.abs())))).collect();
    let pk = env.iter().cloned().fold(-200.0, f32::max);
    let pi = env.iter().position(|e| *e >= pk).unwrap_or(0);
    let last = env.iter().rposition(|e| *e > pk - 60.0).unwrap_or(0);
    r.active = (last + 1) as f32 * w as f32 / sr;
    let first = env.iter().position(|e| *e > pk - 40.0).unwrap_or(0);
    r.attack_ms = (pi.saturating_sub(first)) as f32 * w as f32 / sr * 1000.0;
    // Decay: fit the envelope from the peak down to -40 dB.
    let tail: Vec<(f32, f32)> = env[pi..].iter().enumerate().take_while(|(_, e)| **e > pk - 45.0).map(|(i, e)| (i as f32 * w as f32 / sr, *e)).collect();
    if tail.len() > 4 && pi + tail.len() < env.len() {
        let n = tail.len() as f32;
        let (sx, sy) = tail.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1));
        let (mx, my) = (sx / n, sy / n);
        let (num, den) = tail.iter().fold((0.0, 0.0), |a, p| (a.0 + (p.0 - mx) * (p.1 - my), a.1 + (p.0 - mx) * (p.0 - mx)));
        let slope = num / den.max(1e-9);
        if slope < -1e-3 {
            r.t60 = -60.0 / slope;
        }
    }
    let active_frames = ((r.active * sr) as usize).clamp(1, mono.len());
    r.rms = to_db((mono[..active_frames].iter().map(|x| x * x).sum::<f32>() / active_frames as f32).sqrt());
    let (mut lr, mut ll, mut rr) = (0.0f64, 0.0f64, 0.0f64);
    for s in data {
        lr += (s[0] * s[1]) as f64;
        ll += (s[0] * s[0]) as f64;
        rr += (s[1] * s[1]) as f64;
    }
    r.correlation = (lr / (ll * rr).sqrt().max(1e-12)) as f32;

    // Spectra.
    let n = 4096;
    // Half a window of silence on both sides, so a click at the very start (or a sound
    // shorter than the window) is centred in some frame instead of under the window's
    // zero edge.
    let mut padded = vec![0.0f32; n / 2];
    padded.extend_from_slice(&mono[..active_frames]);
    padded.extend(std::iter::repeat_n(0.0, n / 2));
    let st = stft(&padded, sr, n, 1024);
    let bin = sr / n as f32;
    // Loud frames relative to the loudest frame (a blip shorter than a frame spreads its
    // energy, so comparing with the waveform peak would call it silent).
    let fmax = st.frames.iter().flatten().cloned().fold(-200.0, f32::max);
    let loud: Vec<&Vec<f32>> = st.frames.iter().filter(|f| f.iter().cloned().fold(-200.0, f32::max) > fmax - 50.0).collect();
    if loud.is_empty() {
        r.warnings.push("silent".into());
        return r;
    }
    let mut avg = vec![0.0f32; n / 2];
    for f in &loud {
        for (a, v) in avg.iter_mut().zip(f.iter()) {
            *a += 10f32.powf(v / 10.0);
        }
    }
    for a in &mut avg {
        *a /= loud.len() as f32;
    }
    let (mut cw, mut cs) = (0.0, 0.0);
    let (mut lg, mut ar, mut cnt) = (0.0f64, 0.0f64, 0.0f64);
    for (k, p) in avg.iter().enumerate().skip(1) {
        let f = k as f32 * bin;
        cw += f * p;
        cs += p;
        if f > 50.0 && f < 16000.0 {
            lg += (*p as f64 + 1e-20).ln();
            ar += *p as f64;
            cnt += 1.0;
        }
    }
    r.centroid = cw / cs.max(1e-20);
    let _ = (lg, ar, cnt);
    // Flatness measured locally (third-octave bands from 200 Hz, weighted by their
    // energy), so a steeply sloped noise (brown rumble) still counts as noise and only
    // peaky, tonal spectra score low.
    let (mut fw, mut fs) = (0.0f64, 0.0f64);
    let mut lo_f = 200.0f32;
    while lo_f < 16000.0 {
        let hi_f = lo_f * 1.26;
        let (a, b) = ((lo_f / bin) as usize, ((hi_f / bin) as usize).min(n / 2 - 1));
        if b > a + 3 {
            let band = &avg[a..b];
            let m = band.len() as f64;
            let ar: f64 = band.iter().map(|p| *p as f64).sum::<f64>() / m;
            let lg: f64 = band.iter().map(|p| (*p as f64 + 1e-30).ln()).sum::<f64>() / m;
            let fl = lg.exp() / ar.max(1e-30);
            fw += fl * ar;
            fs += ar;
        }
        lo_f = hi_f;
    }
    r.flatness = (fw / fs.max(1e-30)) as f32;
    for (i, c) in [31.25f32, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0].iter().enumerate() {
        let (lo, hi) = ((c / 1.414 / bin) as usize, ((c * 1.414 / bin) as usize).min(n / 2 - 1));
        let e: f32 = avg[lo.max(1)..=hi.max(lo.max(1))].iter().sum();
        r.bands[i] = 10.0 * e.max(1e-20).log10();
    }
    // Narrow peaks: bins well above the median of their ±1/3-octave neighbourhood.
    let adb: Vec<f32> = avg.iter().map(|p| 10.0 * p.max(1e-20).log10()).collect();
    let top = adb.iter().cloned().fold(-200.0, f32::max);
    let mut peaks = Vec::new();
    for k in 3..n / 2 - 3 {
        let f = k as f32 * bin;
        if f < 40.0 || f > 18000.0 || adb[k] < top - 40.0 {
            continue;
        }
        if adb[k] > adb[k - 1] && adb[k] >= adb[k + 1] {
            let (lo, hi) = (((k as f32) / 1.26) as usize, (((k as f32) * 1.26) as usize).min(n / 2 - 1));
            let mut nb: Vec<f32> = adb[lo..=hi].to_vec();
            nb.sort_by(|a, b| a.total_cmp(b));
            let med = nb[nb.len() / 2];
            let prom = adb[k] - med;
            if prom > 12.0 {
                peaks.push((f, prom, adb[k]));
            }
        }
    }
    peaks.sort_by(|a, b| b.2.total_cmp(&a.2));
    peaks.truncate(8);
    r.peaks = peaks.iter().map(|p| (p.0, p.1)).collect();
    // Harmonic series: some f0 with ≥3 strong peaks at its multiples.
    let mut best: Option<(f32, usize)> = None;
    for &(f0, _, _) in &peaks {
        let mut found = 1;
        for m in 2..10 {
            if peaks.iter().any(|p| ((p.0 / (f0 * m as f32)) - 1.0).abs() < 0.015) {
                found += 1;
            }
        }
        if found >= 3 && best.is_none_or(|b| found > b.1) {
            best = Some((f0, found));
        }
    }
    r.harmonic = best;
    // Flux.
    // Only bins within 60 dB of the loudest count, so a low-passed rumble is judged on
    // the band it actually has, not on silent bins that never change.
    let floor = top - 60.0;
    let (mut flux, mut cnt_f) = (0.0f32, 0usize);
    for wnd in st.frames.windows(2) {
        let (mut d, mut k) = (0.0f32, 0usize);
        for (a, b) in wnd[0].iter().zip(&wnd[1]).skip(2).take(n / 4) {
            if a.max(*b) > floor {
                d += (a.max(floor) - b.max(floor)).abs();
                k += 1;
            }
        }
        if k > 0 {
            flux += d / k as f32;
            cnt_f += 1;
        }
    }
    r.flux = flux / cnt_f.max(1) as f32;

    // Warnings.
    if r.peak < -30.0 {
        r.warnings.push(format!("very quiet (peak {:.0} dBFS): raise gain", r.peak));
    }
    if r.clipped > 0 {
        r.warnings.push(format!("{} clipped samples: lower gain", r.clipped));
    }
    if r.dc.abs() > 0.01 {
        r.warnings.push(format!("DC offset {:.3}", r.dc));
    }
    if let Some((f0, k)) = r.harmonic {
        // Three near-multiples happen by chance among the modes of real objects; four or
        // more with little noise is an oscillator.
        if r.flatness < 0.05 && k >= 4 {
            r.warnings.push(format!("clean harmonic series at {f0:.0} Hz ({k} partials) with little noise: may sound like an oscillator — add noise, inharmonic modes, drift"));
        }
    }
    // Only sustained sounds: a struck object ringing out is static by nature.
    let sustained = r.t60 <= 0.0 || r.t60 > r.active * 2.5;
    if r.active > 1.0 && r.flux < 0.6 && sustained {
        r.warnings.push(format!("static spectrum (flux {:.2} dB/frame): real sounds move — add drift or modulation", r.flux));
    }
    if r.flatness < 0.01 && r.peaks.len() <= 3 {
        r.warnings.push("almost pure tones: lacks texture".into());
    }
    let start = data.iter().take(8).map(|s| s[0].abs().max(s[1].abs())).fold(0.0, f32::max);
    if start > 0.3 {
        r.warnings.push("starts abruptly at a high level (click?)".into());
    }
    let end = data.iter().rev().take(8).map(|s| s[0].abs().max(s[1].abs())).fold(0.0, f32::max);
    if end > 0.05 {
        r.warnings.push("ends abruptly (cut off): longer render or a fade".into());
    }
    r
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut s = String::new();
        let _ = writeln!(s, "  length {:.2} s (sounding {:.2} s), peak {:.1} dBFS, rms {:.1} dB, attack {:.0} ms, T60 {}", self.seconds, self.active, self.peak, self.rms, self.attack_ms, if self.t60 > 0.0 { format!("{:.2} s", self.t60) } else { "-".into() });
        let _ = writeln!(s, "  centroid {:.0} Hz, flatness {:.3} (0 tonal..1 noise), flux {:.2} dB/frame, L/R correlation {:.2}", self.centroid, self.flatness, self.flux, self.correlation);
        let bands: Vec<String> = self.bands.iter().map(|b| format!("{:.0}", b)).collect();
        let _ = writeln!(s, "  octaves 31..16k Hz (dB): {}", bands.join(" "));
        if !self.peaks.is_empty() {
            let p: Vec<String> = self.peaks.iter().map(|(f, pr)| format!("{f:.0} Hz (+{pr:.0})")).collect();
            let _ = writeln!(s, "  resonances: {}", p.join(", "));
        }
        if let Some((f0, k)) = self.harmonic {
            let _ = writeln!(s, "  harmonic series: {f0:.0} Hz × {k}");
        }
        for w in &self.warnings {
            let _ = writeln!(s, "  WARNING: {w}");
        }
        write!(f, "{}", s.trim_end())
    }
}

/// How different several renders of the same sound are (mean dB distance of their octave
/// band levels and of their lengths). Under ~0.7 dB they will sound like one sample
/// repeated.
pub fn variation(reports: &[Report]) -> f32 {
    if reports.len() < 2 {
        return 0.0;
    }
    let mut sum = 0.0;
    let mut n = 0;
    for i in 0..reports.len() {
        for j in i + 1..reports.len() {
            let d: f32 = reports[i].bands.iter().zip(&reports[j].bands).map(|(a, b)| (a - b).abs()).sum::<f32>() / 10.0;
            let dl = 20.0 * ((reports[i].active + 0.01) / (reports[j].active + 0.01)).log10().abs();
            sum += d + dl * 0.5;
            n += 1;
        }
    }
    sum / n as f32
}

fn colour(v: f32) -> [u8; 3] {
    // Dark blue → purple → orange → pale yellow.
    let stops = [(0.0, [6.0, 6.0, 18.0]), (0.3, [60.0, 18.0, 110.0]), (0.55, [170.0, 45.0, 110.0]), (0.78, [245.0, 130.0, 50.0]), (1.0, [252.0, 245.0, 190.0])];
    let v = v.clamp(0.0, 1.0);
    for w in stops.windows(2) {
        if v <= w[1].0 {
            let k = (v - w[0].0) / (w[1].0 - w[0].0);
            let c = |i: usize| (w[0].1[i] + (w[1].1[i] - w[0].1[i]) * k) as u8;
            return [c(0), c(1), c(2)];
        }
    }
    [252, 245, 190]
}

/// Writes a picture of the sound: waveform on top, log-frequency spectrogram (30 Hz..20
/// kHz, 90 dB range) with labelled frequency lines and a tick per 100 ms, and `title`.
pub fn picture(path: &Path, data: &[[f32; 2]], sr: f32, title: &str) -> Result<()> {
    let width = 1000usize;
    let (wave_h, spec_h, top) = (90usize, 360usize, 14usize);
    let height = top + wave_h + spec_h + 14;
    let mut img = vec![[14u8, 14, 20]; width * height];
    let mono: Vec<f32> = data.iter().map(|s| (s[0] + s[1]) * 0.5).collect();
    let secs = (data.len() as f32 / sr).max(0.01);
    let put = |img: &mut Vec<[u8; 3]>, x: usize, y: usize, c: [u8; 3]| {
        if x < width && y < height {
            img[y * width + x] = c;
        }
    };
    // Waveform (peak per column, in dB-ish scale so tails show).
    let per = (mono.len() as f32 / width as f32).max(1.0);
    for x in 0..width {
        let (a, b) = ((x as f32 * per) as usize, (((x + 1) as f32 * per) as usize).min(mono.len()));
        let pk = mono.get(a..b.max(a)).map_or(0.0, |s| s.iter().fold(0.0f32, |m, v| m.max(v.abs())));
        let lin = pk.min(1.0);
        let logv = ((to_db(pk) + 60.0) / 60.0).clamp(0.0, 1.0);
        let mid = top + wave_h / 2;
        let hl = (logv * (wave_h / 2) as f32) as usize;
        let hh = (lin * (wave_h / 2) as f32) as usize;
        for y in 0..hl {
            put(&mut img, x, mid - y, [60, 70, 110]);
            put(&mut img, x, mid + y, [60, 70, 110]);
        }
        for y in 0..hh {
            put(&mut img, x, mid - y, [170, 200, 255]);
            put(&mut img, x, mid + y, [170, 200, 255]);
        }
    }
    // Spectrogram.
    let n = 2048;
    let hop = ((mono.len() / width).max(1)).min(n / 2);
    let st = stft(&mono, sr, n, hop);
    let maxdb = st.frames.iter().flatten().cloned().fold(-200.0, f32::max);
    let (f_lo, f_hi) = (30.0f32, 20000.0f32.min(sr * 0.5));
    let y0 = top + wave_h;
    for x in 0..width {
        let fi = ((x as f32 / width as f32) * mono.len() as f32 / hop as f32) as usize;
        let Some(frame) = st.frames.get(fi) else { continue };
        for y in 0..spec_h {
            let fr = f_lo * (f_hi / f_lo).powf(1.0 - y as f32 / spec_h as f32);
            let kf = fr / sr * n as f32;
            let k = kf as usize;
            let v = if k + 1 < frame.len() { frame[k] + (frame[k + 1] - frame[k]) * (kf - k as f32) } else { -200.0 };
            put(&mut img, x, y0 + y, colour((v - maxdb + 90.0) / 90.0));
        }
    }
    // Frequency lines and labels.
    let label = |img: &mut Vec<[u8; 3]>, x: usize, y: usize, text: &str, c: [u8; 3]| {
        let (px, _) = crate::font5::pixels(text);
        for (dx, dy) in px {
            put(img, x + dx as usize, y + dy as usize, c);
        }
    };
    for (f, t) in [(50.0, "50"), (100.0, "100"), (200.0, "200"), (500.0, "500"), (1000.0, "1K"), (2000.0, "2K"), (5000.0, "5K"), (10000.0, "10K")] {
        let y = y0 + ((1.0 - (f / f_lo).ln() / (f_hi / f_lo).ln()) * spec_h as f32) as usize;
        for x in (0..width).step_by(3) {
            let p = &mut img[y * width + x];
            *p = [p[0].saturating_add(40), p[1].saturating_add(40), p[2].saturating_add(40)];
        }
        label(&mut img, 3, y.saturating_sub(10), t, [200, 200, 200]);
    }
    let ticks = (secs / 0.1) as usize;
    for i in 0..=ticks {
        let x = ((i as f32 * 0.1 / secs) * width as f32) as usize;
        let len = if i % 10 == 0 { 8 } else { 3 };
        for y in 0..len {
            put(&mut img, x, height - 1 - y, [200, 200, 200]);
        }
        if i % 10 == 0 && i > 0 {
            label(&mut img, x + 2, height - 12, &format!("{}S", i / 10), [200, 200, 200]);
        }
    }
    label(&mut img, 3, 3, &title.to_uppercase(), [230, 230, 230]);
    // Save.
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).ok();
    }
    let file = std::fs::File::create(path)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), width as u32, height as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let bytes: Vec<u8> = img.iter().flatten().copied().collect();
    enc.write_header()?.write_image_data(&bytes)?;
    Ok(())
}
