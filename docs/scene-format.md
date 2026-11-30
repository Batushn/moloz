# Scene format

A scene is one JSON file. Loader: `src/scene.rs`. Full example: `scenes/demo.json`.
Unknown fields are errors.

```jsonc
{
  "voxel_size": 0.1,                    // metres per voxel (default 0.1)
  "bounds": {                           // region that gets shadows and AO
    "origin": [-19.2, -1.6, -19.2],     // world position of its min corner, metres
    "size": [384, 128, 384]             // voxels; rounded up to multiples of 16
  },
  "camera": { "pos": [7.5, 4.2, 11], "yaw": 33, "pitch": -14, "fov": 65 },
  "environment": { /* see below */ },
  "style": { /* see below */ },
  "weather": { /* optional, see below */ },
  "materials": [ /* at least one */ ],
  "bodies": [ /* at least one */ ],
  "lights": [ /* optional */ ],
  "water": { /* optional */ },
  "emitters": [ /* optional */ ]
}
```

Memory for `bounds` is about 2.1 bytes per voxel on the CPU and 1.15 on the GPU
(384×128×384 ≈ 40 MB + 22 MB).

## materials

```json
{ "name": "brick", "color": "#b5533c", "strength": 1, "density": 1800, "emissive": 0,
  "roughness": 0.8, "metallic": 0 }
```

- `strength` (default 1): a tool breaks the voxel when its power ≥ strength. Use a large
  value for unbreakable material.
- `density` (default 800): kg/m³, sets the mass of dynamic bodies.
- `emissive` (default 0): glow, 0..8. It does not light its surroundings; add a light for that.
- `roughness` (default 0.8): 0 = mirror, 1 = matte. Glossy stone 0.2–0.4, polished metal 0.05–0.3.
- `metallic` (default 0): 1 = metal; `color` is then the colour of its reflections
  (gold `#ffe29b`, copper `#e39a72`, steel `#a9adb2`, chrome `#eeeeee`).
- `behavior` (default `"auto"`): how it acts as a structure and when hit: `"metal"` (dents,
  bends on a plastic hinge, strong both ways), `"wood"` (bends a little, then snaps),
  `"brittle"` (stone, brick, concrete, glass: carries weight on top, snaps when bent,
  shatters), `"soft"` (barely holds anything). `"auto"` picks metal when `metallic` > 0.5,
  soft when light and weak, brittle otherwise.
- `friction` (default: from `behavior`), `bounce` (0..1, default: from `behavior`).
- `flammable` (0..1, default: from `behavior`: wood 1, soft 0.5, others 0): how readily it
  catches fire and burns away.
- Density below 1000 floats in water.
- At most 255 materials. `"empty"` is reserved and means "no voxel".

## bodies

```json
{
  "name": "wall", "pos": [-9, 0, 4], "rot": [0, 0, 0], "dynamic": false,
  "size": [50, 18, 5],
  "shapes": [ ... ]
}
```

- `pos`: world position of the body's minimum corner, metres.
- `rot`: degrees around X, Y, Z. Leave static bodies unrotated.
- `dynamic`: true = moved by physics.
- `size`: grid size in voxels, 1..=512 per axis.
- `shapes`: applied in order; later ones overwrite earlier ones. Coordinates are voxel
  indices inside the body. Anything outside `size` is clipped.

### shapes

```json
{ "type": "box", "min": [0, 0, 0], "max": [49, 15, 4], "material": "brick" }
{ "type": "sphere", "center": [20, 40, 20], "radius": 17, "material": "leaves" }
{ "type": "cylinder", "base": [20, 0, 20], "radius": 3.2, "height": 30, "material": "wood" }
```

`box` bounds are inclusive. A cylinder stands upright on `base`. Use `"material": "empty"`
to cut holes (doors, hollow rooms).

Every shape takes an optional `pattern` that mixes in a second material:

```json
"pattern": { "type": "bricks", "alt": "mortar", "width": 6, "height": 3 }
"pattern": { "type": "noise", "alt": "stone", "amount": 0.08 }
"pattern": { "type": "checker", "alt": "wood_dark", "size": 4 }
```

## environment

| Field | Default | Meaning |
|---|---|---|
| `sun_dir` | `[-0.45, -0.8, -0.35]` | direction the light travels |
| `sun_color`, `sun_intensity` | `"#fff1d6"`, 3.2 | |
| `sun_softness` | 0.02 | sun radius in radians; larger = softer shadows |
| `shadow_samples` | 4 | rays per pixel, 1..16 |
| `sky_zenith`, `sky_horizon`, `ground` | | sky gradient and bounce-light colour |
| `ambient_intensity` | 0.9 | |
| `ao_strength` | 0.85 | 0..1 |
| `fog_density` | 0.006 | distance haze per metre, 0 = off |
| `volumetric` | 0 | light-scattering fog per metre at height 0; light shafts and light cones. 0.005 subtle, 0.03 thick |
| `volumetric_height` | 6 | metres over which the fog thins out |
| `volumetric_color` | `"#ffffff"` | fog tint |
| `volumetric_anisotropy` | 0.6 | 0 = even, 0.8 = bright towards the sun |
| `volumetric_noise` | 0.5 | 0 = smooth, 1 = patchy drifting fog |

## style

