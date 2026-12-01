//! Recorded sounds: where they are found, decoding, resampling to the mixer rate, and a
//! cache. Patches name files relative to their own folder or to a library root, with `*`
//! for variants (`"file": "footsteps/concrete_*.wav"` picks one per play).
//!
//! Roots, searched in order: the patch's folder, `moloz/sounds`, every folder added with
//! `Library::add_root` (games: their `assets/sounds`), `$MOLOZ_SOUND_LIBRARY` (`:`-separated)
//! and `~/.local/share/moloz/library` (where `tools/fetch_library.sh` puts CC0 packs and
//! where to unpack big libraries such as the Sonniss GDC bundles).

use anyhow::{anyhow, bail, Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::dsp::Rng;

/// A decoded recording at the mixer's sample rate, stereo.
#[derive(Debug)]
pub struct Sample {
    pub path: PathBuf,
    pub data: Vec<[f32; 2]>,
    pub sr: f32,
}

impl Sample {
    pub fn seconds(&self) -> f32 {
        self.data.len() as f32 / self.sr
    }
}

pub struct Library {
    pub sr: f32,
    pub roots: Vec<PathBuf>,
    cache: Mutex<HashMap<PathBuf, Arc<Sample>>>,
    globs: Mutex<HashMap<(PathBuf, String), Vec<PathBuf>>>,
}

/// `moloz/sounds`: the built-in patches and their samples.
pub fn builtin_dir() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/sounds"))
}

/// The per-user library folder (`~/.local/share/moloz/library`).
pub fn user_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/moloz/library"))
}

impl Library {
    pub fn new(sr: f32) -> Self {
        let mut roots = vec![builtin_dir()];
        if let Some(v) = std::env::var_os("MOLOZ_SOUND_LIBRARY") {
            roots.extend(std::env::split_paths(&v));
        }
        roots.extend(user_dir());
        Library { sr, roots, cache: Mutex::new(HashMap::new()), globs: Mutex::new(HashMap::new()) }
    }

    /// Adds a folder to search (before the user library).
    pub fn add_root(&mut self, dir: impl Into<PathBuf>) {
        let dir = dir.into();
        if !self.roots.contains(&dir) {
            self.roots.insert(1, dir);
        }
    }

    /// Every file matching `pattern` (`*` and `?` in the file name part), looked up in
    /// `dir` first and then in the roots. Empty if nothing matches.
    pub fn resolve(&self, pattern: &str, dir: &Path) -> Vec<PathBuf> {
        let key = (dir.to_path_buf(), pattern.to_string());
        if let Some(v) = self.globs.lock().unwrap().get(&key) {
            return v.clone();
        }
        let p = Path::new(pattern);
        let mut found = Vec::new();
        let bases: Vec<PathBuf> = if p.is_absolute() { vec![PathBuf::new()] } else { std::iter::once(dir.to_path_buf()).chain(self.roots.iter().cloned()).collect() };
        for base in bases {
            let full = base.join(p);
            let (parent, name) = (full.parent().map(Path::to_path_buf).unwrap_or_default(), full.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
            if !name.contains('*') && !name.contains('?') {
                if full.is_file() {
                    found.push(full);
                }
            } else if let Ok(rd) = std::fs::read_dir(&parent) {
                let mut v: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|q| q.is_file() && q.file_name().is_some_and(|n| glob(&name, &n.to_string_lossy()))).collect();
                v.sort();
                found.extend(v);
            }
            if !found.is_empty() {
                break;
            }
        }
        self.globs.lock().unwrap().insert(key, found.clone());
        found
    }

    /// One file matching `pattern`, chosen at random among the variants, decoded.
    pub fn pick(&self, pattern: &str, dir: &Path, rng: &mut Rng) -> Result<Arc<Sample>> {
        let files = self.resolve(pattern, dir);
        if files.is_empty() {
            bail!("no sound file matches '{pattern}' (looked in {} and {:?})", dir.display(), self.roots);
        }
        self.load(&files[rng.below(files.len())])
    }

