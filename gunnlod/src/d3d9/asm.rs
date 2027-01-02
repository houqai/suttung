//! Shaders of model 4 from text, for everything that Direct3D 8 and 9 do without such shaders.
//!
//! The text looks like what Microsoft's tools print: `mad_sat r0.xyz, v1.xyzx, l(2.0), -cb0[r1.x + 3].xyzw`. It becomes
//! the same structures that come out of compiled shaders, so nothing else has to know about its origin.
use crate::dxbc::{system, Component, Element, File, Index, Instruction, Operand, Registers, Shader, Stage};
use crate::op::*;

pub type Result<T = ()> = std::result::Result<T, String>;

const SATURATE: u32 = 1 << 13;
const NOT_ZERO: u32 = 1 << 18;

/// How values change between the corners of a triangle.
pub const FLAT: u32 = 1;
pub const LINEAR: u32 = 2;
/// Keeps the place of a value inside of its triangle.
pub const CENTROID: u32 = 3;

/// The kinds of textures, as in declarations.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Shape {
    Flat = 3,
    Volume = 5,
    Cube = 6,
}

pub struct Assembler {
    stage: Stage,
    inputs: Vec<Element>,
    outputs: Vec<Element>,
    declarations: Vec<Instruction>,
    code: Vec<Instruction>,
    temporaries: u32,
    /// Everything, for `GUNNLOD_DUMP`.
    text: String,
}
impl Assembler {
    /// The first registers belong to the caller.
    pub fn new(stage: Stage, temporaries: u32) -> Assembler {
        Assembler {
            stage, temporaries, inputs: Vec::new(), outputs: Vec::new(), declarations: Vec::new(), code: Vec::new(),
            text: String::new(),
        }
    }
    /// The name of a register that nobody else uses.
    pub fn temporary(&mut self) -> String {
        self.temporaries += 1;
        format!("r{}", self.temporaries - 1)
    }
    fn declare(&mut self, op: u32, token: u32, operand: Option<Operand>, rest: Vec<u32>) {
        self.declarations.push(Instruction {
            op, token: op | token << 11, offset: [0; 3], operands: operand.into_iter().collect(), rest,
        });
    }
    fn register(file: File, number: u32, mask: u8) -> Operand {
        Operand {
            file, components: 4, mask, swizzle: [0, 1, 2, 3], index: vec![Index { offset: number, relative: None }],
            negate: false, absolute: false, immediate: [0; 4],
        }
    }
    fn element(name: &str, index: u32, system: u32, component: Component, register: u32) -> Element {
        Element { name: name.into(), index, system, component, stream: 0, register, mask: 15 }
    }
    /// A whole register that comes in. Returns its name.
    pub fn input(&mut self, name: &str, index: u32, component: Component) -> String {
        self.input_from(name, index, 0, component, LINEAR)
    }
    pub fn input_from(&mut self, name: &str, index: u32, system: u32, component: Component, how: u32) -> String {
        let register = match self.inputs.iter().find(|e| e.name == name && e.index == index) {
            Some(e) => return format!("v{}", e.register),
            None => self.inputs.len() as u32,
        };
        self.inputs.push(Self::element(name, index, system, component, register));
        let how = if self.stage == Stage::Vertex { 0 } else { how };
        let rest = if system == 0 { Vec::new() } else { vec![system] };
        self.declare(DCL_INPUT, how, Some(Self::register(File::Input, register, 15)), rest);
        format!("v{register}")
    }
    /// A whole register that goes out. Returns its name.
    pub fn output(&mut self, name: &str, index: u32) -> String {
        self.output_to(name, index, if name == "SV_POSITION" { system::POSITION } else { 0 }, 15)
    }
    pub fn output_to(&mut self, name: &str, index: u32, system: u32, mask: u8) -> String {
        const DCL_OUTPUT: u32 = 101;
        let register = match self.outputs.iter().find(|e| e.name == name && e.index == index) {
            Some(e) => return format!("o{}", e.register),
            None => self.outputs.len() as u32,
        };
        self.outputs.push(Element { mask, ..Self::element(name, index, system, Component::Float, register) });
        self.declare(DCL_OUTPUT, 0, Some(Self::register(File::Output, register, mask)), Vec::new());
        format!("o{register}")
    }
    pub fn output_depth(&mut self) -> String {
        const DCL_OUTPUT: u32 = 101;
        let is_there = self.declarations.iter().any(|d| d.operands.first().is_some_and(|o| o.file == File::OutputDepth));
        if !is_there {
            self.declare(DCL_OUTPUT, 0, Some(Self::register(File::OutputDepth, 0, 1)), Vec::new());
        }
        "oDepth".into()
    }
    /// The same slot may be declared many times.
    pub fn constants(&mut self, slot: u32) {
        self.declare_once(DCL_CONSTANT_BUFFER, 0, File::ConstantBuffer, slot, Vec::new());
    }
    /// A texture together with its sampler.
    pub fn texture(&mut self, slot: u32, shape: Shape) {
        const FLOATS: u32 = 0x5555;
        self.declare_once(DCL_RESOURCE, shape as u32, File::Resource, slot, vec![FLOATS]);
        self.declare_once(DCL_SAMPLER, 0, File::Sampler, slot, Vec::new());
    }
    fn declare_once(&mut self, op: u32, token: u32, file: File, slot: u32, rest: Vec<u32>) {
        let is_it = |d: &Instruction| d.op == op && d.operands[0].register() == slot;
        if !self.declarations.iter().any(is_it) {
            self.declare(op, token, Some(Self::register(file, slot, 15)), rest);
        }
    }
    /// Adds one instruction.
    pub fn line(&mut self, text: &str) -> Result {
        self.text += text;
        self.text += "\n";
        let (name, rest) = text.split_once(' ').unwrap_or((text, ""));
        let (name, mut flags) = match name.strip_suffix("_sat") {
            Some(name) => (name, SATURATE),
            None => (name, 0),
        };
        let name = match name.strip_suffix("_nz") {
            Some(name) => {
                flags |= NOT_ZERO;
                name
            }
            None => name.strip_suffix("_z").unwrap_or(name),
        };
        let op = operation(name).ok_or_else(|| format!("there is no instruction {name}"))?;
        let operands = split(rest).into_iter().enumerate().map(|(i, o)| operand(o, i == 0 || op == SINCOS && i == 1));
        let operands = operands.collect::<Result<Vec<_>>>().map_err(|e| format!("{e} in: {text}"))?;
        self.code.push(Instruction { op, token: op | flags, offset: [0; 3], operands, rest: Vec::new() });
        Ok(())
    }
    pub fn lines(&mut self, text: &str) -> Result {
        text.lines().map(str::trim).filter(|l| !l.is_empty()).try_for_each(|l| self.line(l))
    }
    pub fn finish(mut self) -> Result<Shader> {
        self.line("ret")?;
        if std::env::var_os("GUNNLOD_DUMP").is_some() {
            eprintln!("{:?} shader\n{:?}\n{:?}\n{}", self.stage, self.inputs, self.outputs, self.text);
        }
        // Direct3D 9 never promised exact results.
        const MAY_REORDER: u32 = 1 << 11;
        self.declare(DCL_GLOBAL_FLAGS, MAY_REORDER, None, Vec::new());
        self.declare(DCL_TEMPS, 0, None, vec![self.temporaries]);
        let mut code = self.declarations;
        code.extend(self.code);
        Ok(Shader {
            stage: self.stage, inputs: self.inputs, outputs: self.outputs, patch: Vec::new(), tess: None, gs: None,
            hull_phase: None, code, registers: Registers::default(),
        })
    }
}

