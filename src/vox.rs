//! MagicaVoxel `.vox` files: load models (with their scene placement and materials) and
//! save a volume.
//!
//! ```ignore
//! let ids = world.add_vox("assets/car.vox", Vec3::new(0.0, 0.0, 0.0), true, &Material::new("car", "#ffffff"))?;
//! moloz::vox::save("out.vox", &body.volume, &world.palette)?;
//! ```
//!
//! MagicaVoxel is Z-up; models are turned to Moloz's Y-up (vox x, y, z → x, z, −y). Model
//! translations in the scene graph are applied; model rotations are not (they are rare in
//! practice and the model keeps its own orientation).

use crate::material::{Material, Palette};
use crate::volume::Volume;
use crate::world::{BodyId, World};
use anyhow::{anyhow, bail, Context, Result};
use glam::{IVec3, Quat, UVec3, Vec3};
use std::collections::HashMap;

/// One model from a `.vox` file, already converted to Moloz axes and palette ids.
pub struct VoxModel {
    pub volume: Volume,
    /// Grid position of the model's minimum corner in the file's scene, in voxels.
    pub offset: IVec3,
    /// The `_name` given to it in MagicaVoxel, if any.
    pub name: Option<String>,
}

/// Material settings MagicaVoxel stores per colour (MATL chunk).
#[derive(Clone, Debug, Default)]
pub struct VoxMaterial {
    /// `_diffuse`, `_metal`, `_glass`, `_emit`, `_plastic`, …
    pub kind: String,
    pub metal: f32,
    pub rough: f32,
    pub emit: f32,
    pub flux: f32,
    pub glass: f32,
}

struct Raw {
    models: Vec<(UVec3, Vec<[u8; 4]>)>,
    rgba: Option<Vec<[u8; 4]>>,
    matl: HashMap<u8, VoxMaterial>,
    /// (model index, translation, name) from the scene graph.
    placed: Vec<(usize, IVec3, Option<String>)>,
}

/// Reads the models of a `.vox` file. Each colour index used becomes a palette material made
/// by `make(index, "#rrggbb", vox_material)`; return the material to add (its name decides
/// whether an existing entry is reused).
pub fn load_with(path: &str, palette: &mut Palette, mut make: impl FnMut(u8, &str, &VoxMaterial) -> Material) -> Result<Vec<VoxModel>> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read '{path}'"))?;
    let raw = parse(&bytes).with_context(|| format!("'{path}' is not a valid .vox file"))?;
    let rgba = raw.rgba.clone().unwrap_or_else(default_palette);
    let mut used = [false; 256];
    for (_, voxels) in &raw.models {
        for v in voxels {
            used[v[3] as usize] = true;
        }
    }
    let needed = used.iter().filter(|u| **u).count();
    if palette.materials().len() + needed > 255 {
        bail!("'{path}' uses {needed} colours; the palette has room for {}", 255 - palette.materials().len());
    }
    let mut ids = [0u8; 256];
    for i in 1..256 {
        if !used[i] {
            continue;
        }
        let c = rgba[i - 1];
        let hex = format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
        let vm = raw.matl.get(&(i as u8)).cloned().unwrap_or_default();
        ids[i] = palette.add(make(i as u8, &hex, &vm));
    }
    let convert = |size: UVec3, voxels: &[[u8; 4]]| {
        let mut v = Volume::new(UVec3::new(size.x, size.z, size.y));
        for p in voxels {
            let (x, y, z) = (p[0] as i32, p[1] as i32, p[2] as i32);
            v.set(IVec3::new(x, z, size.y as i32 - 1 - y), ids[p[3] as usize]);
        }
        v
    };
    let mut out = Vec::new();
    if raw.placed.is_empty() {
        for (size, voxels) in &raw.models {
            out.push(VoxModel { volume: convert(*size, voxels), offset: IVec3::ZERO, name: None });
        }
    } else {
        for (m, t, name) in &raw.placed {
            let Some((size, voxels)) = raw.models.get(*m) else { continue };
            // MagicaVoxel places a model's centre (rounded down) at its translation.
            let min = *t - (size.as_ivec3() / 2);
            let offset = IVec3::new(min.x, min.z, -(min.y + size.y as i32));
            out.push(VoxModel { volume: convert(*size, voxels), offset, name: name.clone() });
        }
    }
    Ok(out)
}

/// Like [`load_with`], with every colour made from `base` (strength, density, behaviour…)
/// plus the colour and MagicaVoxel's metal, roughness, glass and emission settings.
pub fn load(path: &str, palette: &mut Palette, base: &Material) -> Result<Vec<VoxModel>> {
    let stem = std::path::Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("vox").to_string();
    load_with(path, palette, |i, hex, vm| material_for(base, &format!("{stem}#{i}"), hex, vm))
}