| Field | Default | Meaning |
|---|---|---|
| `outline` | 0 | ink line strength, 0..1 |
| `outline_color` | `"#1b1622"` | lines multiply the surface colour by this |
| `posterize` | 0 | brightness steps per channel; 0 = smooth |
| `saturation` | 1 | 0 = grey, >1 = vivid |
| `vignette` | 0.25 | lens darkening towards the corners (cos⁴ falloff, stronger with a wide `fov`) |
| `voxel_jitter` | 0.08 | random brightness per voxel |
| `grid` | 0.12 | darkening along voxel edges |
| `exposure` | 1 | |
| `auto_exposure` | 0 | 0 = fixed, 1 = adapts like an eye |
| `tonemap` | 0 | 0 = ACES, 1 = AgX |
| `contrast` | 1 | |
| `bevel` | 0 | rounds exposed voxel edges; width in voxels, 0..0.5 |
| `shadow_tint` | `"#ffffff"` | colour that shadowed areas lean towards |
| `tilt_shift` | 0 | blurs the top and bottom of the screen (miniature look) |
| `bloom` | 0.25 | soft glow spreading from bright areas (0.3 natural, 1 dreamy) |
| `anamorphic` | 0 | horizontal lens streaks from bright lights |
| `anamorphic_color` | `"#6f9cff"` | |
| `lens_flare` | 0 | ghost images of very bright lights |
| `chromatic` | 0 | colour fringes towards the edges |
| `grain` | 0 | film grain |
| `sharpen` | 0.25 | after anti-aliasing |
| `taa` | 1 | temporal anti-aliasing (also cleans soft-shadow and fog noise) |
| `ssr` | 1 | screen-space reflections |
| `render_scale` | 1 | 3D resolution as a fraction of the window (0.5–1); the UI stays sharp |
| `crosshair` | 0 | size in pixels of a dot at the screen centre |
| `gi` | 1 | global illumination (bounced light, glowing voxels lighting their surroundings); 0 = flat sky light |
| `gi_rays` | 16 | rays per light-probe update (8..64): fewer = cheaper, more = less flicker |
| `rt_reflections` | 1 | reflections that miss on screen are traced through the voxel world |
| `clouds` | 1 | 0 = flat clouds only, 0.5 = cheaper, 1 = full volumetric, 2 = finest |
| `precipitation` | 1 | share of rain streaks / snowflakes drawn |
| `dof` | 0 | depth of field strength (1 = cinematic) |
| `focus` | 0 | sharp distance in metres (0 = what is under the screen centre) |
| `letterbox` | 0 | cinema bars for this aspect ratio (e.g. 2.39) |
| `pixel_height` | 0 | pixel-art mode: render this many pixels tall, blow up with hard edges |
| `debug` | 0 | 1 = lighting only, 2 = normals, 3 = fog, 4 = distance, 5 = GI only |

`scenes/cozy.json` uses all of these for a soft pastel diorama look.

## weather

Clouds, rain, snow, wind and lightning (`src/weather.rs`). Presets in code:
`Weather::clear() / fair() / cloudy() / overcast() / rain() / storm() / snow() / fog()`.

| Field | Default | Meaning |
|---|---|---|
| `clouds` | 0 | sky covered by clouds: 0 = clear, 0.4 = fair, 1 = overcast |
| `cloud_density` | 0.6 | how thick and dark the clouds are |
| `cloud_altitude` | 1400 | cloud base height, metres |
| `cloud_thickness` | 1600 | layer thickness, metres (thin = flat stratus) |
| `cloud_scale` | 1 | size of the cloud shapes |
| `rain` | 0 | 0..1 |
| `snow` | 0 | 0..1 |
| `wind` | `[0, 0, 0]` | m/s; drifts clouds, slants rain, carries smoke |
| `lightning` | 0 | strikes per minute |
| `haze` | 0 | extra distance haze per metre |

## lights

```json
{ "pos": [0, 2.5, 0], "color": "#ffb46b", "intensity": 6, "range": 10 }
{ "pos": [0, 4, 0], "dir": [0, -1, 0.3], "cone": 40, "color": "#fff4e0", "intensity": 30, "range": 25,
  "shadows": true, "volumetric": 1 }
```

- `intensity`: light received by a white wall 1 m away. Falls off with distance squared, to 0 at `range`.
- `cone` > 0 makes a spot light (full angle in degrees) pointing along `dir`.
- `shadows` (default false) traces a shadow ray per lit pixel; use it for a few key lights.
- `volumetric` (default 1) is how much it lights volumetric fog.
- At most 128 lights.

## water

```json
{ "level": -0.25, "area": [-8, -5, 8, 7], "color": "#08303c", "shallow": "#2f9c94",
  "clarity": 4, "waves": 0.03, "wave_length": 2.5 }
```

One horizontal surface at `level`, limited to `area` (`[min_x, min_z, max_x, max_z]`, omit
for endless water). Bodies below the level must make the basin. `clarity` is how many metres
light travels before most of it is absorbed.

## emitters

```json
{ "pos": [0, 1.2, 0], "preset": "fire", "rate": 60, "dir": [0, 1, 0], "scale": 1 }
```

Presets: `smoke`, `fire`, `sparks`, `dust`, `steam`, `embers`, `splash`, `mist`.
`rate` is particles per second; `scale` multiplies their size and speed.
