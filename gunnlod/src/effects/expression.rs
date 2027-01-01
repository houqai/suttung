//! Calculations in effects, such as `SetPixelShader(Shaders[Quality * 2])`.
//!
//! The compiler puts them into the file as a container with three parts: which variables go to which registers, a list
//! of numbers, and instructions. Each instruction has a code, how many numbers it works on, and places for its inputs
//! and its output. All registers have four numbers of 32 bits, and a place counts single numbers.
use crate::dxbc;
use std::ffi::CStr;

type Result<T> = std::result::Result<T, String>;

const LITERALS: u32 = 1;
const CONSTANTS: u32 = 2;
const OUTPUT: u32 = 4;
const TEMPORARIES: u32 = 7;
/// More than that no expression needs, and a broken file must not take all memory.
const MOST: usize = 1 << 16;

/// Variables are numbered by whoever reads the file.
#[derive(Debug)]
pub struct Constant<T> {
    pub variable: T,
    /// The first register and how many there are.
    pub register: usize,
    pub count: usize,
}
#[derive(Clone, Copy, Debug)]
struct Place {
    table: u32,
    at: usize,
    /// Another place whose number says how many registers further this one is.
    further: Option<(u32, usize)>,
}
#[derive(Debug)]
struct Instruction {
    code: u32,
    /// The first input has only one number for all.
    is_single: bool,
    count: usize,
    /// The last one is the output.
    places: Vec<Place>,
}
#[derive(Debug)]
pub struct Expression<T> {
    pub constants: Vec<Constant<T>>,
    literals: Vec<u32>,
    code: Vec<Instruction>,
}
fn word(data: &[u8], at: usize) -> Result<u32> {
    let bytes = data.get(at..at.wrapping_add(4)).ok_or("an expression is cut off")?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}
impl<T> Expression<T> {
    /// `find` turns names into variables.
    pub fn read(data: &[u8], find: impl Fn(&CStr) -> Option<T>) -> Result<Expression<T>> {
        let part = |name| dxbc::part(data, name).ok_or("an expression without a part");
        let (names, numbers, code) = (part(b"CTAB")?, part(b"CLI4")?, part(b"FXLC")?);

        let (count, first) = (word(names, 12)? as usize, word(names, 16)? as usize);
        let mut constants = Vec::new();
        for i in 0..count.min(MOST) {
            let at = first + i * 20;
            let name = names.get(word(names, at)? as usize..).and_then(|n| CStr::from_bytes_until_nul(n).ok()).ok_or("a bad name")?;
            let (registers, size) = (word(names, at + 4)?, word(names, at + 8)?);
            let (register, count) = ((registers >> 16) as usize, (size & 0xffff) as usize);
            let variable = find(name).ok_or_else(|| format!("an expression needs the unknown variable {name:?}"))?;
            constants.push(Constant { variable, register, count });
        }
        let literals = (0..(word(numbers, 0)? as usize).min(MOST)).map(|i| word(numbers, 4 + i * 4)).collect::<Result<_>>()?;

        let mut at = 4;
        let mut next = || {
            at += 4;
            word(code, at - 4)
        };
        let mut list = Vec::new();
        for _ in 0..(word(code, 0)? as usize).min(MOST) {
            let (head, inputs) = (next()?, next()? as usize);
            if inputs > 8 {
                return Err("an instruction of an expression has too many inputs".into());
            }
            let mut places = Vec::new();
            for _ in 0..=inputs {
                let has_index = next()? != 0;
                let further = if has_index { Some((next()?, next()? as usize)) } else { None };
                let place = Place { table: next()?, at: next()? as usize, further };
                if place.at >= MOST || further.is_some_and(|(_, at)| at >= MOST) {
                    return Err("an expression uses too many registers".into());
                }
                places.push(place);
            }
            let (code, is_single, count) = (head >> 20 & 0x7ff, head >> 31 != 0, (head & 0xffff) as usize);
            if count > 4 {
                return Err("an instruction of an expression has too many results".into());
            }
            if calculate(code, &[1; 8]).is_none() && code != DOT {
                return Err(format!("the operation {code:#x} in an expression is not known"));
            }
            list.push(Instruction { code, is_single, count, places });
        }
        Ok(Expression { constants, literals, code: list })
    }
    /// `constants` has four numbers for each register.
    pub fn run(&self, constants: &[u32]) -> [u32; 4] {
        let (mut temporaries, mut output) = (Vec::<u32>::new(), Vec::<u32>::new());
        for instruction in &self.code {
            let get = |table: u32, at: usize| {
                let table = match table {
                    LITERALS => &self.literals[..],
                    CONSTANTS => constants,
                    OUTPUT => &output,
                    TEMPORARIES => &temporaries,
                    _ => &[],
                };
                table.get(at).copied().unwrap_or(0)
            };
            let start = |p: &Place| match p.further {
                Some((table, at)) => p.at.wrapping_add((get(table, at) as usize).wrapping_mul(4)),
                None => p.at,
            };
            let Some((to, from)) = instruction.places.split_last() else { continue };
            let input = |n: usize, i: usize| {
                let i = if n == 0 && instruction.is_single { 0 } else { i };
                from.get(n).map_or(0, |p| get(p.table, start(p).wrapping_add(i)))
            };
            let results: Vec<u32> = if instruction.code == DOT {
                let sum: f32 = (0..instruction.count).map(|i| f32::from_bits(input(0, i)) * f32::from_bits(input(1, i))).sum();
                vec![sum.to_bits()]
            } else {
                (0..instruction.count).filter_map(|i| {
                    let inputs: [u32; 8] = std::array::from_fn(|n| input(n, i));
                    calculate(instruction.code, &inputs)
                }).collect()
            };
            let at = start(to);
            let table = match to.table {
                OUTPUT => &mut output,
                TEMPORARIES => &mut temporaries,
                _ => continue,
            };
            if at < MOST {
                table.resize(table.len().max(at + 4), 0);
                table[at..at + results.len()].copy_from_slice(&results);
            }
        }
        std::array::from_fn(|i| output.get(i).copied().unwrap_or(0))
    }
}