    /// Decodes a file (cached).
    pub fn load(&self, path: &Path) -> Result<Arc<Sample>> {
        if let Some(s) = self.cache.lock().unwrap().get(path) {
            return Ok(s.clone());
        }
        let (data, sr) = decode(path).with_context(|| format!("decoding {}", path.display()))?;
        let data = resample(&data, sr, self.sr);
        let s = Arc::new(Sample { path: path.to_path_buf(), data, sr: self.sr });
        self.cache.lock().unwrap().insert(path.to_path_buf(), s.clone());
        Ok(s)
    }

    /// Forgets cached files and globs (after files changed on disk).
    pub fn clear(&self) {
        self.cache.lock().unwrap().clear();
        self.globs.lock().unwrap().clear();
    }
}

/// `*` any run, `?` one character; case-insensitive.
pub fn glob(pat: &str, s: &str) -> bool {
    fn go(p: &[char], s: &[char]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some('*') => (0..=s.len()).any(|i| go(&p[1..], &s[i..])),
            Some('?') => !s.is_empty() && go(&p[1..], &s[1..]),
            Some(c) => s.first().is_some_and(|d| d.eq_ignore_ascii_case(c)) && go(&p[1..], &s[1..]),
        }
    }
    let p: Vec<char> = pat.chars().collect();
    let s: Vec<char> = s.chars().collect();
    go(&p, &s)
}

/// Decodes a file into stereo frames and its sample rate.
pub fn decode(path: &Path) -> Result<(Vec<[f32; 2]>, f32)> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "wav" | "wave" => decode_wav(path),
        _ => bail!("cannot decode '.{ext}' files yet (wav only)"),
    }
}

fn decode_wav(path: &Path) -> Result<(Vec<[f32; 2]>, f32)> {
    let mut r = hound::WavReader::open(path)?;
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().map(|s| s.map(|v| v as f32 * scale)).collect::<Result<_, _>>()?
        }
    };
    let frames = samples.chunks(ch).map(|c| if ch == 1 { [c[0], c[0]] } else { [c[0], c[1]] }).collect();
    Ok((frames, spec.sample_rate as f32))
}

/// Windowed-sinc resampling (16 taps each side; transparent for effects).
pub fn resample(data: &[[f32; 2]], from: f32, to: f32) -> Vec<[f32; 2]> {
    if (from - to).abs() < 0.5 || data.is_empty() {
        return data.to_vec();
    }
    let ratio = to / from;
    let n = ((data.len() as f64) * ratio as f64).ceil() as usize;
    let cutoff = ratio.min(1.0) * 0.95;
    let taps = 16i64;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let x = i as f64 / ratio as f64;
        let c = x.floor() as i64;
        let mut acc = [0.0f32; 2];
        let mut wsum = 0.0f32;
        for k in (c - taps + 1)..=(c + taps) {
            if k < 0 || k as usize >= data.len() {
                continue;
            }
            let d = (x - k as f64) as f32;
            let arg = std::f32::consts::PI * d * cutoff;
            let sinc = if arg.abs() < 1e-6 { 1.0 } else { arg.sin() / arg };
            let win = 0.5 + 0.5 * (std::f32::consts::PI * d / taps as f32).cos();
            let w = sinc * win;
            acc[0] += data[k as usize][0] * w;
            acc[1] += data[k as usize][1] * w;
            wsum += w;
        }
        let g = if wsum.abs() > 1e-6 { 1.0 / wsum } else { 0.0 };
        out.push([acc[0] * g, acc[1] * g]);
    }
    out
}

/// Writes 16-bit stereo WAV (TPDF dither).
pub fn write_wav(path: &Path, data: &[[f32; 2]], sr: u32) -> Result<()> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).ok();
    }
    let spec = hound::WavSpec { channels: 2, sample_rate: sr, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let mut w = hound::WavWriter::create(path, spec).map_err(|e| anyhow!("{}: {e}", path.display()))?;
    let mut rng = Rng::new(7);
    for f in data {
        for c in f {
            let d = (rng.f() - rng.f()) / 32768.0;
            w.write_sample(((c + d).clamp(-1.0, 1.0) * 32767.0).round() as i16)?;
        }
    }
    w.finalize()?;
    Ok(())
}