fn material_for(base: &Material, name: &str, hex: &str, vm: &VoxMaterial) -> Material {
    let mut m = Material { name: name.into(), color: hex.into(), ..base.clone() };
    match vm.kind.as_str() {
        "_metal" => {
            m.metallic = vm.metal.max(0.6);
            m.roughness = vm.rough.clamp(0.02, 1.0);
        }
        "_glass" => {
            m.roughness = vm.rough.clamp(0.02, 0.2);
            m.strength = m.strength.min(0.4);
            m.behavior = crate::material::Behavior::Brittle;
        }
        "_emit" => m.emissive = (vm.emit * (1.0 + vm.flux) * 2.0).max(0.5),
        "_plastic" | "_diffuse" | "" => {
            if vm.rough > 0.0 {
                m.roughness = vm.rough;
            }
        }
        _ => {}
    }
    m
}

/// Writes one volume as a `.vox` file (each axis at most 256 voxels). Material ids become
/// colour indices with the palette's colours.
pub fn save(path: &str, volume: &Volume, palette: &Palette) -> Result<()> {
    let s = volume.size();
    if s.max_element() > 256 {
        bail!("a .vox model is at most 256 voxels per axis; this one is {s}");
    }
    let mut xyzi = Vec::new();
    let mut n = 0u32;
    volume.for_each_solid(|p, m| {
        // Moloz (x, y, z) → vox (x, size.z-1-z, y).
        xyzi.extend_from_slice(&[p.x as u8, (s.z as i32 - 1 - p.z) as u8, p.y as u8, m]);
        n += 1;
    });
    let mut body = Vec::new();
    chunk(&mut body, b"SIZE", &[s.x.to_le_bytes(), s.z.to_le_bytes(), s.y.to_le_bytes()].concat());
    chunk(&mut body, b"XYZI", &[n.to_le_bytes().to_vec(), xyzi].concat());
    let mut rgba = Vec::with_capacity(1024);
    for i in 1..=256usize {
        let c = palette.get(i.min(255) as u8).map_or([128, 128, 128], |m| m.rgb8());
        rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
    }
    chunk(&mut body, b"RGBA", &rgba);
    let mut out = b"VOX ".to_vec();
    out.extend_from_slice(&150u32.to_le_bytes());
    out.extend_from_slice(b"MAIN");
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    std::fs::write(path, out).with_context(|| format!("cannot write '{path}'"))
}

fn chunk(out: &mut Vec<u8>, id: &[u8; 4], content: &[u8]) {
    out.extend_from_slice(id);
    out.extend_from_slice(&(content.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(content);
}

impl World {
    /// Adds every model of a `.vox` file as a body, placed as in the file's scene with its
    /// minimum corner at `pos` + its scene offset. See [`load`] for how materials are made.
    pub fn add_vox(&mut self, path: &str, pos: Vec3, dynamic: bool, base: &Material) -> Result<Vec<BodyId>> {
        let models = load(path, &mut self.palette, base)?;
        let vs = self.voxel_size();
        let lowest = models.iter().map(|m| m.offset).fold(IVec3::MAX, IVec3::min);
        let stem = std::path::Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("vox").to_string();
        let mut ids = Vec::new();
        for m in models {
            let name = m.name.unwrap_or_else(|| stem.clone());
            if let Some(id) = self.add_body(&name, m.volume, pos + (m.offset - lowest).as_vec3() * vs, Quat::IDENTITY, dynamic) {
                ids.push(id);
            }
        }
        Ok(ids)
    }
}

// ---- Parsing --------------------------------------------------------------------------

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let s = self.b.get(self.at..self.at + n).ok_or_else(|| anyhow!("file ends early"))?;
        self.at += n;
        Ok(s)
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }

    fn i32(&mut self) -> Result<i32> {
        Ok(self.u32()? as i32)
    }

    fn string(&mut self) -> Result<String> {
        let n = self.u32()? as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }

    fn dict(&mut self) -> Result<HashMap<String, String>> {
        let n = self.u32()?;
        let mut d = HashMap::new();
        for _ in 0..n {
            let k = self.string()?;
            let v = self.string()?;
            d.insert(k, v);
        }
        Ok(d)
    }
}

enum Node {
    Transform { child: u32, t: IVec3, name: Option<String> },
    Group(Vec<u32>),
    Shape(Vec<u32>),
}

