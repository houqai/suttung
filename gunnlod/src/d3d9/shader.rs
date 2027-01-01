//! Translates shaders of the models 1 to 3 to instructions of model 4.
//!
//! The code is a list of 32-bit tokens. Registers have a kind and a number, and in contrast to later models constants
//! are registers, colours are limited to 0..1, and dividing by zero gives a large number instead of infinity.
use super::asm::{Assembler, Result, Shape, CENTROID, FLAT, LINEAR};
use crate::dxbc::{system, Component, Shader, Stage};
use std::collections::BTreeMap;

/// What a value between the stages means, and its number: the usage of D3DDECLUSAGE.
pub type Usage = (u32, u32);
pub mod usage {
    pub const POSITION: u32 = 0;
    pub const BLEND_WEIGHT: u32 = 1;
    pub const BLEND_INDICES: u32 = 2;
    pub const NORMAL: u32 = 3;
    pub const POINT_SIZE: u32 = 4;
    pub const TEXCOORD: u32 = 5;
    pub const POSITION_T: u32 = 9;
    pub const COLOR: u32 = 10;
    pub const FOG: u32 = 11;
}
/// The name of a usage in signatures.
pub fn usage_name(usage: u32) -> &'static str {
    const NAMES: [&str; 14] = [
        "POSITION", "BLENDWEIGHT", "BLENDINDICES", "NORMAL", "PSIZE", "TEXCOORD", "TANGENT", "BINORMAL", "TESSFACTOR",
        "POSITIONT", "COLOR", "FOG", "DEPTH", "SAMPLE",
    ];
    NAMES.get(usage as usize).copied().unwrap_or("OTHER")
}

/// Constant buffers. The first one has the constants of the program.
pub const FLOATS: u32 = 0;
/// What the device adds, see `VertexState` and `PixelState`.
pub const STATE: u32 = 1;
/// 16 times four whole numbers, and then 16 truth values, four in each register.
pub const INTEGERS: u32 = 2;
pub const BOOLS: u32 = 16;

/// What else decides about the code of a vertex shader.
#[derive(Clone, PartialEq, Eq, Hash, Default, Debug)]
pub struct VertexKey {
    /// Inputs whose data are whole numbers, as bits, which the shader wants as others. First without a sign, then with.
    pub whole: [u32; 2],
    /// What the pixel shader reads.
    pub needed: Vec<Usage>,
    /// The planes that cut off parts, as bits.
    pub planes: u8,
    /// Each vertex becomes a square, whose corners are the four vertices of an instance.
    pub is_points: bool,
    /// Texture coordinates go from 0 to 1 across such a square.
    pub has_sprites: bool,
}
#[derive(Clone, PartialEq, Eq, Hash, Default, Debug)]
pub struct PixelKey {
    /// For samplers that the shader does not declare, and always for models before 2.
    pub shapes: [u8; 16],
    /// Samplers whose depth textures compare, as bits.
    pub shadows: u16,
    /// Texture coordinates that are divided by their last component before model 2, as bits.
    pub projected: u8,
    /// The comparison of the alpha test, from 1 to 8. 8 always passes.
    pub alpha_test: u8,
    pub fog: Fog,
    /// The second colour is added at the end. Only without a shader of the program.
    pub adds_specular: bool,
    /// All of a triangle has the colours of its first corner.
    pub is_flat: bool,
}
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub enum Fog {
    #[default]
    None,
    /// The vertex shader has calculated how much can be seen.
    Vertex,
    /// From the distance: linear, exponential, or exponential of the square. `true` takes the depth for it.
    Linear(bool),
    Exp(bool),
    Exp2(bool),
}
pub fn shape_from(number: u8) -> Shape {
    match number {
        1 => Shape::Volume,
        2 => Shape::Cube,
        _ => Shape::Flat,
    }
}

// Kinds of registers.
const TEMP: u32 = 0;
const INPUT: u32 = 1;
const CONSTANT: u32 = 2;
/// The address register of vertex shaders, or a texture register of pixel shaders.
const ADDRESS: u32 = 3;
const RASTER_OUT: u32 = 4;
const COLOR_OUT_OLD: u32 = 5;
const TEXCOORD_OUT: u32 = 6;
const INTEGER: u32 = 7;
const COLOR_OUT: u32 = 8;
const DEPTH_OUT: u32 = 9;
const SAMPLER: u32 = 10;
const CONSTANT2: u32 = 11;
const CONSTANT4: u32 = 13;
const BOOL: u32 = 14;
const LOOP: u32 = 15;
const MISC: u32 = 17;
const LABEL: u32 = 18;
const PREDICATE: u32 = 19;

// Our registers behind the 32 temporary ones of the program.
const ADDRESSES: &str = "r32";
const LOOP_COUNTER: &str = "r33";
const PREDICATES: &str = "r34";
const TEXTURES: u32 = 35;
const COLORS: u32 = 43;
const POSITION: &str = "r47";
const OWN: u32 = 48;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Parameter {
    token: u32,
    /// The register that is added to the number.
    relative: Option<u32>,
}
impl Parameter {
    fn number(self) -> u32 {
        self.token & 0x7ff
    }
    fn kind(self) -> u32 {
        self.token >> 28 & 7 | self.token >> 8 & 0x18
    }
    fn mask(self) -> u8 {
        (self.token >> 16 & 15) as u8
    }
}
#[derive(Clone, Debug)]
struct Instruction {
    op: u32,
    token: u32,
    parameters: Vec<Parameter>,
    /// The tokens as they are, for declarations and definitions.
    raw: Vec<u32>,
}
impl Instruction {
    const PREDICATED: u32 = 1 << 28;
    /// It runs together with the one before it.
    const TOGETHER: u32 = 1 << 30;
}

pub struct Program {
    pub is_pixel: bool,
    /// Such as 0x300.
    pub version: u32,
    code: Vec<Instruction>,
    pub defined: BTreeMap<u32, [f32; 4]>,
    defined_integers: BTreeMap<u32, [i32; 4]>,
    defined_bools: BTreeMap<u32, bool>,
    /// Inputs and outputs that are declared: kind, register, usage, mask, and whether it stays inside.
    declared: Vec<(u32, u32, Usage, u8, bool)>,
    /// How many constants it may read.
    pub constants: usize,
    /// Whether constants are read whose number is calculated.
    pub has_relative: bool,
    /// Samplers that are used, and their shapes if the shader tells them.
    pub samplers: BTreeMap<u32, Option<Shape>>,
    words: Vec<u32>,
}
mod op {
    pub const NOP: u32 = 0;
    pub const CALL: u32 = 25;
    pub const CALL_IF: u32 = 26;
    pub const RET: u32 = 28;
    pub const LABEL: u32 = 30;
    pub const DECLARE: u32 = 31;
    pub const DEFINE_BOOL: u32 = 47;
    pub const DEFINE_INTEGER: u32 = 48;
    pub const TEX: u32 = 66;
    pub const TEXLDD: u32 = 93;
    pub const TEXLDL: u32 = 95;
    pub const DEFINE: u32 = 81;
    pub const COMMENT: u32 = 0xfffe;
    pub const END: u32 = 0xffff;
}

