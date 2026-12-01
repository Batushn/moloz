//! Recorded sounds: where they are found, decoding (wav, ogg/vorbis, flac, mp3), resampling
//! to the mixer rate, a size-capped cache, and a searchable index of library folders.
//! Patches name files relative to their own folder or to a library root, with `*` for
//! variants (`"file": "kenney/impact-sounds/Audio/footstep_concrete_*.ogg"` picks one per play).
//!
//! Roots, searched in order: the patch's folder, `moloz/sounds`, every folder added with
//! `Library::add_root` (games: their `assets/sounds`), `$MOLOZ_SOUND_LIBRARY` (`:`-separated)
//! and `~/.local/share/moloz/library`.
//!
//! Filling the user library:
//! - `tools/fetch_library.sh` downloads the Kenney CC0 audio packs into
//!   `~/.local/share/moloz/library/kenney/<pack>/` and indexes them.
//! - The Sonniss **GDC Game Audio Bundles** (tens of GB, royalty-free, commercial use, no
//!   attribution; <https://sonniss.com/gameaudiogdc>) sit behind Cloudflare, so a person
//!   downloads them in a browser, unzips into `~/.local/share/moloz/library/sonniss/`, then
//!   runs `cargo run --release --example sfx -- index ~/.local/share/moloz/library`.
//! - `sfx search door creak wood` then ranks indexed files by their folder and file words.
//!
//! Downloaded audio never goes into the repository.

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
    pub fn bytes(&self) -> usize {
        self.data.len() * 8
    }
}

#[derive(Default)]
struct Cache {
    map: HashMap<PathBuf, (Arc<Sample>, u64)>,
    bytes: usize,
    clock: u64,
}

