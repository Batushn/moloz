//! The sound workbench: render patches to WAV + a spectrogram picture with measurements,
//! play them, list generators and built-in sounds, validate everything.
//!
//! ```text
//! sfx render PATCH [--variants N] [--seconds S] [--param NAME=V | NAME=A..B] [--acoustics NAME] [--out DIR]
//! sfx play PATCH [same options]         through the speakers (for people)
//! sfx gens                              every layer type, effect and field
//! sfx list                              the built-in sounds (moloz:...)
//! sfx check                             parses and renders every built-in, prints warnings
//! sfx all [DIR]                         renders every built-in into DIR (default shots/sfx)
//! sfx index [DIR...]                    indexes recordings (default: the library roots) into index.json
//! sfx search WORD... [-WORD]            finds indexed recordings by folder/file words
//! ```
//! PATCH is a file (`foo.sfx.json`) or a name (`moloz:impact/wood`).

use anyhow::{anyhow, bail, Result};
use moloz::audio::{self, analysis, Acoustics, Audio, Play};
use std::path::{Path, PathBuf};

struct Opts {
    variants: usize,
    seconds: Option<f32>,
    params: Vec<(String, f32, f32)>,
    acoustics: String,
    out: PathBuf,
    gap: f32,
    quiet_cost: bool,
}

fn parse(args: &[String]) -> Result<(Vec<String>, Opts)> {
    let mut o = Opts { variants: 4, seconds: None, params: Vec::new(), acoustics: "room".into(), out: PathBuf::from("shots/sfx"), gap: 0.35, quiet_cost: false };
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].clone();
        let mut val = || -> Result<String> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| anyhow!("{flag} wants a value"))
        };
        match flag.as_str() {
            "--variants" | "-n" => o.variants = val()?.parse()?,
            "--seconds" | "-s" => o.seconds = Some(val()?.parse()?),
            "--acoustics" => o.acoustics = val()?,
            "--out" | "-o" => o.out = PathBuf::from(val()?),
            "--gap" => o.gap = val()?.parse()?,
            "--param" | "-p" => {
                let v = val()?;
                let (k, r) = v.split_once('=').ok_or_else(|| anyhow!("--param NAME=V or NAME=A..B"))?;
                let (a, b) = match r.split_once("..") {
                    Some((a, b)) => (a.parse()?, b.parse()?),
                    None => (r.parse()?, r.parse()?),
                };
                o.params.push((k.to_string(), a, b));
            }
            _ => rest.push(flag),
        }
        i += 1;
    }
    Ok((rest, o))
}