fn operation(name: &str) -> Option<u32> {
    Some(match name {
        "add" => ADD,
        "and" => AND,
        "break" => BREAK,
        "breakc" => BREAKC,
        "deriv_x" => DERIV_X,
        "deriv_y" => DERIV_Y,
        "discard" => DISCARD,
        "div" => DIV,
        "dp2" => DP2,
        "dp3" => DP3,
        "dp4" => DP4,
        "else" => ELSE,
        "endif" => ENDIF,
        "endloop" => ENDLOOP,
        "eq" => EQ,
        "exp" => EXP,
        "frc" => FRC,
        "ftoi" => FTOI,
        "ge" => GE,
        "iadd" => IADD,
        "if" => IF,
        "ige" => IGE,
        "itof" => ITOF,
        "log" => LOG,
        "loop" => LOOP,
        "lt" => LT,
        "mad" => MAD,
        "max" => MAX,
        "min" => MIN,
        "mov" => MOV,
        "movc" => MOVC,
        "mul" => MUL,
        "ne" => NE,
        "not" => NOT,
        "or" => OR,
        "ret" => RET,
        "round_ne" => ROUND_NE,
        "round_ni" => ROUND_NI,
        "rsq" => RSQ,
        "sample" => SAMPLE,
        "sample_b" => SAMPLE_B,
        "sample_c" => SAMPLE_C,
        "sample_d" => SAMPLE_D,
        "sample_l" => SAMPLE_L,
        "sincos" => SINCOS,
        "sqrt" => SQRT,
        "utof" => UTOF,
        _ => return None,
    })
}
/// Takes a list apart at its commas, but not within brackets.
fn split(text: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut start) = (Vec::new(), 0, 0);
    for (i, c) in text.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(text[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(text[start..].trim());
    parts.retain(|p| !p.is_empty());
    parts
}
fn operand(text: &str, is_target: bool) -> Result<Operand> {
    let bad = || format!("bad operand {text}");
    let (negate, rest) = text.strip_prefix('-').map_or((false, text), |t| (true, t));
    let absolute = rest.starts_with('|');
    let (base, swizzle) = if absolute {
        let (inside, after) = rest[1..].split_once('|').ok_or_else(bad)?;
        // The swizzle may be in front of the bar or behind it.
        match after.strip_prefix('.') {
            Some(swizzle) => (inside, swizzle),
            None => split_swizzle(inside),
        }
    } else {
        split_swizzle(rest)
    };
    let letter = |c: char| "xyzw".find(c).map(|i| i as u8);
    let components: Vec<u8> = swizzle.chars().map(letter).collect::<Option<_>>().ok_or_else(bad)?;
    let mut o = Assembler::register(File::Null, 0, 15);
    (o.negate, o.absolute) = (negate, absolute);
    if let Some(&last) = components.last() {
        o.swizzle = std::array::from_fn(|i| components.get(i).copied().unwrap_or(last));
        if is_target {
            o.mask = components.iter().fold(0, |mask, c| mask | 1 << c);
            o.swizzle = [0, 1, 2, 3];
        }
    }
    let inside = |open: &str, close: char| base.split_once(open).and_then(|(_, t)| t.strip_suffix(close));
    if let Some(numbers) = base.strip_prefix("l(").and_then(|t| t.strip_suffix(')')) {
        o.file = File::Immediate;
        o.index.clear();
        let number = |t: &str| match t.trim().strip_suffix('i') {
            Some(whole) => whole.parse::<i32>().map(|n| n as u32).ok(),
            None => t.trim().parse::<f32>().map(f32::to_bits).ok(),
        };
        let numbers: Vec<u32> = numbers.split(',').map(number).collect::<Option<_>>().ok_or_else(bad)?;
        o.immediate = std::array::from_fn(|i| *numbers.get(i).unwrap_or(&numbers[numbers.len() - 1]));
        return Ok(o);
    }
    let number = |prefix: &str| {
        let digits = base.strip_prefix(prefix)?;
        digits.split('[').next()?.parse::<u32>().ok()
    };
    if base.starts_with("cb") {
        o.file = File::ConstantBuffer;
        o.index[0].offset = number("cb").ok_or_else(bad)?;
        let place = inside("[", ']').ok_or_else(bad)?;
        let (relative, offset) = match place.split_once('+') {
            Some((register, offset)) => (Some(register.trim()), offset.trim()),
            None if place.trim().parse::<u32>().is_ok() => (None, place.trim()),
            None => (Some(place.trim()), "0"),
        };
        let relative = relative.map(|r| operand(r, false)).transpose()?.map(Box::new);
        o.index.push(Index { offset: offset.parse().map_err(|_| bad())?, relative });
        return Ok(o);
    }
    if base == "null" {
        return Ok(o);
    }
    if base == "oDepth" {
        o.file = File::OutputDepth;
        o.mask = 1;
        return Ok(o);
    }
    for (prefix, file) in
        [("r", File::Temp), ("v", File::Input), ("o", File::Output), ("t", File::Resource), ("s", File::Sampler)]
    {
        if let Some(n) = number(prefix) {
            o.file = file;
            o.index[0].offset = n;
            return Ok(o);
        }
    }
    Err(bad())
}
/// The part behind the last dot, unless this dot belongs to a number or is within brackets.
fn split_swizzle(text: &str) -> (&str, &str) {
    match text.rsplit_once('.') {
        Some((base, swizzle)) if !swizzle.is_empty() && swizzle.chars().all(|c| "xyzw".contains(c)) => (base, swizzle),
        _ => (text, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operands() {
        let o = operand("-|cb0[r1.x + 3]|.zw", false).unwrap();
        assert!(o.negate && o.absolute && o.file == File::ConstantBuffer && o.swizzle == [2, 3, 3, 3]);
        assert_eq!((o.index[1].offset, o.index[1].relative.as_ref().unwrap().swizzle[0]), (3, 0));
        let o = operand("l(0.5, -1.0)", false).unwrap();
        assert_eq!(o.immediate.map(f32::from_bits), [0.5, -1.0, -1.0, -1.0]);
        let o = operand("r12.yw", true).unwrap();
        assert_eq!((o.register(), o.mask, o.file), (12, 10, File::Temp));
        assert!(operand("q1", false).is_err());
    }
    #[test]
    fn becomes_metal() {
        let mut a = Assembler::new(Stage::Pixel, 1);
        let color = a.input("COLOR", 0, Component::Float);
        let out = a.output("SV_TARGET", 0);
        a.constants(1);
        a.texture(2, Shape::Cube);
        a.lines(&format!("
            sample r0.xyzw, {color}.xyzx, t2.xyzw, s2
            mad_sat r0.xyz, r0.xyzx, cb1[4].xyzx, l(0.5)
            lt r0.w, r0.w, l(1.0)
            discard_nz r0.w
            mov {out}.xyzw, r0.xyzw")).unwrap();
        let text = crate::msl::translate(&a.finish().unwrap(), crate::msl::Role::Usual, 0).unwrap().source;
        assert!(text.contains("texturecube<float> t2") && text.contains("discard_fragment"), "{text}");
    }
}