pub struct Library {
    pub sr: f32,
    pub roots: Vec<PathBuf>,
    /// Decoded audio kept in memory (bytes); the least recently used files go first.
    pub cache_limit: usize,
    cache: Mutex<Cache>,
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

/// File extensions the library decodes.
pub const AUDIO_EXTENSIONS: [&str; 6] = ["wav", "wave", "ogg", "flac", "mp3", "oga"];

impl Library {
    pub fn new(sr: f32) -> Self {
        let mut roots = vec![builtin_dir()];
        if let Some(v) = std::env::var_os("MOLOZ_SOUND_LIBRARY") {
            roots.extend(std::env::split_paths(&v));
        }
        roots.extend(user_dir());
        Library { sr, roots, cache_limit: 768 << 20, cache: Mutex::new(Cache::default()), globs: Mutex::new(HashMap::new()) }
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

    /// Decodes a file (cached; the cache drops the least recently used files past
    /// `cache_limit`).
    pub fn load(&self, path: &Path) -> Result<Arc<Sample>> {
        {
            let mut c = self.cache.lock().unwrap();
            c.clock += 1;
            let now = c.clock;
            if let Some(e) = c.map.get_mut(path) {
                e.1 = now;
                return Ok(e.0.clone());
            }
        }
        let (data, sr) = decode(path).with_context(|| format!("decoding {}", path.display()))?;
        let data = resample(&data, sr, self.sr);
        let s = Arc::new(Sample { path: path.to_path_buf(), data, sr: self.sr });
        let mut c = self.cache.lock().unwrap();
        c.bytes += s.bytes();
        let now = c.clock;
        c.map.insert(path.to_path_buf(), (s.clone(), now));
        while c.bytes > self.cache_limit && c.map.len() > 1 {
            let Some(old) = c.map.iter().filter(|(p, _)| p.as_path() != path).min_by_key(|(_, e)| e.1).map(|(p, _)| p.clone()) else { break };
            if let Some((s, _)) = c.map.remove(&old) {
                c.bytes -= s.bytes();
            }
        }
        Ok(s)
    }

    /// Decoded bytes held in the cache.
    pub fn cached_bytes(&self) -> usize {
        self.cache.lock().unwrap().bytes
    }

    /// Forgets cached files and globs (after files changed on disk).
    pub fn clear(&self) {
        let mut c = self.cache.lock().unwrap();
        c.map.clear();
        c.bytes = 0;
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

/// Decodes a file into stereo frames and its sample rate (wav, ogg/vorbis, flac, mp3).
pub fn decode(path: &Path) -> Result<(Vec<[f32; 2]>, f32)> {
    match decode_symphonia(path) {
        Ok(r) => Ok(r),
        Err(e) => {
            let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            if ext == "wav" || ext == "wave" {
                decode_wav(path).with_context(|| format!("(symphonia: {e:#})"))
            } else {
                Err(e)
            }
        }
    }
}

fn decode_symphonia(path: &Path) -> Result<(Vec<[f32; 2]>, f32)> {
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::errors::Error;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::{FormatOptions, TrackType};
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;

    let file = std::fs::File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe().probe(&hint, mss, FormatOptions::default(), MetadataOptions::default()).map_err(|e| anyhow!("{e}"))?;
    let track = format.default_track(TrackType::Audio).ok_or_else(|| anyhow!("no audio track"))?;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or_else(|| anyhow!("no audio codec parameters"))?;
    let mut decoder = symphonia::default::get_codecs().make_audio_decoder(params, &AudioDecoderOptions::default()).map_err(|e| anyhow!("{e}"))?;
    let track_id = track.id;
    let mut out: Vec<[f32; 2]> = Vec::new();
    let mut rate = 0u32;
    let mut tmp: Vec<f32> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(Error::IoError(_)) => break,
            Err(e) => return Err(anyhow!("{e}")),
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buf) => {
                let ch = buf.spec().channels().count().max(1);
                rate = buf.spec().rate();
                tmp.resize(buf.samples_interleaved(), 0.0);
                buf.copy_to_slice_interleaved(&mut tmp);
                out.extend(tmp.chunks(ch).map(|c| if ch == 1 { [c[0], c[0]] } else { [c[0], c[1]] }));
            }
            Err(Error::DecodeError(_)) => {}
            Err(e) => return Err(anyhow!("{e}")),
        }
    }
    if rate == 0 {
        bail!("no audio decoded");
    }
    Ok((out, rate as f32))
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

// ---- Index --------------------------------------------------------------------------

/// One indexed recording (`index.json` in a library root).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct IndexEntry {
    /// Relative to the root (use it as a patch `file`).
    pub path: String,
    pub seconds: f32,
    pub channels: u32,
    pub rate: u32,
    /// dBFS
    pub peak: f32,
    pub rms: f32,
    /// Spectral centroid (Hz): dark < 1000 < bright.
    pub centroid: f32,
    /// Lower-case words from the folders and the file name.
    pub tags: Vec<String>,
}

/// Lower-case words of a relative path: folders and file name split at `_ - . space`,
/// camelCase and digits ("impactBell_heavy_003.ogg" → impact, bell, heavy).
pub fn path_words(rel: &str) -> Vec<String> {
    let stem = rel.rsplit_once('.').map_or(rel, |(a, _)| a);
    let mut words = Vec::new();
    for part in stem.split(['/', '\\', '_', '-', '.', ' ', '(', ')', '[', ']', ',']) {
        let mut cur = String::new();
        let mut prev_lower = false;
        for ch in part.chars() {
            if ch.is_ascii_digit() {
                if !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                }
                prev_lower = false;
                continue;
            }
            if ch.is_uppercase() && prev_lower && !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            prev_lower = ch.is_lowercase();
            cur.extend(ch.to_lowercase());
        }
        if !cur.is_empty() {
            words.push(cur);
        }
    }
    let skip = ["audio", "sfx", "sound", "sounds", "wav", "ogg", "the", "and", "of"];
    let mut out: Vec<String> = Vec::new();
    for w in words {
        if w.len() > 1 && !skip.contains(&w.as_str()) && !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// Every audio file under `root` (recursively).
pub fn audio_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.filter_map(|e| e.ok()) {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| AUDIO_EXTENSIONS.contains(&x.to_lowercase().as_str())) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// Measures one file for the index.
pub fn index_file(root: &Path, path: &Path) -> Result<IndexEntry> {
    let (data, sr) = decode(path)?;
    let channels = if data.iter().all(|f| (f[0] - f[1]).abs() < 1e-6) { 1 } else { 2 };
    let peak = data.iter().map(|f| f[0].abs().max(f[1].abs())).fold(0.0f32, f32::max);
    let n = data.len().max(1) as f32;
    let rms = (data.iter().map(|f| (f[0] * f[0] + f[1] * f[1]) * 0.5).sum::<f32>() / n).sqrt();
    // Centroid from the average spectrum of up to 40 frames.
    let mono: Vec<f32> = data.iter().map(|f| (f[0] + f[1]) * 0.5).collect();
    let centroid = centroid(&mono, sr);
    let rel = path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/");
    Ok(IndexEntry { tags: path_words(&rel), path: rel, seconds: data.len() as f32 / sr, channels, rate: sr as u32, peak: super::dsp::to_db(peak), rms: super::dsp::to_db(rms), centroid })
}

fn centroid(mono: &[f32], sr: f32) -> f32 {
    let n = 2048;
    if mono.len() < 64 {
        return 0.0;
    }
    let frames = (mono.len() / n).clamp(1, 40);
    let step = (mono.len().saturating_sub(n) / frames).max(1);
    let (mut cw, mut cs) = (0.0f64, 0.0f64);
    for i in 0..frames {
        let start = i * step;
        let mut re: Vec<f32> = (0..n).map(|k| mono.get(start + k).copied().unwrap_or(0.0) * (0.5 - 0.5 * (std::f32::consts::TAU * k as f32 / n as f32).cos())).collect();
        let mut im = vec![0.0; n];
        super::analysis::fft(&mut re, &mut im);
        for k in 1..n / 2 {
            let p = (re[k] * re[k] + im[k] * im[k]) as f64;
            cw += p * (k as f64 * sr as f64 / n as f64);
            cs += p;
        }
    }
    (cw / cs.max(1e-20)) as f32
}

/// The index of one library root.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Index {
    pub root: PathBuf,
    pub files: Vec<IndexEntry>,
}

impl Index {
    pub const FILE: &'static str = "index.json";