/// The only one whose result is a single number for several inputs.
const DOT: u32 = 0x500;

/// None for unknown codes. Comparisons of floats give 1.0, and those of whole numbers all bits.
fn calculate(code: u32, v: &[u32; 8]) -> Option<u32> {
    let (x, y) = (f32::from_bits(v[0]), f32::from_bits(v[1]));
    let (i, j) = (v[0] as i32, v[1] as i32);
    let (u, w) = (v[0], v[1]);
    let float = |f: f32| f.to_bits();
    let yes = |b: bool| if b { u32::MAX } else { 0 };
    let one = |b: bool| if b { 1f32.to_bits() } else { 0 };
    Some(match code {
        0x100 => u,
        0x101 => float(-x),
        0x103 => float(1.0 / x),
        0x104 => float(x - x.floor()),
        0x105 => float(x.exp2()),
        0x106 => float(x.log2()),
        0x107 => float(1.0 / x.sqrt()),
        0x108 => float(x.sin()),
        0x109 => float(x.cos()),
        0x10a => float(x.asin()),
        0x10b => float(x.acos()),
        0x10c => float(x.atan()),
        0x112 => float(x.sqrt()),
        0x120 => i.wrapping_neg() as u32,
        0x121 => !u,
        0x130 => float(i as f32),
        0x131 => float(u as f32),
        0x132 => x as i32 as u32,
        0x133 => x as u32,
        0x137 => yes(x != 0.0),
        0x138 => float(x.round_ties_even()),
        0x139 => float(x.floor()),
        0x13a => float(x.ceil()),
        0x200 => float(x.min(y)),
        0x201 => float(x.max(y)),
        0x202 => one(x < y),
        0x203 => one(x >= y),
        0x204 => float(x + y),
        0x205 => float(x * y),
        0x206 => float(x.atan2(y)),
        0x208 => float(x / y),
        0x210 => yes(i < j),
        0x211 => yes(i >= j),
        0x212 => yes(u == w),
        0x213 => yes(u != w),
        0x214 => yes(u >= w),
        0x215 => yes(u < w),
        0x216 => u.wrapping_add(w),
        0x219 => u.wrapping_mul(w),
        // Nothing by nothing is the greatest number on graphics cards.
        0x21a => u.checked_div(w).unwrap_or(u32::MAX),
        0x21b => u.checked_rem(w).unwrap_or(u32::MAX),
        0x21d => i.min(j) as u32,
        0x21e => i.max(j) as u32,
        0x21f => u.min(w),
        0x220 => u.max(w),
        0x230 => u & w,
        0x231 => u | w,
        0x233 => u ^ w,
        0x234 => u << (w & 31),
        0x235 => (i >> (w & 31)) as u32,
        0x236 => u >> (w & 31),
        0x301 => if u != 0 { v[1] } else { v[2] },
        _ => return None,
    })
}
