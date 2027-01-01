//! Shaders for programs that bring none: lights, fog, and up to eight textures that are combined one after another.
//! Direct3D calls this the fixed pipeline. What a program has set becomes a key, and each key gets code of its own.
use super::asm::{Assembler, Result, FLAT, LINEAR};
use super::shader::{
    finish_pixel, finish_vertex, link, shape_from, usage, usage_name, Fog, PixelKey, Usage, VertexKey, FLOATS, STATE,
};
use crate::dxbc::{Component, Shader, Stage};

/// Where the constants of the vertex shader are in the first buffer.
pub mod at {
    /// The columns of a matrix, so that a product with each gives a component.
    pub const PROJECTION: usize = 4;
    pub const NORMALS: usize = 8;
    /// Factors and offsets that turn places in pixels to those of Direct3D.
    pub const PIXELS: usize = 11;
    /// Start, end, 1 / (end - start), density.
    pub const FOG: usize = 12;
    /// Diffuse, ambient, specular and emissive colour, and the power.
    pub const MATERIAL: usize = 13;
    pub const AMBIENT: usize = 18;
    pub const LIGHTS: usize = 20;
    /// Diffuse, specular and ambient colour, position, direction, falloff with the range, and the cone.
    pub const LIGHT: usize = 7;
    pub const TEXTURES: usize = 80;
    /// From the world to the eye, for each matrix that a vertex can choose.
    pub const WORLDS: usize = 128;
    pub const MOST_WORLDS: usize = 32;
    pub const COUNT: usize = 256;
    /// Of the pixel shader: the colour for all stages, and then one for each.
    pub const FACTOR: usize = 0;
    pub const CONSTANTS: usize = 1;
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub struct Coordinates {
    /// 0 takes them from the vertex, then: normal, position, reflection, and a sphere.
    pub from: u8,
    pub set: u8,
    /// How many numbers the matrix gives, or 0 without one.
    pub transformed: u8,
    pub is_projected: bool,
}
#[derive(Clone, PartialEq, Eq, Hash, Default, Debug)]
pub struct FixedVertex {
    pub base: VertexKey,
    /// The positions are pixels already.
    pub is_on_screen: bool,
    pub has_normal: bool,
    pub has_color: [bool; 2],
    pub has_size: bool,
    /// How many numbers each set of coordinates has.
    pub coordinates: [u8; 8],
    pub is_lit: bool,
    /// 0 is off, then points, spots, and those that are far away.
    pub lights: [u8; 8],
    pub normalizes: bool,
    pub has_near_viewer: bool,
    pub has_specular: bool,
    /// Where diffuse, ambient, specular and emissive colours come from: the material or one of the two colours.
    pub sources: [u8; 4],
    pub stages: [Coordinates; 8],
    /// How many weights a vertex has.
    pub weights: u8,
    pub is_blended: bool,
    pub has_indices: bool,
    pub fog: Fog,
    /// Fog depends on the real distance, not on the depth.
    pub has_range_fog: bool,
    pub scales_points: bool,
}

pub fn vertex(key: &FixedVertex) -> Result<Shader> {
    let mut a = Assembler::new(Stage::Vertex, 0);
    a.constants(FLOATS);
    a.constants(STATE);
    let position = a.temporary();
    let given = a.input(usage_name(if key.is_on_screen { usage::POSITION_T } else { usage::POSITION }), 0, Component::Float);
    let colors = [0, 1].map(|i| {
        let missing = if i == 0 { "l(1.0)" } else { "l(0.0)" };
        if key.has_color[i as usize] {
            format!("{}.xyzw", a.input(usage_name(usage::COLOR), i, Component::Float))
        } else {
            missing.into()
        }
    });
    let eye = a.temporary();
    let normal = a.temporary();
    if key.is_on_screen {
        let t = a.temporary();
        a.lines(&format!("
            div {t}.x, l(1.0), {given}.w
            eq {t}.y, {given}.w, l(0.0)
            movc {t}.x, {t}.y, l(1.0), {t}.x
            mad {position}.xy, {given}.xyxx, cb0[{pixels}].xyxx, cb0[{pixels}].zwzz
            mov {position}.z, {given}.z
            mul {position}.xyz, {position}.xyzx, {t}.xxxx
            mov {position}.w, {t}.x
            mov {eye}.xyz, {given}.zzzz
            mov {eye}.w, l(1.0)
            mov {normal}.xyz, l(0.0, 0.0, -1.0)", pixels = at::PIXELS))?;
    } else {
        to_eye(&mut a, key, &given, &eye, &normal)?;
        for c in 0..4 {
            a.line(&format!("dp4 {position}.{}, {eye}.xyzw, cb0[{}].xyzw", letter(c), at::PROJECTION + c))?;
        }
    }

    let mut given: Vec<Usage> = Vec::new();
    let out = [0, 1].map(|i| {
        given.push((usage::COLOR, i));
        link(&mut a, usage::COLOR, i)
    });
    if key.is_lit && !key.is_on_screen {
        light(&mut a, key, &eye, &normal, &colors, &out)?;
    } else {
        a.line(&format!("mov {}.xyzw, {}", out[0], colors[0]))?;
        a.line(&format!("mov {}.xyzw, {}", out[1], colors[1]))?;
    }
    coordinates(&mut a, key, &eye, &normal, &mut given)?;

    let fog = link(&mut a, usage::FOG, 0);
    given.push((usage::FOG, 0));
    let t = a.temporary();
    match key.fog {
        _ if key.is_on_screen && key.fog == Fog::None && !key.has_color[1] => a.line(&format!("mov {t}.x, l(1.0)"))?,
        // Then the program has put it there itself.
        Fog::None | Fog::Vertex if key.has_color[1] => a.line(&format!("mov {t}.x, {}", colors[1].replace("xyzw", "w")))?,
        Fog::None | Fog::Vertex => a.line(&format!("mov {t}.x, l(1.0)"))?,
        kind => {
            if key.has_range_fog {
                a.line(&format!("dp3 {t}.y, {eye}.xyzx, {eye}.xyzx"))?;
                a.line(&format!("sqrt {t}.y, {t}.y"))?;
            } else {
                a.line(&format!("mov {t}.y, |{eye}.z|"))?;
            }
            super::shader::fog_factor(&mut a, kind, &t, &format!("{t}.y"), &format!("cb0[{}]", at::FOG))?;
        }
    }
    a.line(&format!("mov_sat {fog}.xyzw, {t}.xxxx"))?;

    let size = if !key.base.is_points {
        None
    } else {
        let size = a.temporary();
        if key.has_size {
            let given = a.input(usage_name(usage::POINT_SIZE), 0, Component::Float);
            a.line(&format!("mov {size}.x, {given}.x"))?;
        } else {
            a.line(&format!("mov {size}.x, cb{STATE}[7].x"))?;
        }
        if key.scales_points && !key.is_on_screen {
            // Smaller with the distance. The last number is the height of the picture.
            a.lines(&format!("
                dp3 {t}.x, {eye}.xyzx, {eye}.xyzx
                sqrt {t}.y, {t}.x
                mad {t}.z, cb{STATE}[8].z, {t}.x, cb{STATE}[8].x
                mad {t}.z, cb{STATE}[8].y, {t}.y, {t}.z
                rsq {t}.z, {t}.z
                mul {t}.z, {t}.z, cb{STATE}[8].w
                mul {size}.x, {size}.x, {t}.z"))?;
        }
        Some(size)
    };
    finish_vertex(a, &position, &given, size, &key.base)
}
fn letter(c: usize) -> char {
    ['x', 'y', 'z', 'w'][c]
}

/// The position and the normal as the eye sees them.
fn to_eye(a: &mut Assembler, key: &FixedVertex, given: &str, eye: &str, normal: &str) -> Result {
    let full = a.temporary();
    a.line(&format!("mov {full}.xyz, {given}.xyzx"))?;
    a.line(&format!("mov {full}.w, l(1.0)"))?;
    let n = key.has_normal.then(|| a.input(usage_name(usage::NORMAL), 0, Component::Float));
    a.line(&format!("mov {normal}.xyzw, l(0.0)"))?;
    a.line(&format!("mov {eye}.xyzw, l(0.0, 0.0, 0.0, 1.0)"))?;
    if !key.is_blended {
        for c in 0..3 {
            a.line(&format!("dp4 {eye}.{}, {full}.xyzw, cb0[{}].xyzw", letter(c), at::WORLDS + c))?;
            if let Some(n) = &n {
                a.line(&format!("dp3 {normal}.{}, {n}.xyzx, cb0[{}].xyzx", letter(c), at::NORMALS + c))?;
            }
        }
    } else {
        let weights = (key.weights > 0).then(|| a.input(usage_name(usage::BLEND_WEIGHT), 0, Component::Float));
        let indices = key.has_indices.then(|| {
            // They come as whole numbers or as four bytes, which the layout has made numbers from 0 to 255.
            a.input(usage_name(usage::BLEND_INDICES), 0, Component::Uint)
        });
        let (t, rest, index) = (a.temporary(), a.temporary(), a.temporary());
        a.line(&format!("mov {rest}.x, l(1.0)"))?;
        for i in 0..=key.weights.min(3) as usize {
            match &weights {
                Some(weights) if i < key.weights as usize => {
                    a.line(&format!("mov {rest}.y, {weights}.{}", letter(i)))?;
                    a.line(&format!("add {rest}.x, {rest}.x, -{rest}.y"))?;
                }
                _ => a.line(&format!("mov {rest}.y, {rest}.x"))?,
            }
            let matrix = |c: usize| match &indices {
                Some(_) => format!("cb0[{index}.x + {}]", at::WORLDS + c),
                None => format!("cb0[{}]", at::WORLDS + i * 4 + c),
            };
            if let Some(indices) = &indices {
                a.line(&format!("and {index}.x, {indices}.{}, l({}i)", letter(i), at::MOST_WORLDS - 1))?;
                a.line(&format!("iadd {index}.x, {index}.x, {index}.x"))?;
                a.line(&format!("iadd {index}.x, {index}.x, {index}.x"))?;
            }
            for c in 0..3 {
                a.line(&format!("dp4 {t}.{}, {full}.xyzw, {}.xyzw", letter(c), matrix(c)))?;
            }
            a.line(&format!("mad {eye}.xyz, {t}.xyzx, {rest}.yyyy, {eye}.xyzx"))?;
            if let Some(n) = &n {
                for c in 0..3 {
                    a.line(&format!("dp3 {t}.{}, {n}.xyzx, {}.xyzx", letter(c), matrix(c)))?;
                }
                a.line(&format!("mad {normal}.xyz, {t}.xyzx, {rest}.yyyy, {normal}.xyzx"))?;
            }
        }
    }
    if key.normalizes {
        normalize(a, normal)?;
    }
    Ok(())
}
/// A vector without a length stays as it is.
fn normalize(a: &mut Assembler, v: &str) -> Result {
    let t = a.temporary();
    a.lines(&format!("
        dp3 {t}.x, {v}.xyzx, {v}.xyzx
        max {t}.x, {t}.x, l(0.000000000000000000000000000001)
        rsq {t}.x, {t}.x
        mul {v}.xyz, {v}.xyzx, {t}.xxxx"))
}

fn light(a: &mut Assembler, key: &FixedVertex, eye: &str, normal: &str, colors: &[String; 2], out: &[String; 2]) -> Result {
    let source = |n: usize| match key.sources[n] {
        1 => colors[0].clone(),
        2 => colors[1].clone(),
        _ => format!("cb0[{}].xyzw", at::MATERIAL + n),
    };
    let (diffuse, specular, ambient) = (a.temporary(), a.temporary(), a.temporary());
    let (to, half, t) = (a.temporary(), a.temporary(), a.temporary());
    a.line(&format!("mov {diffuse}.xyzw, l(0.0)"))?;
    a.line(&format!("mov {specular}.xyzw, l(0.0)"))?;
    a.line(&format!("mov {ambient}.xyzw, cb0[{}].xyzw", at::AMBIENT))?;
    const DISTANT: u8 = 3;
    const SPOT: u8 = 2;
    for (i, kind) in key.lights.iter().enumerate().filter(|(_, kind)| **kind != 0) {
        let c = |n: usize| format!("cb0[{}]", at::LIGHTS + i * at::LIGHT + n);
        // `to` points to the light, and t.x is how much of it arrives.
        if *kind == DISTANT {
            a.line(&format!("mov {to}.xyz, -{}.xyzx", c(4)))?;
            a.line(&format!("mov {t}.x, l(1.0)"))?;
        } else {
            a.lines(&format!("
                add {to}.xyz, {position}.xyzx, -{eye}.xyzx
                dp3 {t}.y, {to}.xyzx, {to}.xyzx
                max {t}.y, {t}.y, l(0.000000000000000000000000000001)
                rsq {t}.z, {t}.y
                mul {to}.xyz, {to}.xyzx, {t}.zzzz
                sqrt {t}.z, {t}.y
                mad {t}.x, {falloff}.z, {t}.z, {falloff}.y
                mad {t}.x, {t}.x, {t}.z, {falloff}.x
                div {t}.x, l(1.0), {t}.x
                ge {t}.w, {falloff}.w, {t}.z
                movc {t}.x, {t}.w, {t}.x, l(0.0)", position = c(3), falloff = c(5)))?;
        }
        if *kind == SPOT {
            a.lines(&format!("
                dp3 {t}.y, -{to}.xyzx, {direction}.xyzx
                add {t}.z, {t}.y, -{cone}.y
                mul_sat {t}.z, {t}.z, {cone}.w
                max {t}.z, {t}.z, l(0.00000000000001)
                log {t}.z, {t}.z
                mul {t}.z, {t}.z, {cone}.z
                exp {t}.z, {t}.z
                lt {t}.w, {cone}.y, {t}.y
                movc {t}.z, {t}.w, {t}.z, l(0.0)
                mul {t}.x, {t}.x, {t}.z", direction = c(4), cone = c(6)))?;
        }
        a.lines(&format!("
            mad {ambient}.xyz, {}.xyzx, {t}.xxxx, {ambient}.xyzx
            dp3_sat {t}.y, {normal}.xyzx, {to}.xyzx
            mul {t}.z, {t}.y, {t}.x
            mad {diffuse}.xyz, {}.xyzx, {t}.zzzz, {diffuse}.xyzx", c(2), c(0)))?;
        if key.has_specular {
            if key.has_near_viewer {
                a.line(&format!("mov {half}.xyz, {eye}.xyzx"))?;
                normalize(a, &half)?;
                a.line(&format!("add {half}.xyz, {to}.xyzx, -{half}.xyzx"))?;
            } else {
                a.line(&format!("add {half}.xyz, {to}.xyzx, l(0.0, 0.0, -1.0, 0.0)"))?;
            }
            normalize(a, &half)?;
            a.lines(&format!("
                dp3_sat {t}.z, {normal}.xyzx, {half}.xyzx
                lt {t}.w, l(0.0), {t}.y
                lt {t}.y, l(0.0), {t}.z
                and {t}.w, {t}.w, {t}.y
                max {t}.z, {t}.z, l(0.00000000000001)
                log {t}.z, {t}.z
                mul {t}.z, {t}.z, cb0[{power}].x
                exp {t}.z, {t}.z
                mul {t}.z, {t}.z, {t}.x
                movc {t}.z, {t}.w, {t}.z, l(0.0)
                mad {specular}.xyz, {}.xyzx, {t}.zzzz, {specular}.xyzx", c(1), power = at::MATERIAL + 4))?;
        }
    }
    a.lines(&format!("
        mul {ambient}.xyz, {ambient}.xyzx, {}
        mad {t}.xyz, {diffuse}.xyzx, {}, {ambient}.xyzx
        add {t}.xyz, {t}.xyzx, {}
        mov {t}.w, {}
        mov_sat {}.xyzw, {t}.xyzw
        mul {specular}.xyz, {specular}.xyzx, {}
        mov {specular}.w, {}
        mov_sat {}.xyzw, {specular}.xyzw",
        source(1), source(0), source(3), source(0).replace("xyzw", "wwww"), out[0], source(2),
        // The program may keep its fog there.
        if key.has_color[1] { colors[1].replace("xyzw", "wwww") } else { "l(0.0)".into() }, out[1]))
}

fn coordinates(a: &mut Assembler, key: &FixedVertex, eye: &str, normal: &str, given: &mut Vec<Usage>) -> Result {
    for (i, stage) in key.stages.iter().enumerate() {
        if !key.base.needed.contains(&(usage::TEXCOORD, i as u32)) {
            continue;
        }
        let out = link(a, usage::TEXCOORD, i as u32);
        given.push((usage::TEXCOORD, i as u32));
        let t = a.temporary();
        let set = stage.set.min(7) as usize;
        let count = if stage.from == 0 { key.coordinates[set] } else { 3 };
        match stage.from {
            0 if count == 0 => a.line(&format!("mov {t}.xyzw, l(0.0)"))?,
            0 => {
                let from = a.input(usage_name(usage::TEXCOORD), set as u32, Component::Float);
                a.line(&format!("mov {t}.xyzw, {from}.xyzw"))?;
            }
            1 => a.line(&format!("mov {t}.xyz, {normal}.xyzx"))?,
            2 => a.line(&format!("mov {t}.xyz, {eye}.xyzx"))?,
            3 | 4 => {
                // The direction from the eye, mirrored: E - 2 * (E . N) * N
                let e = a.temporary();
                a.line(&format!("mov {e}.xyz, {eye}.xyzx"))?;
                normalize(a, &e)?;
                a.lines(&format!("
                    dp3 {e}.w, {e}.xyzx, {normal}.xyzx
                    add {e}.w, {e}.w, {e}.w
                    mad {t}.xyz, -{e}.wwww, {normal}.xyzx, {e}.xyzx"))?;
                if stage.from == 4 {
                    a.lines(&format!("
                        add {e}.xyz, {t}.xyzx, l(0.0, 0.0, 1.0, 0.0)
                        dp3 {e}.w, {e}.xyzx, {e}.xyzx
                        max {e}.w, {e}.w, l(0.000000000000000000000000000001)
                        rsq {e}.w, {e}.w
                        mul {e}.w, {e}.w, l(0.5)
                        mad {t}.xy, {t}.xyxx, {e}.wwww, l(0.5)
                        mov {t}.z, l(0.0)"))?;
                }
            }
            other => return Err(format!("texture coordinates of the kind {other}")),
        }
        if stage.from != 0 {
            a.line(&format!("mov {t}.w, l(1.0)"))?;
        }
        if stage.transformed != 0 {
            // A one follows behind the last number, and then zeros.
            match count {
                1 => a.line(&format!("mov {t}.yzw, l(0.0, 1.0, 0.0, 0.0)"))?,
                2 => a.line(&format!("mov {t}.zw, l(0.0, 0.0, 1.0, 0.0)"))?,
                _ => {}
            }
            let moved = a.temporary();
            a.line(&format!("mov {moved}.xyzw, l(0.0, 0.0, 0.0, 1.0)"))?;
            for c in 0..stage.transformed.min(4) as usize {
                a.line(&format!("dp4 {moved}.{}, {t}.xyzw, cb0[{}].xyzw", letter(c), at::TEXTURES + i * 4 + c))?;
            }
            a.line(&format!("mov {t}.xyzw, {moved}.xyzw"))?;
        }
        if stage.is_projected {
            // The pixel shader divides by the last component.
            match if stage.transformed != 0 { stage.transformed } else { count } {
                2 => a.line(&format!("mov {t}.w, {t}.y"))?,
                3 => a.line(&format!("mov {t}.w, {t}.z"))?,
                _ => {}
            }
        }
        a.line(&format!("mov {out}.xyzw, {t}.xyzw"))?;
    }
    Ok(())
}

// --- Pixels ---

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub struct Combine {
    /// The operation, the two arguments, and the third one.
    pub color: [u8; 4],
    pub alpha: [u8; 4],
    pub to_temporary: bool,
    pub has_texture: bool,
}
/// How a texture shows which of its texels have the colour of the key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub enum ColorKey {
    #[default]
    None,
    /// The format of the program has no alpha, so all that is left counts as opaque.
    Opaque,
    WithAlpha,
}
#[derive(Clone, PartialEq, Eq, Hash, Default, Debug)]
pub struct FixedPixel {
    pub base: PixelKey,
    pub keys: [ColorKey; 8],
    /// Up to the first one that is off.
    pub stages: Vec<Combine>,
}
mod op {
    pub const DISABLE: u8 = 1;
    pub const SELECT_1: u8 = 2;
    pub const BLEND_TEXTURE_ALPHA_PM: u8 = 15;
    pub const BUMP: u8 = 22;
    pub const BUMP_LUMINANCE: u8 = 23;
    pub const DOT_3: u8 = 24;
}
const TEXTURE: u8 = 2;

impl FixedPixel {
    /// The stages whose textures have a meaning.
    fn samples(&self, i: usize) -> bool {
        let s = &self.stages[i];
        let blends = |op: u8| matches!(op, 13 | op::BLEND_TEXTURE_ALPHA_PM | op::BUMP | op::BUMP_LUMINANCE);
        let reads = |p: &[u8; 4]| blends(p[0]) || arguments(p[0]).iter().any(|n| p[*n] & 15 == TEXTURE);
        s.has_texture && (reads(&s.color) || reads(&s.alpha))
    }
    pub fn needed(&self) -> Vec<Usage> {
        let mut list = vec![(usage::COLOR, 0), (usage::COLOR, 1)];
        list.extend((0..self.stages.len()).filter(|i| self.samples(*i)).map(|i| (usage::TEXCOORD, i as u32)));
        if self.base.fog == Fog::Vertex {
            list.push((usage::FOG, 0));
        }
        list
    }
}
/// Which of the arguments an operation reads. The third one comes last in the key.
fn arguments(op: u8) -> &'static [usize] {
    match op {
        0 | op::DISABLE => &[],
        op::SELECT_1 | op::BUMP | op::BUMP_LUMINANCE => &[1],
        3 => &[2],
        25 | 26 => &[1, 2, 3],
        _ => &[1, 2],
    }
}

pub fn pixel(key: &FixedPixel) -> Result<Shader> {
    let mut a = Assembler::new(Stage::Pixel, 0);
    a.constants(FLOATS);
    a.constants(STATE);
    let how = if key.base.is_flat { FLAT } else { LINEAR };
    let [diffuse, specular] = [0, 1].map(|i| a.input_from(usage_name(usage::COLOR), i, 0, Component::Float, how));
    let (current, temporary, result) = (a.temporary(), a.temporary(), a.temporary());
    a.line(&format!("mov {current}.xyzw, {diffuse}.xyzw"))?;
    a.line(&format!("mov {temporary}.xyzw, l(0.0)"))?;
    // What the stage before this one wants to do to its coordinates.
    let mut bump: Option<(usize, String, bool)> = None;
    for (i, stage) in key.stages.iter().enumerate() {
        let moves = bump.take();
        let texel = a.temporary();
        if key.samples(i) {
            let from = a.input(usage_name(usage::TEXCOORD), i as u32, Component::Float);
            let place = a.temporary();
            a.line(&format!("mov {place}.xyzw, {from}.xyzw"))?;
            if key.base.projected >> i & 1 != 0 {
                a.line(&format!("div {place}.xyzw, {place}.xyzw, {place}.wwww"))?;
            }
            if let Some((before, by, _)) = &moves {
                let matrix = format!("cb{STATE}[{}]", 3 + before * 2);
                a.line(&format!("mad {place}.xy, {by}.xxxx, {matrix}.xyyy, {place}.xyyy"))?;
                a.line(&format!("mad {place}.xy, {by}.yyyy, {matrix}.zwww, {place}.xyyy"))?;
            }
            a.texture(i as u32, shape_from(key.base.shapes[i]));
            if key.base.shadows >> i & 1 != 0 {
                a.line(&format!("mov_sat {place}.z, {place}.z"))?;
                a.line(&format!("sample_c {texel}.x, {place}.xyzw, t{i}.xyzw, s{i}, {place}.z"))?;
                a.line(&format!("mov {texel}.xyzw, {texel}.xxxx"))?;
            } else {
                a.line(&format!("sample {texel}.xyzw, {place}.xyzw, t{i}.xyzw, s{i}"))?;
            }
            if key.keys[i] != ColorKey::None {
                let least = if key.keys[i] == ColorKey::Opaque { "0.5" } else { "0.002" };
                let t = a.temporary();
                a.line(&format!("lt {t}.x, {texel}.w, l({least})"))?;
                a.line(&format!("discard_nz {t}.x"))?;
                if key.keys[i] == ColorKey::Opaque {
                    a.line(&format!("mov {texel}.w, l(1.0)"))?;
                }
            }
            if let Some((before, by, true)) = &moves {
                let scale = format!("cb{STATE}[{}]", 4 + before * 2);
                a.line(&format!("mad_sat {place}.w, {by}.z, {scale}.x, {scale}.y"))?;
                a.line(&format!("mul {texel}.xyz, {texel}.xyzx, {place}.wwww"))?;
            }
        } else {
            a.line(&format!("mov {texel}.xyzw, l(0.0, 0.0, 0.0, 1.0)"))?;
        }
        if matches!(stage.color[0], op::BUMP | op::BUMP_LUMINANCE) {
            bump = Some((i, texel, stage.color[0] == op::BUMP_LUMINANCE));
            continue;
        }
        let registers = [&diffuse, &current, &texel, &format!("cb0[{}]", at::FACTOR), &specular, &temporary,
            &format!("cb0[{}]", at::CONSTANTS + i)].map(String::clone);
        let read = |a: &mut Assembler, number: u8, is_alpha: bool| -> Result<String> {
            const COMPLEMENT: u8 = 0x10;
            const ALPHA: u8 = 0x20;
            let from = registers.get(number as usize & 15).ok_or("an unknown argument of a texture stage")?;
            let letters = if is_alpha || number & ALPHA != 0 { "wwww" } else { "xyzw" };
            if number & COMPLEMENT == 0 {
                return Ok(format!("{from}.{letters}"));
            }
            let t = a.temporary();
            a.line(&format!("add {t}.xyzw, l(1.0), -{from}.{letters}"))?;
            Ok(format!("{t}.xyzw"))
        };
        for (is_alpha, parts) in [(false, &stage.color), (true, &stage.alpha)] {
            let op = parts[0];
            if is_alpha && stage.color[0] == op::DOT_3 {
                continue; // it has written all four
            }
            let mask = match (is_alpha, op) {
                (true, _) => "w",
                (_, op::DOT_3) => "xyzw",
                _ => "xyz",
            };
            let mut s = [const { String::new() }; 4];
            for n in arguments(op) {
                s[*n] = read(&mut a, parts[*n], is_alpha)?;
            }
            let [_, x, y, z] = &s;
            let alpha = |of: &str| format!("{}.wwww", of.split('.').next().unwrap_or(of));
            let t = a.temporary();
            let blend = |a: &mut Assembler, by: String| -> Result {
                a.line(&format!("add {t}.xyzw, {x}, -{y}"))?;
                a.line(&format!("mad_sat {result}.{mask}, {t}.xyzw, {by}, {y}"))
            };
            match op {
                0 | op::DISABLE => a.line(&format!("mov {result}.{mask}, {current}.xyzw"))?,
                op::SELECT_1 => a.line(&format!("mov {result}.{mask}, {x}"))?,
                3 => a.line(&format!("mov {result}.{mask}, {y}"))?,
                4 | 17 => a.line(&format!("mul_sat {result}.{mask}, {x}, {y}"))?,
                5 | 6 => {
                    a.line(&format!("mul {t}.xyzw, {x}, {y}"))?;
                    a.line(&format!("mul_sat {result}.{mask}, {t}.xyzw, l({:?})", if op == 5 { 2.0 } else { 4.0 }))?;
                }
                7 => a.line(&format!("add_sat {result}.{mask}, {x}, {y}"))?,
                8 | 9 => {
                    a.line(&format!("add {t}.xyzw, {x}, {y}"))?;
                    a.line(&format!("add {t}.xyzw, {t}.xyzw, l(-0.5)"))?;
                    a.line(&format!("mul_sat {result}.{mask}, {t}.xyzw, l({:?})", if op == 8 { 1.0 } else { 2.0 }))?;
                }
                10 => a.line(&format!("add_sat {result}.{mask}, {x}, -{y}"))?,
                11 => {
                    a.line(&format!("add {t}.xyzw, l(1.0), -{x}"))?;
                    a.line(&format!("mad_sat {result}.{mask}, {t}.xyzw, {y}, {x}"))?;
                }
                12 => blend(&mut a, format!("{diffuse}.wwww"))?,
                13 => blend(&mut a, format!("{texel}.wwww"))?,
                14 => blend(&mut a, format!("cb0[{}].wwww", at::FACTOR))?,
                16 => blend(&mut a, format!("{current}.wwww"))?,
                op::BLEND_TEXTURE_ALPHA_PM => {
                    a.line(&format!("add {t}.xyzw, l(1.0), -{texel}.wwww"))?;
                    a.line(&format!("mad_sat {result}.{mask}, {t}.xyzw, {y}, {x}"))?;
                }
                18 => a.line(&format!("mad_sat {result}.{mask}, {}, {y}, {x}", alpha(x)))?,
                19 => {
                    a.line(&format!("mul {t}.xyzw, {x}, {y}"))?;
                    a.line(&format!("add_sat {result}.{mask}, {t}.xyzw, {}", alpha(x)))?;
                }
                20 => {
                    a.line(&format!("add {t}.xyzw, l(1.0), -{}", alpha(x)))?;
                    a.line(&format!("mad_sat {result}.{mask}, {t}.xyzw, {y}, {x}"))?;
                }
                21 => {
                    a.line(&format!("add {t}.xyzw, l(1.0), -{x}"))?;
                    a.line(&format!("mul {t}.xyzw, {t}.xyzw, {y}"))?;
                    a.line(&format!("add_sat {result}.{mask}, {t}.xyzw, {}", alpha(x)))?;
                }
                op::DOT_3 => {
                    let (u, v) = (a.temporary(), a.temporary());
                    a.line(&format!("add {u}.xyzw, {x}, l(-0.5)"))?;
                    a.line(&format!("add {v}.xyzw, {y}, l(-0.5)"))?;
                    a.line(&format!("dp3 {t}.xyzw, {u}.xyzx, {v}.xyzx"))?;
                    a.line(&format!("mul_sat {result}.{mask}, {t}.xyzw, l(4.0)"))?;
                }
                25 => a.line(&format!("mad_sat {result}.{mask}, {x}, {y}, {z}"))?,
                26 => {
                    a.line(&format!("add {t}.xyzw, {x}, -{y}"))?;
                    a.line(&format!("mad_sat {result}.{mask}, {t}.xyzw, {z}, {y}"))?;
                }
                other => return Err(format!("the operation {other} of a texture stage")),
            }
        }
        a.line(&format!("mov {}.xyzw, {result}.xyzw", if stage.to_temporary { &temporary } else { &current }))?;
    }
    if key.base.adds_specular {
        a.line(&format!("add_sat {current}.xyz, {current}.xyzx, {specular}.xyzx"))?;
    }
    finish_pixel(a, &current, &key.base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::msl::{translate, Role};

    fn check(shader: Shader) -> String {
        let text = translate(&shader, Role::Usual, 0).unwrap().source;
        if crate::metal::device().is_some() {
            crate::metal::compile(&text, crate::msl::ENTRY).unwrap_or_else(|e| panic!("{e}\n{text}"));
        }
        text
    }
    #[test]
    fn all_operations_compile() {
        for op in (1..=26).filter(|op| !matches!(op, 22 | 23)) {
            let stage = Combine { color: [op, 2, 0x11, 0x23], alpha: [op.min(21), 2, 1, 3], has_texture: true, to_temporary: false };
            let bump = Combine { color: [23, 2, 1, 1], alpha: [1, 2, 1, 1], ..stage };
            let base = PixelKey { alpha_test: 5, fog: Fog::Exp2(false), adds_specular: true, ..PixelKey::default() };
            check(pixel(&FixedPixel { base, keys: [ColorKey::Opaque; 8], stages: vec![bump, stage] }).unwrap());
        }
    }
    #[test]
    fn lights_and_coordinates_compile() {
        let needed = (0..8).map(|i| (usage::TEXCOORD, i)).chain([(usage::COLOR, 0), (usage::FOG, 0)]).collect();
        let mut key = FixedVertex {
            base: VertexKey { needed, planes: 0b10011, ..VertexKey::default() },
            has_normal: true, has_color: [true; 2], is_lit: true, lights: [1, 2, 3, 0, 1, 2, 3, 1], normalizes: true,
            has_near_viewer: true, has_specular: true, sources: [1, 0, 2, 0], coordinates: [1, 2, 3, 4, 0, 0, 0, 0],
            fog: Fog::Linear(false), has_range_fog: true, ..FixedVertex::default()
        };
        for (i, stage) in key.stages.iter_mut().enumerate() {
            *stage = Coordinates { from: i as u8 % 5, set: i as u8 % 5, transformed: i as u8 % 5, is_projected: i % 2 == 0 };
        }
        check(vertex(&key).unwrap());
        key = FixedVertex { weights: 2, is_blended: true, has_indices: true, scales_points: true, ..key };
        (key.base.is_points, key.base.has_sprites) = (true, true);
        check(vertex(&key).unwrap());
        check(vertex(&FixedVertex { is_on_screen: true, ..FixedVertex::default() }).unwrap());
    }
}