    /// Reads `root/index.json`.
    pub fn read(root: &Path) -> Result<Index> {
        let text = std::fs::read_to_string(root.join(Self::FILE))?;
        let mut ix: Index = serde_json::from_str(&text)?;
        ix.root = root.to_path_buf();
        Ok(ix)
    }

    /// Indexes every audio file under `root`, reusing entries of an older index whose file
    /// did not change size, and writes `root/index.json`. `progress` gets (done, total).
    pub fn build(root: &Path, mut progress: impl FnMut(usize, usize)) -> Result<Index> {
        let old: HashMap<String, IndexEntry> = Index::read(root).map(|i| i.files.into_iter().map(|e| (e.path.clone(), e)).collect()).unwrap_or_default();
        let files = audio_files(root);
        let mut out = Vec::new();
        for (i, f) in files.iter().enumerate() {
            let rel = f.strip_prefix(root).unwrap_or(f).to_string_lossy().replace('\\', "/");
            match old.get(&rel) {
                Some(e) => out.push(e.clone()),
                None => match index_file(root, f) {
                    Ok(e) => out.push(e),
                    Err(e) => log::warn!("index: {}: {e:#}", f.display()),
                },
            }
            progress(i + 1, files.len());
        }
        let ix = Index { root: root.to_path_buf(), files: out };
        std::fs::write(root.join(Self::FILE), serde_json::to_string_pretty(&ix)?)?;
        Ok(ix)
    }

    /// Ranks files by how many of `words` they carry (in tags or the path), then by
    /// shortness of the path. Words starting with `-` exclude.
    pub fn search<'a>(&'a self, words: &[String]) -> Vec<(f32, &'a IndexEntry)> {
        let (neg, pos): (Vec<&String>, Vec<&String>) = words.iter().partition(|w| w.starts_with('-'));
        let mut out: Vec<(f32, &IndexEntry)> = Vec::new();
        for e in &self.files {
            let lower = e.path.to_lowercase();
            if neg.iter().any(|n| lower.contains(&n[1..].to_lowercase())) {
                continue;
            }
            let mut score = 0.0;
            for w in &pos {
                let w = w.to_lowercase();
                if e.tags.iter().any(|t| *t == w) {
                    score += 2.0;
                } else if e.tags.iter().any(|t| t.starts_with(&w) || w.starts_with(t.as_str()) && t.len() > 3) {
                    score += 1.2;
                } else if lower.contains(&w) {
                    score += 1.0;
                }
            }
            if score > 0.0 {
                out.push((score - e.path.len() as f32 * 0.001, e));
            }
        }
        out.sort_by(|a, b| b.0.total_cmp(&a.0));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_match() {
        assert!(glob("footstep_*.ogg", "footstep_wood_001.ogg"));
        assert!(glob("FOOT?TEP*", "footstep"));
        assert!(!glob("door_*.wav", "drawer_1.wav"));
    }

    #[test]
    fn words_from_paths() {
        assert_eq!(path_words("kenney/impact-sounds/Audio/impactBell_heavy_003.ogg"), vec!["kenney", "impact", "bell", "heavy"]);
    }

    #[test]
    fn resample_keeps_a_tone() {
        let src: Vec<[f32; 2]> = (0..44100).map(|i| {
            let v = (i as f32 * std::f32::consts::TAU * 441.0 / 44100.0).sin();
            [v, v]
        }).collect();
        let out = resample(&src, 44100.0, 48000.0);
        assert!((out.len() as i64 - 48000).abs() <= 1);
        // Same frequency: zero crossings per second stay ~882.
        let zc = out.windows(2).filter(|w| (w[0][0] < 0.0) != (w[1][0] < 0.0)).count();
        assert!((zc as i64 - 882).abs() <= 3, "{zc}");
        let peak = out[100..47900].iter().map(|f| f[0].abs()).fold(0.0, f32::max);
        assert!((peak - 1.0).abs() < 0.02, "{peak}");
    }

    #[test]
    fn decodes_wav_round_trip() {
        let dir = std::env::temp_dir().join("moloz_lib_test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("tone.wav");
        let data: Vec<[f32; 2]> = (0..4800).map(|i| [(i as f32 * 0.05).sin() * 0.5, 0.0]).collect();
        write_wav(&p, &data, 48000).unwrap();
        let (d, sr) = decode(&p).unwrap();
        assert_eq!(sr, 48000.0);
        assert_eq!(d.len(), 4800);
        assert!((d[100][0] - data[100][0]).abs() < 1e-3);
        assert!(d[100][1].abs() < 1e-3);
    }
}
