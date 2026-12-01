//! Every material the island uses, and their ids for the generators.

use moloz::prelude::*;

macro_rules! mats {
    ($($field:ident : $color:literal $(. $m:ident ( $v:expr ))*),* $(,)?) => {
        /// Material ids, filled by `Mats::register`.
        #[derive(Clone, Copy)]
        pub struct Mats { $(pub $field: u8,)* }

        impl Mats {
            pub fn register(world: &mut World) -> Self {
                Self { $($field: world.palette.add(Material::new(stringify!($field), $color)$(.$m($v))*),)* }
            }
        }
    };
}

mats! {
    grass: "#5b8f3a" .rough(0.95) .dense(1300.0),
    grass_dry: "#9aa452" .rough(0.95) .dense(1300.0),
    meadow: "#6aa043" .rough(0.95) .dense(1300.0),
    forest_floor: "#4f4325" .rough(0.95) .dense(1300.0),
    moss: "#3e6d27" .rough(0.9) .dense(900.0),
    dirt: "#6b4a30" .rough(0.95) .dense(1500.0),
    stone: "#7d7a75" .rough(0.85) .strong(2.5) .dense(2600.0),
    stone_dark: "#5b5854" .rough(0.85) .strong(2.5) .dense(2600.0),
    gravel: "#8d877d" .rough(0.9) .dense(1800.0),
    sand: "#dcc690" .rough(0.9) .dense(1600.0),
    sand_wet: "#b59d69" .rough(0.6) .dense(1700.0),
    sandstone: "#c98a55" .rough(0.85) .strong(2.0) .dense(2200.0),
    sandstone_dark: "#a5673d" .rough(0.85) .strong(2.0) .dense(2200.0),
    sandstone_light: "#ddb07a" .rough(0.85) .strong(2.0) .dense(2200.0),
    snow: "#eef3f8" .rough(0.55) .dense(400.0),
    bark: "#5a3d28" .rough(0.9) .strong(4.0) .dense(700.0),
    bark_dark: "#3e2a1b" .rough(0.9) .strong(4.0) .dense(700.0),
    pine_bark: "#4d3022" .rough(0.9) .strong(4.0) .dense(700.0),
    palm_bark: "#8a6a45" .rough(0.9) .strong(4.0) .dense(700.0),
    birch: "#e7e3d9" .rough(0.7) .strong(4.0) .dense(700.0),
    birch_mark: "#2c2824" .rough(0.8) .strong(4.0) .dense(700.0),
    leaves_a: "#3d7a29" .rough(0.85) .strong(0.6) .dense(300.0),
    leaves_b: "#2d6121" .rough(0.85) .strong(0.6) .dense(300.0),
    leaves_c: "#5b9634" .rough(0.85) .strong(0.6) .dense(300.0),
    autumn_a: "#c95a25" .rough(0.85) .strong(0.6) .dense(300.0),
    autumn_b: "#e09634" .rough(0.85) .strong(0.6) .dense(300.0),
    autumn_c: "#a93a24" .rough(0.85) .strong(0.6) .dense(300.0),
    pine_a: "#22502c" .rough(0.85) .strong(0.6) .dense(300.0),
    pine_b: "#1b4024" .rough(0.85) .strong(0.6) .dense(300.0),
    birch_leaf: "#8cbf45" .rough(0.85) .strong(0.6) .dense(300.0),
    acacia_leaf: "#6f8f38" .rough(0.85) .strong(0.6) .dense(300.0),
    palm_leaf: "#4e9a37" .rough(0.8) .strong(0.6) .dense(300.0),
    coconut: "#5a3a1e" .rough(0.7) .dense(900.0),
    tall_grass: "#71a847" .rough(0.95) .strong(0.3) .dense(300.0),
    fern: "#3b7c32" .rough(0.9) .strong(0.3) .dense(300.0),
    flower_red: "#e0453a" .rough(0.8) .strong(0.3) .dense(300.0),
    flower_yellow: "#f2cd38" .rough(0.8) .strong(0.3) .dense(300.0),
    flower_white: "#f3f0e7" .rough(0.8) .strong(0.3) .dense(300.0),
    flower_purple: "#9b5fd0" .rough(0.8) .strong(0.3) .dense(300.0),
    mushroom_cap: "#c8322a" .rough(0.6) .strong(0.3) .dense(300.0),
    mushroom_stem: "#e8e0cc" .rough(0.7) .strong(0.3) .dense(300.0),
    glow_cap: "#62f5e2" .glow(3.5) .rough(0.4) .strong(0.3) .dense(300.0),
    cactus: "#4d8a39" .rough(0.75) .strong(1.0) .dense(600.0),
    dry_bush: "#8a7346" .rough(0.95) .strong(0.3) .dense(300.0),
    shell: "#f0d9c8" .rough(0.4) .dense(1200.0),
}