/// Renders N variants one after another; returns the whole recording and each variant's slice.
fn render(name: &str, o: &Opts) -> Result<(Vec<[f32; 2]>, Vec<(usize, usize)>, f32)> {
    let mut a = Audio::offline(48000.0, true);
    a.set_acoustics(Acoustics::named(&o.acoustics).ok_or_else(|| anyhow!("acoustics: {}", Acoustics::NAMES))?);
    let id = a.load(name)?;
    let looping = a.patch(id).map(|p| p.looping || p.params.iter().count() > 0 && p.length.is_none()).unwrap_or(false);
    let step = 0.01;
    let mut spans = Vec::new();
    // Cost: the mixer with nothing playing, measured first, is subtracted.
    let t0 = std::time::Instant::now();
    for _ in 0..100 {
        a.pump(step);
    }
    let idle = t0.elapsed().as_secs_f32();
    let t0 = std::time::Instant::now();
    let rendered0 = a.recording().map_or(0, |r| r.len());
    for k in 0..o.variants.max(1) {
        let start = a.recording().map_or(0, |r| r.len());
        let mut play = Play::default().seed(1000 + k as u64 * 7919);
        for (n, v0, _) in &o.params {
            play = play.param(n, *v0);
        }
        let v = a.play_with(id, play);
        if v == 0 {
            bail!("{name}: did not play: {:?}", a.errors());
        }
        let limit = o.seconds.unwrap_or(if looping { 4.0 } else { 12.0 });
        let mut t = 0.0;
        while t < limit && a.playing(v) {
            for (n, v0, v1) in &o.params {
                if v0 != v1 {
                    a.set(v, n, v0 + (v1 - v0) * (t / limit).min(1.0));
                }
            }
            a.pump(step);
            t += step;
        }
        if a.playing(v) {
            a.stop(v, 0.15);
            for _ in 0..30 {
                a.pump(step);
            }
        }
        // Let the shared reverb ring a little, then the gap.
        let mut g = 0.0;
        while g < o.gap {
            a.pump(step);
            g += step;
        }
        let end = a.recording().map_or(0, |r| r.len());
        spans.push((start, end));
    }
    for e in a.errors() {
        eprintln!("error: {e}");
    }
    let secs = (a.recording().map_or(0, |r| r.len()) - rendered0) as f32 / a.sr;
    let cost = (t0.elapsed().as_secs_f32() - idle * secs) / secs.max(1e-3);
    if !o.quiet_cost || cost > 0.03 {
        println!("{name} cost: {:.2}% of a core while playing (mixer and reverb excluded){}", (cost * 100.0).max(0.0), if cost > 0.03 { "  WARNING: expensive" } else { "" });
    }
    let rec = a.recording().unwrap_or(&[]);
    let rec = rec[rendered0..].to_vec();
    let spans = spans.into_iter().map(|(x, y)| (x - rendered0, y - rendered0)).collect();
    Ok((rec, spans, a.sr))
}

fn stem(name: &str) -> String {
    let base = name.trim_start_matches("moloz:").trim_end_matches(".json").trim_end_matches(".sfx");
    // Files: just their name; built-ins: their path with '_'.
    if name.ends_with(".json") {
        return Path::new(base).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
    }
    Path::new(base).to_string_lossy().replace(['/', '\\'], "_")
}

fn cmd_render(name: &str, o: &Opts, quiet: bool) -> Result<usize> {
    let (rec, spans, sr) = render(name, o)?;
    let s = stem(name);
    let wav = o.out.join(format!("{s}.wav"));
    let png = o.out.join(format!("{s}.png"));
    audio::library::write_wav(&wav, &rec, sr as u32)?;
    analysis::picture(&png, &rec, sr, &s)?;
    let reports: Vec<analysis::Report> = spans.iter().map(|(a, b)| analysis::analyse(&rec[*a..*b], sr)).collect();
    let mut warnings = 0;
    if !quiet {
        println!("{name}: {} variant(s) -> {} + {}", spans.len(), wav.display(), png.display());
    }
    for (i, r) in reports.iter().enumerate() {
        warnings += r.warnings.len();
        if !quiet || !r.warnings.is_empty() {
            if quiet {
                println!("{name} variant {}:", i + 1);
            } else {
                println!(" variant {}:", i + 1);
            }
            println!("{r}");
        }
    }
    if reports.len() > 1 {
        let v = analysis::variation(&reports);
        let note = if v < 0.7 { "  WARNING: variants nearly identical: add {\"rand\": [a, b]} ranges, pick, vary" } else { "" };
        if !quiet || !note.is_empty() {
            println!("{} variation between plays: {v:.2} dB{note}", if quiet { name } else { "" });
        }
        if !note.is_empty() {
            warnings += 1;
        }
    }
    Ok(warnings)
}

fn builtins() -> Vec<String> {
    builtin_files(".sfx.json")
}

/// Built-in files with a suffix (`.sfx.json` patches, `.amb.json` soundscapes) as `moloz:` names.
fn builtin_files(suffix: &str) -> Vec<String> {
    let root = audio::library::builtin_dir();
    let mut out = Vec::new();
    fn walk(d: &Path, root: &Path, suffix: &str, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        let mut v: Vec<_> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        v.sort();
        for p in v {
            if p.is_dir() {
                walk(&p, root, suffix, out);
            } else if let Some(n) = p.to_str().and_then(|s| s.strip_suffix(suffix)) {
                let rel = Path::new(n).strip_prefix(root).map(|r| r.to_string_lossy().to_string()).unwrap_or_default();
                out.push(format!("moloz:{rel}"));
            }
        }
    }
    walk(&root, &root, suffix, &mut out);
    out
}

