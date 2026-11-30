//! Bakes a sprite file and writes a preview sheet, so a sprite can be checked (by a person
//! or an AI) without running a game:
//!
//! ```sh
//! cargo run --release --example sprite -- assets/hero.sprite.json shots/hero.png [SCALE]
//! ```
//!
//! One row per animation. Each frame is shown three times side by side: the colours, the
//! normal map (x → red, y → green) and lit by a warm key light from the upper left and a
//! cold rim light from behind, which is roughly how it will look in a game.

use moloz::material::{hex_to_linear, Palette};
use moloz::sprite::{bake, SpriteDef};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(input), Some(output)) = (args.first(), args.get(1)) else {
        anyhow::bail!("usage: sprite INPUT.sprite.json OUTPUT.png [SCALE]");
    };
    let scale: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(4);
    let text = std::fs::read_to_string(input)?;
    let def: SpriteDef = serde_json::from_str(&text).map_err(|e| anyhow::anyhow!("{input}: {e}"))?;
    let mut palette = Palette::default();
    let sheet = bake(&def, "preview", &mut palette)?;
    let (fw, fh) = (sheet.width, sheet.height);
    let cols = sheet.anims.iter().map(|a| a.frames.len()).max().unwrap_or(1) as u32;
    let gap = 2;
    let panel = cols * (fw + gap);
    let (w, h) = ((panel * 3 + gap * 2) * scale, (sheet.anims.len() as u32 * (fh + gap) + gap) * scale);
    let mut img = vec![0u8; (w * h * 4) as usize];
    for p in img.chunks_exact_mut(4) {
        p.copy_from_slice(&[24, 26, 32, 255]);
    }
    let key = glam::Vec3::new(-0.55, 0.6, 0.58).normalize();
    let rim = glam::Vec3::new(0.8, 0.1, -0.4).normalize();
    let to_srgb = |c: f32| (c.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8;
    for (row, anim) in sheet.anims.iter().enumerate() {
        println!("{:<10} {:>2} frames  {:>4.1} fps  {}", anim.name, anim.frames.len(), anim.fps, if anim.looping { "loop" } else { "once" });
        for (col, &fi) in anim.frames.iter().enumerate() {
            let f = &sheet.frames[fi];
            for y in 0..fh {
                for x in 0..fw {
                    let i = (y * fw + x) as usize;
                    let m = f.mat[i];
                    if m == 0 {
                        continue;
                    }
                    let mat = palette.get(m).expect("baked material");
                    let base = glam::Vec3::from(hex_to_linear(&mat.color));
                    let (nx, ny) = (f.normal[i][0] as f32 / 127.0, f.normal[i][1] as f32 / 127.0);
                    let n = glam::Vec3::new(nx, ny, (1.0 - nx * nx - ny * ny).max(0.0).sqrt());
                    let lit = base * (0.18 + glam::Vec3::new(1.0, 0.85, 0.7) * n.dot(key).max(0.0) * 1.1 + glam::Vec3::new(0.3, 0.5, 1.0) * n.dot(rim).max(0.0) * 0.8) + base * mat.emissive;
                    let colours = [
                        [to_srgb(base.x), to_srgb(base.y), to_srgb(base.z)],
                        [((nx * 0.5 + 0.5) * 255.0) as u8, ((ny * 0.5 + 0.5) * 255.0) as u8, (n.z * 255.0) as u8],
                        [to_srgb(lit.x), to_srgb(lit.y), to_srgb(lit.z)],
                    ];
                    for (k, c) in colours.iter().enumerate() {
                        let ox = gap + k as u32 * (panel + gap) + col as u32 * (fw + gap) + x;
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
    println!("{fw}×{fh} px per frame, {} frames, {} materials -> {output}", sheet.frames.len(), palette.materials().len());
    Ok(())
}