impl Program {
    /// How many tokens there are, with the one that marks the end.
    pub unsafe fn length(code: *const u32) -> Option<usize> {
        const MOST: usize = 1 << 20;
        let version = code.read_unaligned();
        if version >> 17 != 0x7fff {
            return None;
        }
        let mut at = 1;
        while at < MOST {
            let token = code.add(at).read_unaligned();
            at += 1;
            match token & 0xffff {
                op::END => return Some(at),
                op::COMMENT => at += (token >> 16 & 0x7fff) as usize,
                _ if version & 0xff00 >= 0x200 => at += (token >> 24 & 15) as usize,
                op::DEFINE => at += 5,
                _ => while code.add(at).read_unaligned() >> 31 != 0 { at += 1 },
            }
        }
        None
    }
    pub fn words(&self) -> &[u32] {
        &self.words
    }
    pub fn parse(words: &[u32]) -> Result<Program> {
        let version = *words.first().ok_or("an empty shader")?;
        let mut p = Program {
            is_pixel: version >> 16 == 0xffff, version: version & 0xffff, code: Vec::new(), defined: BTreeMap::new(),
            defined_integers: BTreeMap::new(), defined_bools: BTreeMap::new(), declared: Vec::new(), constants: 0, has_relative: false,
            samplers: BTreeMap::new(), words: words.to_vec(),
        };
        let is_old = p.version < 0x200;
        let mut at = 1;
        loop {
            let token = *words.get(at).ok_or("the shader is cut off")?;
            at += 1;
            let op = token & 0xffff;
            let len = match op {
                op::END => break,
                op::COMMENT => {
                    at += (token >> 16 & 0x7fff) as usize;
                    continue;
                }
                op::DEFINE if is_old => 5,
                _ if is_old => words[at..].iter().take_while(|w| **w >> 31 != 0).count(),
                _ => (token >> 24 & 15) as usize,
            };
            let raw = words.get(at..at + len).ok_or("the shader is cut off")?.to_vec();
            at += len;
            p.add(Instruction { op, token, parameters: Vec::new(), raw })?;
        }
        Ok(p)
    }
    fn add(&mut self, mut i: Instruction) -> Result {
        const RELATIVE: u32 = 1 << 13;
        let cut_off = "a declaration is cut off";
        match i.op {
            op::NOP => return Ok(()),
            op::DEFINE | op::DEFINE_INTEGER => {
                let [to, a, b, c, d] = i.raw[..] else { return Err(cut_off.into()) };
                if i.op == op::DEFINE {
                    self.defined.insert(constant_number(Parameter { token: to, relative: None }), [a, b, c, d].map(f32::from_bits));
                } else {
                    self.defined_integers.insert(to & 0x7ff, [a, b, c, d].map(|n| n as i32));
                }
                return Ok(());
            }
            op::DEFINE_BOOL => {
                let [to, value] = i.raw[..] else { return Err(cut_off.into()) };
                self.defined_bools.insert(to & 0x7ff, value != 0);
                return Ok(());
            }
            op::DECLARE => {
                let [what, register] = i.raw[..] else { return Err(cut_off.into()) };
                let p = Parameter { token: register, relative: None };
                if p.kind() == SAMPLER {
                    let shape = match what >> 27 & 15 {
                        3 => Shape::Cube,
                        4 => Shape::Volume,
                        _ => Shape::Flat,
                    };
                    self.samplers.insert(p.number(), Some(shape));
                } else {
                    const CENTROID: u32 = 1 << 22;
                    let usage = (what & 31, what >> 16 & 15);
                    self.declared.push((p.kind(), p.number(), usage, p.mask(), register & CENTROID != 0));
                }
                return Ok(());
            }
            _ => {}
        }
        let mut words = i.raw.iter().copied();
        while let Some(token) = words.next() {
            let relative = match token & RELATIVE != 0 {
                // Before model 2 there is only one address register.
                true if self.version < 0x200 => Some(ADDRESS << 28 | 0x8000_0000),
                true => Some(words.next().ok_or(cut_off)?),
                false => None,
            };
            self.has_relative |= relative.is_some();
            let p = Parameter { token, relative };
            if matches!(p.kind(), CONSTANT | CONSTANT2..=CONSTANT4) {
                // A matrix takes up to four.
                self.constants = self.constants.max(constant_number(p) as usize + 4).min(256);
            }
            i.parameters.push(Parameter { token, relative });
        }
        // Textures before model 2 have the number of a register.
        if self.is_pixel {
            let first = i.parameters.first().map_or(0, |p| p.number());
            match i.op {
                op::TEX | op::TEXLDD | op::TEXLDL if self.version >= 0x200 => {
                    let n = i.parameters.get(2).ok_or(cut_off)?.number();
                    self.samplers.entry(n).or_insert(None);
                }
                66..=70 | 72 | 74 | 76 | 77 | 82 | 83 if self.version < 0x200 => _ = self.samplers.entry(first).or_insert(None),
                _ => {}
            }
        } else if i.op == op::TEXLDL {
            self.samplers.entry(i.parameters.get(2).ok_or(cut_off)?.number()).or_insert(None);
        }
        self.code.push(i);
        Ok(())
    }
    /// Registers of Direct3D 8 have fixed meanings, and the code does not tell which ones it reads.
    pub fn declare_inputs(&mut self, inputs: &[(u32, Usage)]) {
        self.declared.retain(|d| d.0 != INPUT);
        self.declared.extend(inputs.iter().map(|(register, usage)| (INPUT, *register, *usage, 15, false)));
    }
    /// The registers that come in, as the code uses them.
    pub fn used_inputs(&self) -> Vec<u32> {
        let parameters = self.code.iter().flat_map(|i| &i.parameters);
        let mut list: Vec<u32> = parameters.filter(|p| p.kind() == INPUT).map(|p| p.number()).collect();
        list.sort_unstable();
        list.dedup();
        list
    }
    /// What a vertex shader reads, by register.
    pub fn vertex_inputs(&self) -> Vec<(u32, Usage)> {
        let inputs = self.declared.iter().filter(|(kind, ..)| *kind == INPUT);
        inputs.map(|(_, register, usage, ..)| (*register, *usage)).collect()
    }
    /// What a pixel shader reads from the stage before it. Older models read fixed ones.
    pub fn pixel_inputs(&self) -> Vec<Usage> {
        if self.version >= 0x300 {
            return self.declared.iter().filter(|(kind, ..)| *kind == INPUT).map(|d| d.2).collect();
        }
        let mut list: Vec<Usage> = Vec::new();
        for i in &self.code {
            for p in &i.parameters {
                let usage = match p.kind() {
                    INPUT => (usage::COLOR, p.number()),
                    ADDRESS => (usage::TEXCOORD, p.number()),
                    _ => continue,
                };
                if !list.contains(&usage) {
                    list.push(usage);
                }
            }
        }
        list
    }
}
/// Constants from 2048 on have kinds of their own.
fn constant_number(p: Parameter) -> u32 {
    p.number() + if (CONSTANT2..=CONSTANT4).contains(&p.kind()) { (p.kind() - CONSTANT2 + 1) * 2048 } else { 0 }
}

/// A source that is ready to be printed.
#[derive(Clone, Debug)]
struct Source {
    base: std::result::Result<String, [f32; 4]>,
    swizzle: [u8; 4],
    negate: bool,
    absolute: bool,
}
impl Source {
    fn register(name: &str) -> Source {
        Source { base: Ok(name.into()), swizzle: [0, 1, 2, 3], negate: false, absolute: false }
    }
    /// The components with these places in the swizzle.
    fn pick(&self, places: &[usize]) -> String {
        let from = places.iter().map(|i| self.swizzle[*i] as usize);
        match &self.base {
            Ok(name) => {
                let letters: String = from.map(|c| ['x', 'y', 'z', 'w'][c]).collect();
                let sign = if self.negate { "-" } else { "" };
                if self.absolute { format!("{sign}|{name}|.{letters}") } else { format!("{sign}{name}.{letters}") }
            }
            Err(numbers) => {
                let value = |n: f32| {
                    let n = if self.absolute { n.abs() } else { n };
                    format!("{:?}", if self.negate { -n } else { n })
                };
                format!("l({})", from.map(|c| value(numbers[c])).collect::<Vec<_>>().join(", "))
            }
        }
    }
    fn all(&self) -> String {
        self.pick(&[0, 1, 2, 3])
    }
    fn one(&self, place: usize) -> String {
        self.pick(&[place; 4])
    }
    fn negated(mut self) -> Source {
        self.negate = !self.negate;
        self
    }
}
#[derive(Clone, Debug)]
struct Target {
    register: String,
    mask: u8,
    saturates: bool,
    /// The result is multiplied by two to the power of this.
    shift: i32,
}
fn letters(mask: u8) -> String {
    ['x', 'y', 'z', 'w'].iter().enumerate().filter(|(i, _)| mask >> i & 1 != 0).map(|(_, c)| *c).collect()
}

struct Translator<'a> {
    p: &'a Program,
    a: Assembler,
    scratch: Vec<String>,
    used: usize,
    /// Results of an instruction whose neighbour still has to see the old values.
    pending: Option<Vec<(String, u8, String)>>,
    predicate: Option<(String, bool)>,
    /// The counters of `rep` and `loop` around the current place, and whether they have an address too.
    loops: Vec<(String, Option<(String, String)>)>,
    /// Texture coordinates of pixel shaders, colours and declared inputs, by kind and register.
    names: BTreeMap<(u32, u32), String>,
    pixel: PixelKey,
    /// Registers that hold more than one output, and the other outputs.
    pending_copies: Vec<(String, String)>,
    /// The colours that were written, as bits.
    colors: u32,
    /// The rows of `texm3x…` that were calculated so far.
    rows: usize,
}

