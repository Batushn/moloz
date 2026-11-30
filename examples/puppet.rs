//! Poses a puppet through its moves and writes a preview sheet, so a puppet can be checked
//! (by a person or an AI) without running a game:
//!
//! ```sh
//! cargo run --release --example puppet -- assets/child.puppet.json shots/child.png [SCALE] [ANIM,ANIM…]
//! ```
//!
//! One row per move, 10 moments each: walk and run over one stride (after settling at
//! speed), one-shot moves over their length, loops over a few seconds. Each moment is shown
//! twice: the colours, and lit by a warm key light from the upper left and a cold rim light.

use glam::Vec3;
use moloz::material::{hex_to_linear, Palette};
use moloz::puppet::{Puppet, PuppetDef, PuppetInput, PUPPET_ANIMS};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(input), Some(output)) = (args.first(), args.get(1)) else {
        anyhow::bail!("usage: puppet INPUT.puppet.json OUTPUT.png [SCALE] [ANIM,ANIM...]");
    };
    let scale: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(2);
    let only: Option<Vec<String>> = args.get(3).map(|s| s.split(',').map(str::to_string).collect());
    let text = std::fs::read_to_string(input)?;
    let def: PuppetDef = serde_json::from_str(&text).map_err(|e| anyhow::anyhow!("{input}: {e}"))?;
    let mut palette = Palette::default();
    let (mut puppet, sheet) = Puppet::build(&def, "preview", &mut palette)?;
    let (fw, fh) = (sheet.width, sheet.height);
    let anims: Vec<(&str, bool, f32)> = PUPPET_ANIMS.iter().copied().filter(|(n, _, _)| only.as_ref().is_none_or(|o| o.iter().any(|x| x == n))).collect();
    let cols = 10u32;
    let gap = 2;
    let panel = cols * (fw + gap);
    let (w, h) = ((panel * 2 + gap) * scale, (anims.len() as u32 * (fh + gap) + gap) * scale);
    let mut img = vec![0u8; (w * h * 4) as usize];
    for p in img.chunks_exact_mut(4) {
        p.copy_from_slice(&[24, 26, 32, 255]);
    }
    let key = Vec3::new(-0.55, 0.6, 0.58).normalize();
    let rim = Vec3::new(0.8, 0.1, -0.4).normalize();
    let to_srgb = |c: f32| (c.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8;
    let (walk, run) = (1.8, 4.5);
    let dt = 1.0 / 60.0;
    for (row, &(name, looping, dur)) in anims.iter().enumerate() {
        // Fresh animator per row; settle into the move first where it has a speed.
        let (mut p2, _) = Puppet::build(&def, "preview", &mut palette.clone())?;
        std::mem::swap(&mut puppet, &mut p2);
        let (speed, vy, settle) = match name {
            "walk" => (walk, 0.0, 2.0),
            "run" => (run, 0.0, 2.0),
            "sneak" => (1.0, 0.0, 1.5),
            "push" => (1.2, 0.0, 1.5),
            "jump" => (3.0, 4.0, 0.3),
            "fall" => (2.0, -6.0, 0.5),
            "swing" => (2.0, 0.0, 0.0),
            _ => (0.0, 0.0, 0.0),
        };
        let mut t = 0.0;
        let step = |p: &mut Puppet, t: &mut f32, landed: f32| {
            let anim_time = if looping { *t } else { *t };
            p.animate(&PuppetInput { anim: name, time: anim_time, velocity: Vec3::new(speed, vy, 0.0), facing: 1.0, grounded: vy == 0.0, landed, walk, run, dt });
            *t += dt;
        };
        let n_settle = (settle / dt) as usize;
        for _ in 0..n_settle {
            step(&mut puppet, &mut t, 0.0);
        }
        if name == "land" {
            t = 0.0;
        }
        // Over one stride for gaits, the move's length for one-shots, 2.5 s for loops.
        let span = match name {
            "walk" | "run" | "sneak" | "push" => {
                let cycle = (0.42 + 0.34 * speed as f32).clamp(0.5, 2.3);
                cycle / speed.max(0.1)
            }
            _ if !looping => dur * 1.15,
            _ => 2.5,
        };
        let per = span / cols as f32;
        let start_t = t;
        println!("{name:<8} {}", if looping { "loop" } else { "once" });
        for col in 0..cols {
            let target = start_t + per * col as f32;
            let mut first = name == "land" && col == 0;
            while t < target - 1e-4 {
                step(&mut puppet, &mut t, if first { 9.0 } else { 0.0 });
                first = false;
            }
            if col == 0 {
                step(&mut puppet, &mut t, if name == "land" { 9.0 } else { 0.0 });
            }
            let f = puppet.render();
            for y in 0..fh {
                for x in 0..fw {
                    let i = (y * fw + x) as usize;
                    let m = f.mat[i];
                    if m == 0 {
                        continue;
                    }
                    let mat = palette.get(m).expect("material");
                    let base = Vec3::from(hex_to_linear(&mat.color));
                    let (nx, ny) = (f.normal[i][0] as f32 / 127.0, f.normal[i][1] as f32 / 127.0);
                    let n = Vec3::new(nx, ny, (1.0 - nx * nx - ny * ny).max(0.0).sqrt());
                    let lit = base * (0.18 + Vec3::new(1.0, 0.85, 0.7) * n.dot(key).max(0.0) * 1.1 + Vec3::new(0.3, 0.5, 1.0) * n.dot(rim).max(0.0) * 0.8);
                    let colours = [[to_srgb(base.x), to_srgb(base.y), to_srgb(base.z)], [to_srgb(lit.x), to_srgb(lit.y), to_srgb(lit.z)]];
                    for (k, c) in colours.iter().enumerate() {
                        let ox = gap + k as u32 * (panel + gap) + col * (fw + gap) + x;
                        let oy = gap + row as u32 * (fh + gap) + y;
                        for sy in 0..scale {
                            for sx in 0..scale {
                                let o = (((oy * scale + sy) * w + ox * scale + sx) * 4) as usize;
                                img[o..o + 3].copy_from_slice(c);
                            }
                        }
                    }
                }
            }
        }
    }
    let file = std::fs::File::create(output)?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()?.write_image_data(&img)?;
    println!("{fw}×{fh} px, {} materials -> {output}", palette.materials().len());
    Ok(())
}