fn main() -> Result<()> {
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,symphonia_metadata=error,symphonia_core=error")).try_init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (rest, o) = parse(&args)?;
    match rest.first().map(String::as_str) {
        Some("render") => {
            for name in &rest[1..] {
                cmd_render(name, &o, false)?;
            }
        }
        Some("play") => {
            let name = rest.get(1).ok_or_else(|| anyhow!("sfx play PATCH"))?;
            let (rec, _, sr) = render(name, &o)?;
            let tmp = std::env::temp_dir().join("moloz_sfx_play.wav");
            audio::library::write_wav(&tmp, &rec, sr as u32)?;
            // Play through the engine's own output.
            let mut a = Audio::device();
            if a.is_null() {
                bail!("no audio device");
            }
            let json = format!(r#"{{"bus": "ui", "layers": [{{"type": "sample", "file": "{}"}}]}}"#, tmp.display());
            match a.load_str("play", &json) {
                Ok(id) => {
                    let v = a.play(id);
                    let secs = rec.len() as f32 / sr;
                    println!("playing {name} ({secs:.1} s)");
                    let t0 = std::time::Instant::now();
                    while a.playing(v) && t0.elapsed().as_secs_f32() < secs + 1.0 {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        a.pump(0.02);
                    }
                }
                Err(e) => bail!("playing needs the sample generator: {e:#}\n(the WAV is at {})", tmp.display()),
            }
        }
        Some("index") => {
            let lib = audio::Library::new(48000.0);
            let roots: Vec<PathBuf> = if rest.len() > 1 { rest[1..].iter().map(PathBuf::from).collect() } else { lib.roots.iter().skip(1).filter(|r| r.is_dir()).cloned().collect() };
            if roots.is_empty() {
                bail!("no library folder (run tools/fetch_library.sh or pass a folder)");
            }
            for root in roots {
                let t = std::time::Instant::now();
                let ix = audio::library::Index::build(&root, |i, n| {
                    if i % 200 == 0 || i == n {
                        eprint!("\r{}: {i}/{n}", root.display());
                    }
                })?;
                eprintln!();
                let secs: f32 = ix.files.iter().map(|e| e.seconds).sum();
                println!("{}: {} files, {:.0} s of audio, indexed in {:.1} s -> {}", root.display(), ix.files.len(), secs, t.elapsed().as_secs_f32(), root.join(audio::library::Index::FILE).display());
            }
        }
        Some("search") => {
            let words: Vec<String> = rest[1..].to_vec();
            if words.is_empty() {
                bail!("sfx search WORD... (-WORD excludes)");
            }
            let lib = audio::Library::new(48000.0);
            let mut hits = Vec::new();
            let indexes: Vec<audio::library::Index> = lib.roots.iter().filter_map(|r| audio::library::Index::read(r).ok()).collect();
            if indexes.is_empty() {
                bail!("no index.json in the library roots: run `sfx index` (or tools/fetch_library.sh)");
            }
            for ix in &indexes {
                for (score, e) in ix.search(&words) {
                    hits.push((score, ix.root.clone(), e));
                }
            }
            hits.sort_by(|a, b| b.0.total_cmp(&a.0));
            for (_, root, e) in hits.iter().take(30) {
                println!("{:60} {:5.2} s  peak {:5.1} dB  centroid {:5.0} Hz  {}ch  [{}]", e.path, e.seconds, e.peak, e.centroid, e.channels, root.display());
            }
            println!("{} matches (use the path as \"file\"; * picks variants: footstep_concrete_*.ogg)", hits.len());
        }
        Some("gens") => {
            println!("PATCH fields: {}\n", audio::patch::PATCH_FIELDS);
            println!("LAYER fields (every type): {}\n", audio::patch::LAYER_FIELDS);
            println!("Numbers: 0.4 | [[t, v], ...] curve over seconds | \"$param\" | {{\"param\": \"p\", \"map\": [[x, y], ...]}} | {{\"rand\": [a, b], \"log\": true}} | {{\"mul\": [a, b]}}\n");
            println!("LAYER TYPES:");
            for (n, _, doc) in audio::gen::GENERATORS {
                println!("- {n}: {doc}\n");
            }
            println!("FX: {}\n", audio::fx::FX_DOC);
            println!("BUSES: {}", audio::BUSES.join(", "));
            println!("ACOUSTICS: {}", Acoustics::NAMES);
            println!("IMPACT MATERIALS: {}", audio::gen::modal::MATERIALS);
            println!("\nSOUNDSCAPE (.amb.json) fields: {}", audio::ambience::SCAPE_FIELDS);
            println!("WORLD SOUNDS: moloz:impact/<{}> (param power), moloz:impact/debris (amount), moloz:impact/collapse (size), moloz:boom/explosion (size), moloz:boom/thunder (distance), moloz:step/<{}> (weight)", audio::world_sounds::IMPACT_CLASSES.join("|"), audio::world_sounds::SURFACES.join("|"));
        }
        Some("list") => {
            let a = Audio::offline(48000.0, false);
            for n in builtins() {
                let about = a.locate(&n).ok().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()).and_then(|v| v.get("about").and_then(|x| x.as_str()).map(str::to_string)).unwrap_or_default();
                println!("{n:40} {about}");
            }
            let mut a = a;
            println!("\nSOUNDSCAPES (audio.set_ambience / --do \"ambience NAME\"):");
            for n in builtin_files(".amb.json") {
                let about = a.load_soundscape(&n).map(|s| s.about).unwrap_or_else(|e| format!("ERROR {e:#}"));
                println!("{n:40} {about}");
            }
        }
        Some("check") | Some("all") => {
            let check = rest[0] == "check";
            let mut o = o;
            if !check {
                if let Some(d) = rest.get(1) {
                    o.out = PathBuf::from(d);
                }
            } else {
                o.out = std::env::temp_dir().join("moloz_sfx_check");
                o.variants = 3;
                o.quiet_cost = true;
            }
            let (mut bad, mut warn, mut skipped) = (0, 0, 0);
            let names = builtins();
            for n in &names {
                match cmd_render(n, &o, check) {
                    Ok(w) => warn += w,
                    // Patches that use the downloaded library are skipped without it.
                    Err(e) if format!("{e:#}").contains("no sound file matches") => {
                        skipped += 1;
                        println!("skipped {n}: needs the sound library (tools/fetch_library.sh)");
                    }
                    Err(e) => {
                        bad += 1;
                        println!("ERROR {n}: {e:#}");
                    }
                }
            }
            // Soundscapes: parse them and list the patches they name that do not exist.
            let mut a = Audio::offline(48000.0, false);
            let scapes = builtin_files(".amb.json");
            for n in &scapes {
                match a.load_soundscape(n) {
                    Ok(s) => {
                        let names: Vec<&String> = s.beds.iter().map(|b| &b.sound).chain(s.spots.iter().map(|p| &p.sound)).collect();
                        for snd in names {
                            if a.locate(snd).is_err() {
                                warn += 1;
                                println!("{n}: WARNING: names a missing sound {snd}");
                            }
                        }
                    }
                    Err(e) => {
                        bad += 1;
                        println!("ERROR {n}: {e:#}");
                    }
                }
            }
            println!("{} sounds ({skipped} skipped), {} soundscapes, {bad} failed, {warn} warnings", names.len(), scapes.len());
            if bad > 0 {
                std::process::exit(1);
            }
        }
        _ => {
            println!("{}", include_str!("sfx.rs").lines().take_while(|l| l.starts_with("//!")).map(|l| l.trim_start_matches("//!").trim_start_matches(' ')).collect::<Vec<_>>().join("\n"));
        }
    }
    Ok(())
}