pub fn vertex(p: &Program, key: &VertexKey) -> Result<Shader> {
    let mut t = Translator::new(p, Stage::Vertex, PixelKey::default());
    t.a.constants(FLOATS);
    t.a.constants(STATE);
    for (kind, register, (usage, index), _, _) in &p.declared {
        if *kind != INPUT {
            continue;
        }
        let bit = 1u32 << register;
        let component = match key.whole {
            [unsigned, _] if unsigned & bit != 0 => Component::Uint,
            [_, signed] if signed & bit != 0 => Component::Int,
            _ => Component::Float,
        };
        let mut name = t.a.input(usage_name(*usage), *index, component);
        if component != Component::Float {
            let to = t.a.temporary();
            let how = if component == Component::Uint { "utof" } else { "itof" };
            t.a.line(&format!("{how} {to}.xyzw, {name}.xyzw"))?;
            name = to;
        }
        t.names.insert((INPUT, *register), name);
    }
    // Outputs of model 3 have any meaning, those of older ones have fixed registers.
    let mut position = POSITION.to_string();
    let mut given: Vec<Usage> = Vec::new();
    let mut size = None;
    if p.version >= 0x300 {
        for (kind, register, usage, ..) in &p.declared {
            if *kind != TEXCOORD_OUT {
                continue;
            }
            given.push(*usage);
            let name = match *usage {
                (usage::POSITION, 0) => t.a.temporary(),
                (usage::POINT_SIZE, _) => {
                    let name = t.a.temporary();
                    t.a.line(&format!("mov {name}.xyzw, cb{STATE}[7].xxxx"))?;
                    size = Some(name.clone());
                    name
                }
                (usage, index) => link(&mut t.a, usage, index),
            };
            // Two usages may share a register. Then both get all that is written.
            let register = t.names.entry((TEXCOORD_OUT, *register)).or_insert(name.clone()).clone();
            if *usage == (usage::POSITION, 0) {
                position = register;
            } else if register != name {
                t.pending_copies.push((register, name));
            }
        }
    } else {
        for index in 0..2 {
            let name = link(&mut t.a, usage::COLOR, index);
            t.a.line(&format!("mov {name}.xyzw, l({:?})", if index == 0 { 1.0 } else { 0.0 }))?;
            t.names.insert((COLOR_OUT_OLD, index), name);
            given.push((usage::COLOR, index));
        }
        for index in 0..8 {
            let name = link(&mut t.a, usage::TEXCOORD, index);
            t.names.insert((TEXCOORD_OUT, index), name);
            given.push((usage::TEXCOORD, index));
        }
        let fog = link(&mut t.a, usage::FOG, 0);
        t.a.line(&format!("mov {fog}.xyzw, l(1.0)"))?;
        t.names.insert((RASTER_OUT, 1), fog);
        given.push((usage::FOG, 0));
        let size = t.a.temporary();
        t.a.line(&format!("mov {size}.xyzw, cb{STATE}[7].xxxx"))?;
        t.names.insert((RASTER_OUT, 2), size);
    }
    t.names.insert((RASTER_OUT, 0), position.clone());
    t.a.line(&format!("mov {position}.xyzw, l(0.0, 0.0, 0.0, 1.0)"))?;
    t.body()?;
    let copies = std::mem::take(&mut t.pending_copies);
    for (from, to) in copies {
        t.a.line(&format!("mov {to}.xyzw, {from}.xyzw"))?;
    }
    if p.version < 0x300 {
        for index in 0..2 {
            let name = t.names[&(COLOR_OUT_OLD, index)].clone();
            t.a.line(&format!("mov_sat {name}.xyzw, {name}.xyzw"))?;
        }
    }
    let size = if !key.is_points {
        None
    } else if p.version >= 0x300 {
        size
    } else {
        t.names.get(&(RASTER_OUT, 2)).cloned()
    };
    finish_vertex(t.a, &position, &given, size, key)
}
/// The register that hands a value to the pixel shader.
pub fn link(a: &mut Assembler, usage: u32, index: u32) -> String {
    a.output(usage_name(usage), index)
}
/// Adds the outputs that the pixel shader misses, and the position. `size` is the register with the size of a point.
pub fn finish_vertex(
    mut a: Assembler, position: &str, given: &[Usage], size: Option<String>, key: &VertexKey,
) -> Result<Shader> {
    for usage in key.needed.iter().filter(|u| !given.contains(u)) {
        let name = link(&mut a, usage.0, usage.1);
        let is_one = matches!(*usage, (usage::COLOR, 0) | (usage::FOG, 0));
        a.line(&format!("mov {name}.xyzw, l({:?})", if is_one { 1.0 } else { 0.0 }))?;
    }
    for (n, plane) in (0..6).filter(|i| key.planes >> i & 1 != 0).enumerate() {
        // Four distances fit into a register.
        let mask = if key.planes.count_ones() as usize > n / 4 * 4 + 3 { 15 } else { (1 << (key.planes.count_ones() % 4)) - 1 };
        let out = a.output_to("SV_CLIPDISTANCE", n as u32 / 4, system::CLIP_DISTANCE, mask);
        a.line(&format!("dp4 {out}.{}, {position}.xyzw, cb{STATE}[{}].xyzw", letters(1 << (n % 4)), plane + 1))?;
    }
    if key.is_points {
        let number = a.input_from("SV_VERTEXID", 0, system::VERTEX_ID, Component::Uint, LINEAR);
        let (corner, t) = (a.temporary(), a.temporary());
        let size = size.unwrap_or_else(|| format!("cb{STATE}[7]"));
        a.lines(&format!("
            and {corner}.xy, {number}.xxxx, l(1i, 2i)
            utof {corner}.xy, {corner}.xyxx
            mul {corner}.y, {corner}.y, l(0.5)
            max {t}.x, {size}.x, cb{STATE}[7].y
            min {t}.x, {t}.x, cb{STATE}[7].z
            add {t}.yz, {corner}.xxyy, l(-0.5)
            mul {t}.yz, {t}.yyzz, {t}.xxxx
            mul {t}.yz, {t}.yyzz, cb{STATE}[0].zzww
            mad {position}.xy, {t}.yzyy, {position}.wwww, {position}.xyxx"))?;
        if key.has_sprites {
            for (usage, index) in key.needed.iter().chain(given).filter(|u| u.0 == usage::TEXCOORD) {
                let out = link(&mut a, *usage, *index);
                a.line(&format!("mov {out}.xy, {corner}.xyxx"))?;
                a.line(&format!("mov {out}.zw, l(0.0, 0.0, 0.0, 1.0)"))?;
            }
        }
    }
    // Pixels have their centres at whole numbers in Direct3D 9, half a pixel away from where they are now.
    let out = a.output("SV_POSITION", 0);
    a.line(&format!("mad {out}.xy, {position}.wwww, cb{STATE}[0].xyxx, {position}.xyxx"))?;
    a.line(&format!("mov {out}.zw, {position}.xyzw"))?;
    a.finish()
}

pub fn pixel(p: &Program, key: &PixelKey) -> Result<Shader> {
    let mut t = Translator::new(p, Stage::Pixel, key.clone());
    t.a.constants(FLOATS);
    t.a.constants(STATE);
    if p.version >= 0x300 {
        for (kind, register, (usage, index), _, centroid) in &p.declared {
            if *kind != INPUT {
                continue;
            }
            let how = match *usage {
                usage::COLOR if key.is_flat => FLAT,
                _ if *centroid => CENTROID,
                _ => LINEAR,
            };
            let name = t.a.input_from(usage_name(*usage), *index, 0, Component::Float, how);
            if let Some(first) = t.names.get(&(INPUT, *register)).cloned() {
                // Two usages share a register, each with components of its own.
                let mine = p.declared.iter().find(|d| d.0 == INPUT && d.1 == *register && d.2 == (*usage, *index)).map_or(15, |d| d.3);
                let both = t.a.temporary();
                t.a.line(&format!("mov {both}.xyzw, {first}.xyzw"))?;
                t.a.line(&format!("mov {both}.{}, {name}.xyzw", letters(mine)))?;
                t.names.insert((INPUT, *register), both);
            } else {
                t.names.insert((INPUT, *register), name);
            }
        }
    } else {
        for (usage, index) in p.pixel_inputs() {
            let centroid = p.declared.iter().any(|d| d.4 && d.0 == ADDRESS && d.1 == index && usage == usage::TEXCOORD);
            let how = match usage {
                usage::COLOR if key.is_flat => FLAT,
                _ if centroid => CENTROID,
                _ => LINEAR,
            };
            let name = t.a.input_from(usage_name(usage), index, 0, Component::Float, how);
            t.names.insert((if usage == usage::COLOR { INPUT } else { ADDRESS }, index), name);
        }
    }
    t.colors = if p.version < 0x200 { 1 } else { 0 };
    t.body()?;
    let first = if p.version < 0x200 { "r0".to_string() } else { format!("r{COLORS}") };
    let mut a = t.a;
    for n in 1..4 {
        if t.colors >> n & 1 != 0 {
            let out = a.output("SV_TARGET", n);
            a.line(&format!("mov {out}.xyzw, r{}.xyzw", COLORS + n))?;
        }
    }
    // Pixel shaders of model 3 have to calculate fog themselves.
    let fog = if p.version >= 0x300 { Fog::None } else { key.fog };
    finish_pixel(a, &first, &PixelKey { fog, ..key.clone() })
}
/// Writes how much can be seen through the fog to the first component of `t`.
/// The constants are the start, the end, 1 / (end - start) and the density.
pub fn fog_factor(a: &mut Assembler, kind: Fog, t: &str, distance: &str, constants: &str) -> Result {
    if let Fog::Linear(_) = kind {
        a.line(&format!("add {t}.x, {constants}.y, -{distance}"))?;
        return a.line(&format!("mul_sat {t}.x, {t}.x, {constants}.z"));
    }
    a.line(&format!("mul {t}.x, {distance}, {constants}.w"))?;
    if let Fog::Exp2(_) = kind {
        a.line(&format!("mul {t}.x, {t}.x, {t}.x"))?;
    }
    a.line(&format!("mul {t}.x, {t}.x, l(-1.442695)"))?; // to the base of 2
    a.line(&format!("exp_sat {t}.x, {t}.x"))
}
/// Tests the alpha, adds fog, and hands out the first colour.
pub fn finish_pixel(mut a: Assembler, color: &str, key: &PixelKey) -> Result<Shader> {
    // Never, less, equal, less or equal, greater, not equal, greater or equal, always.
    let reference = format!("cb{STATE}[2].x");
    let t = a.temporary();
    // Each tells when a pixel goes away.
    let fails = match key.alpha_test {
        1 => Some(("mov", "l(-1i)".to_string(), String::new(), true)),
        2 => Some(("lt", format!("{color}.w"), reference, false)),
        3 => Some(("eq", format!("{color}.w"), reference, false)),
        4 => Some(("ge", reference, format!("{color}.w"), false)),
        5 => Some(("lt", reference, format!("{color}.w"), false)),
        6 => Some(("ne", format!("{color}.w"), reference, false)),
        7 => Some(("ge", format!("{color}.w"), reference, false)),
        _ => None,
    };
    if let Some((op, left, right, when)) = fails {
        let right = if right.is_empty() { right } else { format!(", {right}") };
        a.line(&format!("{op} {t}.x, {left}{right}"))?;
        a.line(&format!("discard_{} {t}.x", if when { "nz" } else { "z" }))?;
    }
    if key.fog != Fog::None {
        let params = format!("cb{STATE}[1]");
        let distance = |a: &mut Assembler, by_depth: bool| {
            let place = a.input_from("SV_POSITION", 0, system::POSITION, Component::Float, LINEAR);
            format!("{place}.{}", if by_depth { "z" } else { "w" })
        };
        match key.fog {
            Fog::None | Fog::Vertex => {
                let fog = a.input(usage_name(usage::FOG), 0, Component::Float);
                a.line(&format!("mov_sat {t}.x, {fog}.x"))?;
            }
            Fog::Linear(by_depth) | Fog::Exp(by_depth) | Fog::Exp2(by_depth) => {
                let d = distance(&mut a, by_depth);
                fog_factor(&mut a, key.fog, &t, &d, &params)?;
            }
        }
        a.line(&format!("add {t}.yzw, {color}.xxyz, -cb{STATE}[0].xxyz"))?;
        a.line(&format!("mad {t}.yzw, {t}.yyzw, {t}.xxxx, cb{STATE}[0].xxyz"))?;
        a.line(&format!("mov {color}.xyz, {t}.yzww"))?;
    }
    let out = a.output("SV_TARGET", 0);
    a.line(&format!("mov {out}.xyzw, {color}.xyzw"))?;
    a.finish()
}

impl<'a> Translator<'a> {
    fn new(p: &'a Program, stage: Stage, pixel: PixelKey) -> Translator<'a> {
        Translator {
            p, a: Assembler::new(stage, OWN), scratch: Vec::new(), used: 0, pending: None, predicate: None, loops: Vec::new(),
            names: BTreeMap::new(), pixel, pending_copies: Vec::new(), colors: 0, rows: 0,
        }
    }
    /// A register that is only needed for the current instruction.
    fn temporary(&mut self) -> String {
        if self.used == self.scratch.len() {
            let name = self.a.temporary();
            self.scratch.push(name);
        }
        self.used += 1;
        self.scratch[self.used - 1].clone()
    }
    fn line(&mut self, text: String) -> Result {
        self.a.line(&text)
    }

    // --- Registers ---

    /// An index that is added to the number of a constant.
    fn relative(&mut self, token: u32) -> Result<String> {
        let p = Parameter { token, relative: None };
        let component = ['x', 'y', 'z', 'w'][(token >> 16 & 3) as usize];
        match p.kind() {
            ADDRESS => Ok(format!("{ADDRESSES}.{component}")),
            LOOP => Ok(format!("{LOOP_COUNTER}.x")),
            other => Err(format!("an address in a register of the kind {other}")),
        }
    }
    fn constant(&mut self, p: Parameter, more: u32) -> Result<Source> {
        let number = constant_number(p) + more;
        if let Some(relative) = p.relative {
            let index = self.relative(relative)?;
            return Ok(Source::register(&format!("cb{FLOATS}[{index} + {number}]")));
        }
        match self.p.defined.get(&number) {
            Some(value) => Ok(Source { base: Err(*value), ..Source::register("") }),
            None => Ok(Source::register(&format!("cb{FLOATS}[{number}]"))),
        }
    }
    /// The register of a source, without the changes that the instruction asks for.
    fn register(&mut self, p: Parameter, more: u32) -> Result<Source> {
        let n = p.number() + more;
        let name = match p.kind() {
            TEMP => format!("r{n}"),
            CONSTANT | CONSTANT2..=CONSTANT4 => return self.constant(p, more),
            INPUT if p.relative.is_some() => return Err("inputs whose number is calculated are not supported".into()),
            ADDRESS if self.p.is_pixel && self.p.version < 0x104 => format!("r{}", TEXTURES + n),
            ADDRESS if !self.p.is_pixel => ADDRESSES.into(),
            INTEGER => {
                self.a.constants(INTEGERS);
                format!("cb{INTEGERS}[{n}]")
            }
            LOOP => LOOP_COUNTER.into(),
            PREDICATE => PREDICATES.into(),
            MISC if n == 0 => {
                // The position counts whole numbers at the centres of pixels.
                let place = self.a.input_from("SV_POSITION", 0, system::POSITION, Component::Float, LINEAR);
                let t = self.temporary();
                self.line(format!("add {t}.xyzw, {place}.xyzw, l(-0.5, -0.5, 0.0, 0.0)"))?;
                t
            }
            MISC => {
                let front = self.a.input_from("SV_ISFRONTFACE", 0, system::IS_FRONT_FACE, Component::Uint, LINEAR);
                let t = self.temporary();
                self.line(format!("movc {t}.xyzw, {front}.xxxx, l(1.0), l(-1.0)"))?;
                t
            }
            kind => match self.names.get(&(kind, n)) {
                Some(name) => name.clone(),
                None => return Err(format!("a register of the kind {kind} with the number {n}")),
            },
        };
        Ok(Source::register(&name))
    }
    fn source(&mut self, i: &Instruction, n: usize) -> Result<Source> {
        self.source_row(i, n, 0)
    }
    /// A source with what the instruction does to it. `more` is added to its number, for matrices.
    fn source_row(&mut self, i: &Instruction, n: usize, more: u32) -> Result<Source> {
        let p = *i.parameters.get(n).ok_or("too few operands")?;
        let mut s = self.register(p, more)?;
        s.swizzle = [16, 18, 20, 22].map(|shift| (p.token >> shift & 3) as u8);
        let modifier = p.token >> 24 & 15;
        // Those that calculate get a register of their own.
        let calculated = match modifier {
            2 | 3 => Some("l(1.0), l(-0.5)"),
            4 | 5 => Some("l(2.0), l(-1.0)"),
            6 => Some("l(-1.0), l(1.0)"),
            7 | 8 => Some("l(2.0), l(0.0)"),
            _ => None,
        };
        if let Some(numbers) = calculated {
            let t = self.temporary();
            self.line(format!("mad {t}.xyzw, {}, {numbers}", s.all()))?;
            s = Source::register(&t);
        }
        match modifier {
            0 | 2 | 4 | 6 | 7 => {}
            1 | 3 | 5 | 8 => s.negate = true,
            // Coordinates that are divided by their third or fourth component.
            9 | 10 => {
                let t = self.temporary();
                let by = if modifier == 9 { "z" } else { "w" };
                let base = Source { swizzle: [0, 1, 2, 3], ..s.clone() };
                let by = base.one(if by == "z" { 2 } else { 3 });
                self.line(format!("div {t}.xyzw, {}, {by}", s.all()))?;
                s = Source::register(&t);
            }
            11 => s.absolute = true,
            12 => (s.absolute, s.negate) = (true, true),
            13 => {
                let t = self.temporary();
                self.line(format!("not {t}.xyzw, {}", s.all()))?;
                s = Source::register(&t);
            }
            other => return Err(format!("a source with the modifier {other}")),
        }
        Ok(s)
    }
    fn target(&mut self, i: &Instruction) -> Result<Target> {
        let p = *i.parameters.first().ok_or("an instruction without a target")?;
        let n = p.number();
        let mut mask = p.mask();
        let register = match p.kind() {
            TEMP => format!("r{n}"),
            ADDRESS if self.p.is_pixel => format!("r{}", TEXTURES + n),
            ADDRESS => ADDRESSES.into(),
            COLOR_OUT => {
                self.colors |= 1 << n;
                format!("r{}", COLORS + n)
            }
            DEPTH_OUT => {
                mask = 1;
                self.a.output_depth()
            }
            PREDICATE => PREDICATES.into(),
            RASTER_OUT if n > 0 => {
                mask = 15; // fog and sizes of points are single numbers
                self.names.get(&(RASTER_OUT, n)).cloned().ok_or("an unknown output")?
            }
            kind => self.names.get(&(kind, n)).cloned().ok_or_else(|| format!("an output of the kind {kind}, {n}"))?,
        };
        let shift = ((p.token >> 24 & 15) as i32) << 28 >> 28;
        const SATURATE: u32 = 1 << 20;
        Ok(Target { register, mask, saturates: p.token & SATURATE != 0, shift })
    }

    // --- Results ---

    /// Carries out an instruction of model 4 whose result goes to a target.
    fn emit(&mut self, to: &Target, op: &str, sources: &[String]) -> Result {
        let mask = letters(to.mask);
        let sources = sources.join(", ");
        if self.predicate.is_none() && to.shift == 0 && self.pending.is_none() {
            let sat = if to.saturates { "_sat" } else { "" };
            return self.line(format!("{op}{sat} {}.{mask}, {sources}", to.register));
        }
        let t = self.temporary();
        self.line(format!("{op} {t}.{mask}, {sources}"))?;
        self.assign(to, &t)
    }
    /// Gives a target a value that is in a register, in the same components.
    fn assign(&mut self, to: &Target, from: &str) -> Result {
        let mask = letters(to.mask);
        let mut from = from.to_string();
        if to.shift != 0 || to.saturates {
            let t = self.temporary();
            let sat = if to.saturates { "_sat" } else { "" };
            self.line(format!("mul{sat} {t}.{mask}, {from}.xyzw, l({:?})", 2f32.powi(to.shift)))?;
            from = t;
        }
        if let Some((predicate, is_inverted)) = self.predicate.clone() {
            let t = self.temporary();
            let (yes, no) = if is_inverted { (&to.register, &from) } else { (&from, &to.register) };
            self.line(format!("movc {t}.{mask}, {predicate}, {yes}.xyzw, {no}.xyzw"))?;
            from = t;
        }
        if self.pending.is_some() {
            // The registers of this instruction are used again by the next one, so this needs one that stays.
            let kept = self.a.temporary();
            self.line(format!("mov {kept}.{mask}, {from}.xyzw"))?;
            self.pending.as_mut().unwrap().push((to.register.clone(), to.mask, kept));
            return Ok(());
        }
        self.line(format!("mov {}.{mask}, {from}.xyzw", to.register))
    }
    /// Keeps infinity out, which older graphics cards did not have.
    fn limit(&mut self, t: &str, mask: &str) -> Result {
        self.line(format!("min {t}.{mask}, {t}.xyzw, l(3.4028235e38)"))?;
        self.line(format!("max {t}.{mask}, {t}.xyzw, l(-3.4028235e38)"))
    }
    /// Carries out an instruction whose sources all have the components of the target.
    fn simple(&mut self, i: &Instruction, op: &str, count: usize) -> Result {
        let to = self.target(i)?;
        let sources = (1..=count).map(|n| Ok(self.source(i, n)?.all())).collect::<Result<Vec<_>>>()?;
        self.emit(&to, op, &sources)
    }
    fn matrix(&mut self, i: &Instruction, op: &str, rows: u32) -> Result {
        let to = self.target(i)?;
        let t = self.temporary();
        let vector = self.source(i, 1)?;
        for row in 0..rows {
            let matrix = self.source_row(i, 2, row)?;
            self.line(format!("{op} {t}.{}, {}, {}", letters(1 << row), vector.all(), matrix.all()))?;
        }
        self.assign(&Target { mask: to.mask & ((1 << rows) - 1), ..to }, &t)
    }
    fn comparison(number: u32) -> Result<(&'static str, bool)> {
        // The second value tells to exchange the sources.
        Ok(match number {
            1 => ("lt", true),
            2 => ("eq", false),
            3 => ("ge", false),
            4 => ("lt", false),
            5 => ("ne", false),
            6 => ("ge", true),
            other => return Err(format!("unknown comparison {other}")),
        })
    }
    /// Compares two sources and returns the register with the results.
    fn compare(&mut self, i: &Instruction, first: usize, mask: &str) -> Result<String> {
        let (op, is_exchanged) = Self::comparison(i.token >> 16 & 7)?;
        let (mut a, mut b) = (self.source(i, first)?, self.source(i, first + 1)?);
        if is_exchanged {
            std::mem::swap(&mut a, &mut b);
        }
        let t = self.temporary();
        self.line(format!("{op} {t}.{mask}, {}, {}", a.all(), b.all()))?;
        Ok(t)
    }
    /// A truth value: a constant or one component of the predicate, and whether it is turned around.
    fn truth(&mut self, p: Parameter) -> Result<(String, bool)> {
        const NOT: u32 = 13;
        let is_inverted = p.token >> 24 & 15 == NOT;
        let n = p.number();
        match p.kind() {
            BOOL => {
                if let Some(value) = self.p.defined_bools.get(&n) {
                    return Ok((format!("l({}i)", *value as i32), is_inverted));
                }
                self.a.constants(INTEGERS);
                let component = ['x', 'y', 'z', 'w'][n as usize % 4];
                Ok((format!("cb{INTEGERS}[{}].{component}", BOOLS + n / 4), is_inverted))
            }
            PREDICATE => Ok((format!("{PREDICATES}.{}", ['x', 'y', 'z', 'w'][(p.token >> 16 & 3) as usize]), is_inverted)),
            other => Err(format!("a condition in a register of the kind {other}")),
        }
    }

    // --- Code ---

    fn body(&mut self) -> Result {
        let end = self.p.code.iter().position(|i| matches!(i.op, op::RET | op::LABEL)).unwrap_or(self.p.code.len());
        self.run(0, end, 0)
    }
    /// The instructions of a function that is called, without the label and the end.
    fn function(&self, label: u32) -> Option<(usize, usize)> {
        let is_it = |i: &Instruction| i.op == op::LABEL && i.parameters.first().is_some_and(|p| p.number() == label);
        let start = self.p.code.iter().position(is_it)? + 1;
        let len = self.p.code[start..].iter().position(|i| i.op == op::RET)?;
        Some((start, start + len))
    }
    fn run(&mut self, start: usize, end: usize, depth: u32) -> Result {
        const DEEPEST: u32 = 8;
        if depth > DEEPEST {
            return Err("functions that call each other too often".into());
        }
        let p = self.p;
        for n in start..end {
            let i = &p.code[n];
            let is_first = p.version < 0x200 && p.code[..end].get(n + 1).is_some_and(|i| i.token & Instruction::TOGETHER != 0);
            let is_second = i.token & Instruction::TOGETHER != 0 && p.version < 0x200;
            if is_first && !is_second {
                self.pending = Some(Vec::new());
            } else if !is_second {
                self.pending = None;
            }
            // The second one of a pair writes at once. It does not read what the first one writes.
            let first = if is_second { self.pending.take() } else { None };
            self.used = 0;
            self.instruction(i, depth)?;
            for (register, mask, from) in first.into_iter().flatten() {
                self.line(format!("mov {register}.{}, {from}.xyzw", letters(mask)))?;
            }
        }
        Ok(())
    }
    fn instruction(&mut self, i: &Instruction, depth: u32) -> Result {
        let mut i = i.clone();
        self.predicate = None;
        if i.token & Instruction::PREDICATED != 0 && i.parameters.len() > 1 {
            // The predicate comes right behind the target.
            let p = i.parameters.remove(1);
            const NOT: u32 = 13;
            let swizzle: String = [16, 18, 20, 22].iter().map(|s| ['x', 'y', 'z', 'w'][(p.token >> s & 3) as usize]).collect();
            self.predicate = Some((format!("{PREDICATES}.{swizzle}"), p.token >> 24 & 15 == NOT));
        }
        let i = &i;
        match i.op {
            1 if i.parameters.first().is_some_and(|p| p.kind() == ADDRESS) && !self.p.is_pixel => {
                // Model 1 rounds down.
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                let t = self.temporary();
                self.line(format!("round_ni {t}.xyzw, {}", from.all()))?;
                self.emit(&to, "ftoi", &[format!("{t}.xyzw")])
            }
            1 => self.simple(i, "mov", 1),
            2 => self.simple(i, "add", 2),
            3 => {
                let (to, a, b) = (self.target(i)?, self.source(i, 1)?, self.source(i, 2)?);
                self.emit(&to, "add", &[a.all(), b.negated().all()])
            }
            4 => self.simple(i, "mad", 3),
            5 => self.simple(i, "mul", 2),
            6 | 7 => {
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                let t = self.temporary();
                if i.op == 6 {
                    self.line(format!("div {t}.xyzw, l(1.0), {}", from.one(0)))?;
                } else {
                    let from = Source { absolute: true, negate: false, ..from };
                    self.line(format!("rsq {t}.xyzw, {}", from.one(0)))?;
                }
                self.limit(&t, "xyzw")?;
                self.assign(&to, &t)
            }
            8 => self.simple(i, "dp3", 2),
            9 => self.simple(i, "dp4", 2),
            10 => self.simple(i, "min", 2),
            11 => self.simple(i, "max", 2),
            12 | 13 => {
                let (to, a, b) = (self.target(i)?, self.source(i, 1)?, self.source(i, 2)?);
                let t = self.temporary();
                self.line(format!("{} {t}.xyzw, {}, {}", if i.op == 12 { "lt" } else { "ge" }, a.all(), b.all()))?;
                self.emit(&to, "and", &[format!("{t}.xyzw"), format!("l({}i)", 1f32.to_bits())])
            }
            14 => {
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                self.emit(&to, "exp", &[from.one(0)])
            }
            15 => {
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                let t = self.temporary();
                self.logarithm(&t, from)?;
                self.assign(&to, &t)
            }
            16 => self.light(i),
            17 => {
                let (to, a, b) = (self.target(i)?, self.source(i, 1)?, self.source(i, 2)?);
                let t = self.temporary();
                self.line(format!("mov {t}.xyzw, l(1.0)"))?;
                self.line(format!("mul {t}.y, {}, {}", a.all(), b.all()))?;
                self.line(format!("mov {t}.z, {}", a.all()))?;
                self.line(format!("mov {t}.w, {}", b.all()))?;
                self.assign(&to, &t)
            }
            18 => {
                let (to, by, a, b) = (self.target(i)?, self.source(i, 1)?, self.source(i, 2)?, self.source(i, 3)?);
                let t = self.temporary();
                self.line(format!("add {t}.xyzw, {}, {}", a.all(), b.clone().negated().all()))?;
                self.emit(&to, "mad", &[by.all(), format!("{t}.xyzw"), b.all()])
            }
            19 => self.simple(i, "frc", 1),
            20 => self.matrix(i, "dp4", 4),
            21 => self.matrix(i, "dp4", 3),
            22 => self.matrix(i, "dp3", 4),
            23 => self.matrix(i, "dp3", 3),
            24 => self.matrix(i, "dp3", 2),
            op::CALL | op::CALL_IF => {
                let label = i.parameters.first().filter(|p| p.kind() == LABEL).ok_or("a call without a label")?.number();
                let (start, end) = self.function(label).ok_or("a function that does not exist")?;
                if i.op == op::CALL {
                    return self.run(start, end, depth + 1);
                }
                let (value, is_inverted) = self.truth(*i.parameters.get(1).ok_or("a call without a condition")?)?;
                self.line(format!("if_{} {value}", if is_inverted { "z" } else { "nz" }))?;
                self.run(start, end, depth + 1)?;
                self.line("endif".into())
            }
            27 | 38 => {
                // How often, where the address starts, and what is added to it.
                let from = *i.parameters.last().ok_or("a loop without a number")?;
                let numbers = match self.p.defined_integers.get(&from.number()) {
                    Some(n) => [0, 1, 2].map(|c| format!("l({}i)", n[c])),
                    None => {
                        self.a.constants(INTEGERS);
                        ["x", "y", "z"].map(|c| format!("cb{INTEGERS}[{}].{c}", from.number()))
                    }
                };
                let count = self.a.temporary();
                self.line(format!("mov {count}.x, {}", numbers[0]))?;
                let address = if i.op == 27 {
                    let before = self.a.temporary();
                    self.line(format!("mov {before}.x, {LOOP_COUNTER}.x"))?;
                    self.line(format!("mov {LOOP_COUNTER}.x, {}", numbers[1]))?;
                    Some((numbers[2].clone(), before))
                } else {
                    None
                };
                self.line("loop".into())?;
                let t = self.temporary();
                self.line(format!("ige {t}.x, l(0i), {count}.x"))?;
                self.line(format!("breakc_nz {t}.x"))?;
                self.loops.push((count, address));
                Ok(())
            }
            29 | 39 => {
                let (count, address) = self.loops.pop().ok_or("the end of a loop without a start")?;
                self.line(format!("iadd {count}.x, {count}.x, l(-1i)"))?;
                if let Some((step, _)) = &address {
                    self.line(format!("iadd {LOOP_COUNTER}.x, {LOOP_COUNTER}.x, {step}"))?;
                }
                self.line("endloop".into())?;
                if let Some((_, before)) = address {
                    self.line(format!("mov {LOOP_COUNTER}.x, {before}.x"))?;
                }
                Ok(())
            }
            32 => {
                let (to, a, b) = (self.target(i)?, self.source(i, 1)?, self.source(i, 2)?);
                let t = self.temporary();
                self.logarithm(&t, a)?;
                self.line(format!("mul {t}.xyzw, {t}.xyzw, {}", b.one(0)))?;
                self.emit(&to, "exp", &[format!("{t}.xyzw")])
            }
            33 => {
                let (to, a, b) = (self.target(i)?, self.source(i, 1)?, self.source(i, 2)?);
                let t = self.temporary();
                self.line(format!("mul {t}.xyz, {}, {}", a.pick(&[2, 0, 1, 1]), b.pick(&[1, 2, 0, 0])))?;
                self.line(format!("mad {t}.xyz, {}, {}, -{t}.xyzz", a.pick(&[1, 2, 0, 0]), b.pick(&[2, 0, 1, 1])))?;
                self.assign(&to, &t)
            }
            34 => {
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                let (plus, minus) = (self.temporary(), self.temporary());
                let one = format!("l({}i)", 1f32.to_bits());
                self.line(format!("lt {plus}.xyzw, l(0.0), {}", from.all()))?;
                self.line(format!("and {plus}.xyzw, {plus}.xyzw, {one}"))?;
                self.line(format!("lt {minus}.xyzw, {}, l(0.0)", from.all()))?;
                self.line(format!("and {minus}.xyzw, {minus}.xyzw, {one}"))?;
                self.emit(&to, "add", &[format!("{plus}.xyzw"), format!("-{minus}.xyzw")])
            }
            35 => {
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                self.emit(&to, "mov", &[Source { absolute: true, negate: false, ..from }.all()])
            }
            36 => {
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                let t = self.temporary();
                self.line(format!("dp3 {t}.xyzw, {}, {}", from.all(), from.all()))?;
                self.line(format!("rsq {t}.xyzw, {t}.xyzw"))?;
                self.limit(&t, "xyzw")?;
                self.emit(&to, "mul", &[from.all(), format!("{t}.xyzw")])
            }
            37 => {
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                let t = self.temporary();
                self.line(format!("sincos {t}.y, {t}.x, {}", from.one(0)))?;
                self.assign(&to, &t)
            }
            40 => {
                let (value, is_inverted) = self.truth(*i.parameters.first().ok_or("if without a condition")?)?;
                self.line(format!("if_{} {value}", if is_inverted { "z" } else { "nz" }))
            }
            41 => {
                let t = self.compare(i, 0, "x")?;
                self.line(format!("if_nz {t}.x"))
            }
            42 => self.line("else".into()),
            43 => self.line("endif".into()),
            44 => self.line("break".into()),
            45 => {
                let t = self.compare(i, 0, "x")?;
                self.line(format!("breakc_nz {t}.x"))
            }
            46 => {
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                let t = self.temporary();
                self.line(format!("round_ne {t}.xyzw, {}", from.all()))?;
                self.emit(&to, "ftoi", &[format!("{t}.xyzw")])
            }
            78 if self.p.version < 0x200 => {
                // A rough one, whose parts are of use.
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                let t = self.temporary();
                self.line(format!("round_ni {t}.x, {}", from.one(0)))?;
                self.line(format!("exp {t}.x, {t}.x"))?;
                self.line(format!("frc {t}.y, {}", from.one(0)))?;
                self.line(format!("exp {t}.z, {}", from.one(0)))?;
                self.line(format!("mov {t}.w, l(1.0)"))?;
                self.assign(&to, &t)
            }
            78 => {
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                self.emit(&to, "exp", &[from.one(0)])
            }
            79 if self.p.version < 0x200 => {
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                let t = self.temporary();
                let from = Source { absolute: true, negate: false, ..from };
                self.logarithm(&t, from.clone())?;
                self.line(format!("round_ni {t}.x, {t}.x"))?;
                self.line(format!("exp {t}.y, -{t}.x"))?;
                self.line(format!("mul {t}.y, {t}.y, {}", from.one(0)))?;
                self.line(format!("mov {t}.w, l(1.0)"))?;
                self.assign(&to, &t)
            }
            79 => {
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                let t = self.temporary();
                self.logarithm(&t, from)?;
                self.assign(&to, &t)
            }
            80 | 88 => {
                let (to, by, a, b) = (self.target(i)?, self.source(i, 1)?, self.source(i, 2)?, self.source(i, 3)?);
                let t = self.temporary();
                if i.op == 88 {
                    self.line(format!("ge {t}.xyzw, {}, l(0.0)", by.all()))?;
                } else {
                    self.line(format!("lt {t}.xyzw, l(0.5), {}", by.all()))?;
                }
                self.emit(&to, "movc", &[format!("{t}.xyzw"), a.all(), b.all()])
            }
            90 => {
                let (to, a, b, c) = (self.target(i)?, self.source(i, 1)?, self.source(i, 2)?, self.source(i, 3)?);
                let t = self.temporary();
                self.line(format!("dp2 {t}.xyzw, {}, {}", a.all(), b.all()))?;
                self.emit(&to, "add", &[format!("{t}.xyzw"), c.one(0)])
            }
            91 => self.simple(i, "deriv_x", 1),
            92 => self.simple(i, "deriv_y", 1),
            94 => {
                let to = self.target(i)?;
                let t = self.compare(i, 1, "xyzw")?;
                self.assign(&Target { saturates: false, shift: 0, ..to }, &t)
            }
            96 => {
                let (value, is_inverted) = self.truth(*i.parameters.first().ok_or("breakp without a condition")?)?;
                self.line(format!("breakc_{} {value}", if is_inverted { "z" } else { "nz" }))
            }
            0xfffd => Ok(()), // the start of the second phase of model 1.4
            _ => self.texture(i),
        }
    }
    /// The logarithm to the base of 2 of the first component, without its sign.
    fn logarithm(&mut self, t: &str, from: Source) -> Result {
        let from = Source { absolute: true, negate: false, ..from };
        self.line(format!("log {t}.xyzw, {}", from.one(0)))?;
        self.limit(t, "xyzw")
    }
    /// How much light comes directly and as a reflection: x and y are cosines, and w is a power.
    fn light(&mut self, i: &Instruction) -> Result {
        let (to, from) = (self.target(i)?, self.source(i, 1)?);
        let (t, lit) = (self.temporary(), self.temporary());
        self.line(format!("max {t}.xyz, {}, l(0.0)", from.pick(&[0, 1, 1, 1])))?;
        self.line(format!("min {t}.w, {}, l(127.99609)", from.one(3)))?;
        self.line(format!("max {t}.w, {t}.w, l(-127.99609)"))?;
        self.line(format!("log {t}.z, {t}.y"))?;
        self.line(format!("max {t}.z, {t}.z, l(-3.4028235e38)"))?;
        self.line(format!("mul {t}.z, {t}.z, {t}.w"))?;
        self.line(format!("exp {t}.z, {t}.z"))?;
        self.line(format!("lt {lit}.xy, l(0.0), {}", from.pick(&[0, 1, 1, 1])))?;
        self.line(format!("and {lit}.x, {lit}.x, {lit}.y"))?;
        self.line(format!("movc {t}.z, {lit}.x, {t}.z, l(0.0)"))?;
        self.line(format!("mov {t}.y, {t}.x"))?;
        self.line(format!("mov {t}.xw, l(1.0)"))?;
        self.assign(&to, &t)
    }

    // --- Textures ---

    fn shape(&self, sampler: u32) -> Shape {
        match self.p.samplers.get(&sampler) {
            Some(Some(shape)) => *shape,
            _ => shape_from(self.pixel.shapes.get(sampler as usize).copied().unwrap_or(0)),
        }
    }
    /// Reads a texture into a new register. `how` is the instruction with what follows the sampler.
    fn sample(&mut self, sampler: u32, at: &str, how: (&str, String)) -> Result<String> {
        let shape = self.shape(sampler);
        self.a.texture(sampler, shape);
        let t = self.temporary();
        if self.p.is_pixel && self.pixel.shadows >> sampler & 1 != 0 {
            // Depth textures compare by themselves, and all components have the result.
            let depth = self.temporary();
            self.line(format!("mov_sat {depth}.x, {at}.z"))?;
            self.line(format!("sample_c {t}.x, {at}.xyzw, t{sampler}.xyzw, s{sampler}, {depth}.x"))?;
            self.line(format!("mov {t}.xyzw, {t}.xxxx"))?;
            return Ok(t);
        }
        self.line(format!("{} {t}.xyzw, {at}.xyzw, t{sampler}.xyzw, s{sampler}{}", how.0, how.1))?;
        Ok(t)
    }
    /// The coordinates that come in for a texture, in a register. Before model 1.4 the state can ask to divide them.
    fn coordinates(&mut self, n: u32) -> Result<String> {
        let from = self.names.get(&(ADDRESS, n)).cloned().ok_or("a texture without coordinates")?;
        if self.pixel.projected >> n & 1 == 0 {
            return Ok(from);
        }
        let t = self.temporary();
        self.line(format!("div {t}.xyzw, {from}.xyzw, {from}.wwww"))?;
        Ok(t)
    }
    /// Moves coordinates by what another texture contains.
    fn bump(&mut self, at: &str, by: &str, stage: u32) -> Result<String> {
        let t = self.temporary();
        let matrix = format!("cb{STATE}[{}]", 3 + stage * 2);
        self.line(format!("mov {t}.xyzw, {at}.xyzw"))?;
        self.line(format!("mad {t}.xy, {by}.xxxx, {matrix}.xyyy, {t}.xyyy"))?;
        self.line(format!("mad {t}.xy, {by}.yyyy, {matrix}.zwww, {t}.xyyy"))?;
        Ok(t)
    }
    fn texture(&mut self, i: &Instruction) -> Result {
        let version = self.p.version;
        let first = *i.parameters.first().ok_or("an instruction without operands")?;
        let n = first.number();
        let usual = || ("sample", String::new());
        match i.op {
            // texcoord, and texcrd of model 1.4
            64 if version < 0x104 => {
                let to = self.target(i)?;
                let from = self.names.get(&(ADDRESS, n)).cloned().ok_or("a texture without coordinates")?;
                let t = self.temporary();
                self.line(format!("mov_sat {t}.xyz, {from}.xyzw"))?;
                self.line(format!("mov {t}.w, l(1.0)"))?;
                self.assign(&to, &t)
            }
            64 => self.simple(i, "mov", 1),
            65 => {
                let from = if version < 0x200 && first.kind() == ADDRESS {
                    self.names.get(&(ADDRESS, n)).cloned().ok_or("a texture without coordinates")?
                } else {
                    let name = self.register(first, 0)?.base.map_err(|_| "texkill of a constant")?;
                    name
                };
                let components = if version < 0x200 { 3 } else { 4 };
                let t = self.temporary();
                self.line(format!("lt {t}.xyzw, {from}.xyzw, l(0.0)"))?;
                let mask = if version < 0x200 { 7 } else { first.mask() };
                for c in (0..components).filter(|c| mask >> c & 1 != 0) {
                    self.line(format!("discard_nz {t}.{}", letters(1 << c)))?;
                }
                Ok(())
            }
            op::TEX if version < 0x104 => {
                let to = self.target(i)?;
                let at = self.coordinates(n)?;
                let t = self.sample(n, &at, usual())?;
                self.assign(&to, &t)
            }
            op::TEX => {
                // Model 1.4 takes the number of the sampler from the target.
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                let sampler = if version < 0x200 { n } else { i.parameters.get(2).ok_or("texld without a sampler")?.number() };
                let at = self.temporary();
                self.line(format!("mov {at}.xyzw, {}", from.all()))?;
                const PROJECTED: u32 = 1;
                const BIASED: u32 = 2;
                let t = match i.token >> 16 & 3 {
                    PROJECTED if version >= 0x200 => {
                        self.line(format!("div {at}.xyzw, {at}.xyzw, {at}.wwww"))?;
                        self.sample(sampler, &at, usual())?
                    }
                    BIASED if version >= 0x200 => self.sample(sampler, &at, ("sample_b", format!(", {at}.w")))?,
                    _ => self.sample(sampler, &at, usual())?,
                };
                self.swizzled(i, &to, &t)
            }
            op::TEXLDD => {
                let (to, from, x, y) = (self.target(i)?, self.source(i, 1)?, self.source(i, 3)?, self.source(i, 4)?);
                let sampler = i.parameters.get(2).ok_or("texldd without a sampler")?.number();
                let at = self.temporary();
                self.line(format!("mov {at}.xyzw, {}", from.all()))?;
                let t = self.sample(sampler, &at, ("sample_d", format!(", {}, {}", x.all(), y.all())))?;
                self.swizzled(i, &to, &t)
            }
            op::TEXLDL => {
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                let sampler = i.parameters.get(2).ok_or("texldl without a sampler")?.number();
                let at = self.temporary();
                self.line(format!("mov {at}.xyzw, {}", from.all()))?;
                let t = self.sample(sampler, &at, ("sample_l", format!(", {at}.w")))?;
                self.swizzled(i, &to, &t)
            }
            67 | 68 => {
                let (to, by) = (self.target(i)?, self.source(i, 1)?);
                let held = self.temporary();
                self.line(format!("mov {held}.xyzw, {}", by.all()))?;
                let at = self.coordinates(n)?;
                let at = self.bump(&at, &held, n)?;
                let t = self.sample(n, &at, usual())?;
                if i.op == 68 {
                    // The third component tells how bright it is.
                    let scale = format!("cb{STATE}[{}]", 4 + n * 2);
                    self.line(format!("mad_sat {held}.w, {held}.z, {scale}.x, {scale}.y"))?;
                    self.line(format!("mul {t}.xyz, {t}.xyzw, {held}.wwww"))?;
                }
                self.assign(&to, &t)
            }
            69 | 70 | 82 => {
                let (to, from) = (self.target(i)?, self.source(i, 1)?);
                let at = self.temporary();
                let places = match i.op {
                    69 => [3, 0, 0, 0],
                    70 => [1, 2, 2, 2],
                    _ => [0, 1, 2, 2],
                };
                self.line(format!("mov {at}.xyzw, {}", from.pick(&places)))?;
                let t = self.sample(n, &at, usual())?;
                self.assign(&to, &t)
            }
            // One row of a matrix is multiplied at a time. The last row does the rest.
            71 | 73 => self.row(i, n).map(|_| ()),
            72 | 74 | 76 | 77 | 84 | 86 => {
                let to = self.target(i)?;
                let rows = self.row(i, n)?;
                self.rows = 0;
                match i.op {
                    84 => {
                        let t = self.temporary();
                        let depth = self.a.output_depth();
                        self.line(format!("div {t}.x, {rows}.x, {rows}.y"))?;
                        return self.line(format!("mov_sat {depth}.x, {t}.x"));
                    }
                    86 => {
                        let t = self.temporary();
                        self.line(format!("mov {t}.xyz, {rows}.xyzz"))?;
                        self.line(format!("mov {t}.w, l(1.0)"))?;
                        return self.assign(&to, &t);
                    }
                    76 | 77 => {
                        // The eye is a constant, or in the last components of the coordinates.
                        let eye = self.temporary();
                        if i.op == 76 {
                            let from = self.source(i, 2)?;
                            self.line(format!("mov {eye}.xyz, {}", from.all()))?;
                        } else {
                            for (c, back) in [(0, 2), (1, 1), (2, 0)] {
                                let from = self.names.get(&(ADDRESS, n - back)).cloned().ok_or("a matrix without rows")?;
                                self.line(format!("mov {eye}.{}, {from}.wwww", letters(1 << c)))?;
                            }
                        }
                        // The reflection: 2 * (N.E / N.N) * N - E
                        let k = self.temporary();
                        self.line(format!("dp3 {k}.x, {rows}.xyzz, {eye}.xyzz"))?;
                        self.line(format!("dp3 {k}.y, {rows}.xyzz, {rows}.xyzz"))?;
                        self.line(format!("div {k}.x, {k}.x, {k}.y"))?;
                        self.line(format!("add {k}.x, {k}.x, {k}.x"))?;
                        self.line(format!("mad {rows}.xyz, {k}.xxxx, {rows}.xyzz, -{eye}.xyzz"))?;
                    }
                    _ => {}
                }
                let t = self.sample(n, &rows, usual())?;
                self.assign(&to, &t)
            }
            83 | 85 => {
                let (to, by) = (self.target(i)?, self.source(i, 1)?);
                let at = self.names.get(&(ADDRESS, n)).cloned().ok_or("a texture without coordinates")?;
                let t = self.temporary();
                self.line(format!("dp3 {t}.xyzw, {at}.xyzz, {}", by.all()))?;
                if i.op == 85 {
                    return self.assign(&to, &t);
                }
                self.line(format!("mov {t}.yzw, l(0.0)"))?;
                let t = self.sample(n, &t, usual())?;
                self.assign(&to, &t)
            }
            87 => {
                let from = self.register(first, 0)?;
                let t = self.temporary();
                let depth = self.a.output_depth();
                self.line(format!("div {t}.x, {}, {}", from.one(0), from.one(1)))?;
                self.line(format!("mov_sat {depth}.x, {t}.x"))
            }
            89 => {
                let (to, a, b) = (self.target(i)?, self.source(i, 1)?, self.source(i, 2)?);
                let (at, by) = (self.temporary(), self.temporary());
                self.line(format!("mov {at}.xyzw, {}", a.all()))?;
                self.line(format!("mov {by}.xyzw, {}", b.all()))?;
                let t = self.bump(&at, &by, n)?;
                self.assign(&to, &t)
            }
            other => Err(format!("the instruction {other} is not supported")),
        }
    }
    /// The next row of `texm3x…`: the coordinates times what was read before. Returns the register with all rows.
    fn row(&mut self, i: &Instruction, n: u32) -> Result<String> {
        const ROWS: &str = "r46"; // the last colour, which models before 2 do not have
        let by = self.source(i, 1)?;
        let at = self.names.get(&(ADDRESS, n)).cloned().ok_or("a texture without coordinates")?;
        self.line(format!("dp3 {ROWS}.{}, {at}.xyzz, {}", letters(1 << self.rows.min(2)), by.all()))?;
        self.rows += 1;
        Ok(ROWS.into())
    }
    /// From model 2 on, the sampler has a swizzle for the result.
    fn swizzled(&mut self, i: &Instruction, to: &Target, t: &str) -> Result {
        let sampler = i.parameters.get(2).filter(|_| self.p.version >= 0x200);
        let swizzle = sampler.map_or([0, 1, 2, 3], |p| [16, 18, 20, 22].map(|s| (p.token >> s & 3) as u8));
        if swizzle == [0, 1, 2, 3] {
            return self.assign(to, t);
        }
        let from = Source { swizzle, ..Source::register(t) };
        self.emit(to, "mov", &[from.all()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::msl::{translate, Role};

    const ALL: u32 = 0xe4_0000; // the swizzle xyzw
    const XYZW: u32 = 0xf_0000;
    /// A register as a token: without a mask or a swizzle.
    fn reg(kind: u32, n: u32) -> u32 {
        1 << 31 | (kind & 7) << 28 | (kind >> 3) << 11 | n
    }
    fn to(kind: u32, n: u32) -> u32 {
        reg(kind, n) | XYZW
    }
    fn from(kind: u32, n: u32) -> u32 {
        reg(kind, n) | ALL
    }
    fn op(version: u32, op: u32, parameters: &[u32]) -> Vec<u32> {
        let len = if version & 0xff00 >= 0x200 { (parameters.len() as u32) << 24 } else { 0 };
        [&[op | len], parameters].concat()
    }
    fn program(version: u32, code: &[Vec<u32>]) -> Program {
        let words = [&[version][..], &code.concat(), &[0xffff]].concat();
        assert_eq!(unsafe { Program::length(words.as_ptr()) }, Some(words.len()));
        Program::parse(&words).unwrap()
    }
    fn check(shader: Shader) -> String {
        let text = translate(&shader, Role::Usual, 0).unwrap().source;
        if crate::metal::device().is_some() {
            crate::metal::compile(&text, crate::msl::ENTRY).unwrap_or_else(|e| panic!("{e}\n{text}"));
        }
        text
    }
    fn vs(version: u32, code: &[Vec<u32>]) -> String {
        check(vertex(&program(0xfffe_0000 | version, code), &VertexKey::default()).unwrap())
    }
    fn ps(version: u32, code: &[Vec<u32>]) -> String {
        check(pixel(&program(0xffff_0000 | version, code), &PixelKey::default()).unwrap())
    }

    #[test]
    fn vertex_models() {
        let v = 0x101;
        let dcl = |usage: u32, n| vec![op::DECLARE, 1 << 31 | usage, to(INPUT, n)];
        let text = vs(v, &[
            dcl(usage::POSITION, 0), dcl(usage::COLOR, 1),
            op(v, op::DEFINE, &[to(CONSTANT, 9), 1f32.to_bits(), 0, 0, 0.5f32.to_bits()]),
            op(v, 1, &[reg(ADDRESS, 0) | 1 << 16, reg(INPUT, 1)]),
            op(v, 20, &[to(RASTER_OUT, 0), from(INPUT, 0), from(CONSTANT, 0)]),
            op(v, 4, &[to(COLOR_OUT_OLD, 0), from(INPUT, 1), from(CONSTANT, 9), from(CONSTANT, 5) | 1 << 13]),
            op(v, 16, &[to(TEXCOORD_OUT, 0), from(INPUT, 1)]),
            op(v, 78, &[to(TEMP, 0), from(INPUT, 1)]),
            op(v, 79, &[to(TEMP, 1), from(INPUT, 1)]),
        ]);
        assert!(text.contains("cb0["));
        let v = 0x300;
        let declare = |usage: u32, to| vec![op::DECLARE | 2 << 24, 1 << 31 | usage, to];
        vs(v, &[
            declare(usage::POSITION, to(INPUT, 0)), declare(usage::POSITION, to(TEXCOORD_OUT, 0)),
            declare(usage::TEXCOORD | 3 << 16, to(TEXCOORD_OUT, 1)),
            op(v, op::DEFINE_INTEGER, &[to(INTEGER, 0), 4, 0, 1, 0]),
            op(v, 1, &[to(TEMP, 0), from(INPUT, 0)]),
            op(v, 27, &[from(LOOP, 0), from(INTEGER, 0)]),
            op(v, 2, &[to(TEMP, 0), from(TEMP, 0), from(CONSTANT, 2) | 1 << 13, from(LOOP, 0)]),
            op(v, 45 | 1 << 16, &[from(TEMP, 0), from(CONSTANT, 1)]),
            op(v, 29, &[]),
            op(v, 40, &[reg(BOOL, 3)]),
            op(v, 94 | 4 << 16, &[to(PREDICATE, 0), from(TEMP, 0), from(CONSTANT, 1)]),
            op(v, 2 | 1 << 28, &[to(TEMP, 0), from(PREDICATE, 0), from(TEMP, 0), from(CONSTANT, 1)]),
            op(v, 42, &[]), op(v, 43, &[]),
            op(v, op::TEXLDL, &[to(TEMP, 1), from(TEMP, 0), from(SAMPLER, 0)]),
            op(v, 37, &[reg(TEMP, 2) | 3 << 16, from(TEMP, 0)]),
            op(v, 33, &[reg(TEMP, 3) | 7 << 16, from(TEMP, 1), from(TEMP, 0)]),
            op(v, 1, &[to(TEXCOORD_OUT, 0), from(TEMP, 0)]), op(v, 1, &[to(TEXCOORD_OUT, 1), from(TEMP, 3)]),
        ]);
    }
    #[test]
    fn pixel_models() {
        // Two instructions that run together: the second one must see the old value.
        let v = 0x101;
        let text = ps(v, &[
            op(v, op::TEX, &[to(ADDRESS, 0)]),
            op(v, 67, &[to(ADDRESS, 1), from(ADDRESS, 0)]),
            op(v, 5 | 1 << 24 | 0, &[reg(TEMP, 0) | 7 << 16 | 1 << 24, from(ADDRESS, 0) | 4 << 24, from(INPUT, 0)]),
            op(v, 2 | 1 << 30, &[reg(TEMP, 0) | 8 << 16 | 1 << 20, from(ADDRESS, 1) | 6 << 24, from(CONSTANT, 0)]),
            op(v, 80, &[to(TEMP, 0), from(TEMP, 0), from(ADDRESS, 1), from(INPUT, 1)]),
        ]);
        assert!(text.contains(".sample("), "{text}");
        ps(0x103, &[
            op(v, op::TEX, &[to(ADDRESS, 0)]),
            op(v, 73, &[to(ADDRESS, 1), from(ADDRESS, 0)]), op(v, 73, &[to(ADDRESS, 2), from(ADDRESS, 0)]),
            op(v, 76, &[to(ADDRESS, 3), from(ADDRESS, 0), from(CONSTANT, 0)]),
            op(v, 9, &[to(TEMP, 0), from(ADDRESS, 3), from(INPUT, 0)]),
        ]);
        ps(0x104, &[
            op(v, op::TEX, &[to(TEMP, 0), from(ADDRESS, 0) | 10 << 24]), op(v, 64, &[reg(TEMP, 1) | 7 << 16, from(ADDRESS, 1)]),
            vec![0xfffd], op(v, op::TEX, &[to(TEMP, 2), from(TEMP, 1)]), op(v, 88, &[to(TEMP, 0), from(TEMP, 0), from(TEMP, 2), from(INPUT, 0)]),
        ]);
        let v = 0x300;
        let declare = |what: u32, to| vec![op::DECLARE | 2 << 24, 1 << 31 | what, to];
        let text = ps(v, &[
            declare(usage::TEXCOORD, to(INPUT, 0)), declare(usage::COLOR, to(INPUT, 1)), declare(0, to(MISC, 0)),
            declare(0, to(MISC, 1)), declare(3 << 27, to(SAMPLER, 4)),
            op(v, op::TEX, &[to(TEMP, 0), from(INPUT, 0), from(SAMPLER, 4)]),
            op(v, op::TEX | 1 << 16, &[to(TEMP, 1), from(INPUT, 0), from(SAMPLER, 1)]),
            op(v, op::TEX | 2 << 16, &[to(TEMP, 1), from(INPUT, 0), from(SAMPLER, 1)]),
            op(v, op::TEXLDD, &[to(TEMP, 2), from(INPUT, 0), reg(SAMPLER, 1), from(MISC, 0), from(TEMP, 1)]),
            op(v, 65, &[to(TEMP, 2)]), op(v, 91, &[to(TEMP, 3), from(TEMP, 0)]), op(v, 36, &[to(TEMP, 4), from(TEMP, 0)]),
            op(v, 32, &[to(TEMP, 5), from(TEMP, 0), from(CONSTANT, 1)]), op(v, 90, &[to(TEMP, 6), from(TEMP, 0), from(TEMP, 1), from(TEMP, 2)]),
            op(v, 41 | 3 << 16, &[from(MISC, 1), from(CONSTANT, 0)]), op(v, 1, &[to(COLOR_OUT, 1), from(TEMP, 5)]), op(v, 43, &[]),
            op(v, 1, &[to(COLOR_OUT, 0), from(TEMP, 2)]), op(v, 1, &[reg(DEPTH_OUT, 0) | 1 << 16, from(TEMP, 0)]),
        ]);
        assert!(text.contains("texturecube") && text.contains("depth(any)"), "{text}");
    }
}