fn parse(bytes: &[u8]) -> Result<Raw> {
    let mut r = Reader { b: bytes, at: 0 };
    if r.take(4)? != b"VOX " {
        bail!("missing 'VOX ' header");
    }
    let _version = r.u32()?;
    if r.take(4)? != b"MAIN" {
        bail!("missing MAIN chunk");
    }
    let _ = r.u32()?;
    let children = r.u32()? as usize;
    let end = (r.at + children).min(bytes.len());
    let mut raw = Raw { models: Vec::new(), rgba: None, matl: HashMap::new(), placed: Vec::new() };
    let mut size = UVec3::ZERO;
    let mut nodes: HashMap<u32, Node> = HashMap::new();
    while r.at + 12 <= end {
        let id: [u8; 4] = r.take(4)?.try_into().expect("4 bytes");
        let len = r.u32()? as usize;
        let kids = r.u32()? as usize;
        let content = r.take(len)?;
        let mut c = Reader { b: content, at: 0 };
        match &id {
            b"SIZE" => size = UVec3::new(c.u32()?, c.u32()?, c.u32()?),
            b"XYZI" => {
                let n = c.u32()? as usize;
                let data = c.take(n * 4)?;
                raw.models.push((size, data.chunks_exact(4).map(|v| [v[0], v[1], v[2], v[3]]).collect()));
            }
            b"RGBA" => raw.rgba = Some(c.take(1024)?.chunks_exact(4).map(|v| [v[0], v[1], v[2], v[3]]).collect()),
            b"MATL" => {
                let mid = c.u32()?;
                let d = c.dict()?;
                let f = |k: &str| d.get(k).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
                let kind = d.get("_type").cloned().unwrap_or_default();
                let vm = VoxMaterial { metal: f("_metal"), rough: f("_rough"), emit: f("_emit"), flux: f("_flux"), glass: f("_trans").max(f("_alpha")), kind };
                raw.matl.insert(mid.min(255) as u8, vm);
            }
            b"nTRN" => {
                let node = c.u32()?;
                let attrs = c.dict()?;
                let child = c.u32()?;
                let _reserved = c.i32()?;
                let _layer = c.i32()?;
                let frames = c.u32()?;
                let mut t = IVec3::ZERO;
                for _ in 0..frames {
                    let fd = c.dict()?;
                    if let Some(s) = fd.get("_t") {
                        let v: Vec<i32> = s.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                        if v.len() == 3 {
                            t = IVec3::new(v[0], v[1], v[2]);
                        }
                    }
                }
                nodes.insert(node, Node::Transform { child, t, name: attrs.get("_name").cloned() });
            }
            b"nGRP" => {
                let node = c.u32()?;
                let _ = c.dict()?;
                let n = c.u32()?;
                let kids = (0..n).map(|_| c.u32()).collect::<Result<Vec<_>>>()?;
                nodes.insert(node, Node::Group(kids));
            }
            b"nSHP" => {
                let node = c.u32()?;
                let _ = c.dict()?;
                let n = c.u32()?;
                let mut models = Vec::new();
                for _ in 0..n {
                    models.push(c.u32()?);
                    let _ = c.dict()?;
                }
                nodes.insert(node, Node::Shape(models));
            }
            _ => {}
        }
        r.take(kids)?;
    }
    // Walk the scene graph from the root transform (node 0), summing translations.
    if nodes.contains_key(&0) {
        let mut stack = vec![(0u32, IVec3::ZERO, None::<String>)];
        let mut guard = 0;
        while let Some((id, t, name)) = stack.pop() {
            guard += 1;
            if guard > 100_000 {
                break;
            }
            match nodes.get(&id) {
                Some(Node::Transform { child, t: tt, name: n }) => stack.push((*child, t + *tt, n.clone().or(name))),
                Some(Node::Group(kids)) => stack.extend(kids.iter().map(|k| (*k, t, None))),
                Some(Node::Shape(models)) => raw.placed.extend(models.iter().map(|m| (*m as usize, t, name.clone()))),
                None => {}
            }
        }
    }
    if raw.models.is_empty() {
        bail!("no models");
    }
    Ok(raw)
}

/// A neutral fallback palette for files without an RGBA chunk (very old files).
fn default_palette() -> Vec<[u8; 4]> {
    (0..256).map(|i| {
        let v = (40 + (i * 53) % 200) as u8;
        [v, v, v, 255]
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_then_load_round_trip() {
        let mut palette = Palette::default();
        let red = palette.add(Material::new("red", "#ff2010"));
        let blue = palette.add(Material::new("blue", "#1030ff"));
        let mut v = Volume::new(UVec3::new(4, 6, 3));
        v.fill_box(IVec3::ZERO, IVec3::new(3, 0, 2), red);
        v.set(IVec3::new(1, 5, 2), blue);
        let dir = std::env::temp_dir().join(format!("moloz_vox_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.vox");
        let path = path.to_str().unwrap();
        save(path, &v, &palette).unwrap();
        let mut fresh = Palette::default();
        let models = load(path, &mut fresh, &Material::new("base", "#ffffff")).unwrap();
        assert_eq!(models.len(), 1);
        let m = &models[0].volume;
        assert_eq!(m.size(), v.size());
        assert_eq!(m.count(), v.count());
        let top = m.get(IVec3::new(1, 5, 2));
        assert_eq!(fresh.get(top).unwrap().rgb8(), [0x10, 0x30, 0xff]);
        assert_eq!(fresh.get(m.get(IVec3::new(0, 0, 0))).unwrap().rgb8(), [0xff, 0x20, 0x10]);
        std::fs::remove_dir_all(dir).ok();
    }
}
