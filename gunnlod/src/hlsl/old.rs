//! Writes the code as shader models 2 and 3, for Direct3D 9.
//!
//! These models have only floats, and no more instructions than the processors of their time. So the instructions of
//! model 4, which the code consists of, are first replaced by what is there. Numbers that are known become constants
//! behind those of the program. There is no container around the code. What the shader says about itself is in a comment
//! at its beginning, which is called CTAB.
//!
//! Model 1 becomes model 2, as the newer compilers of Microsoft do it.
use super::code::*;
use super::emit::{component_of, joins, letter};
use super::entry::{Compiled, Part};
use super::layout;
use super::lower::Resource;
use super::text::{error, Spot};
use super::tree::*;
use super::Result;
use crate::d3d9::shader::usage_name;
use crate::dxbc::Stage;
use crate::op::*;
use std::collections::{BTreeMap, HashMap};
use std::f32::consts::PI;
use std::rc::Rc;

/// The instructions of Direct3D 9 get numbers of their own, so that they do not look like others.
const OLD: u32 = 1 << 12;
mod nine {
    use super::OLD;
    pub const MOV: u32 = OLD | 1;
    pub const ADD: u32 = OLD | 2;
    pub const MAD: u32 = OLD | 4;
    pub const MUL: u32 = OLD | 5;
    pub const RCP: u32 = OLD | 6;
    pub const RSQ: u32 = OLD | 7;
    pub const DP3: u32 = OLD | 8;
    pub const DP4: u32 = OLD | 9;
    pub const MIN: u32 = OLD | 10;
    pub const MAX: u32 = OLD | 11;
    pub const SLT: u32 = OLD | 12;
    pub const SGE: u32 = OLD | 13;
    pub const EXP: u32 = OLD | 14;
    pub const LOG: u32 = OLD | 15;
    pub const LRP: u32 = OLD | 18;
    pub const FRC: u32 = OLD | 19;
    pub const DCL: u32 = 31;
    pub const ABS: u32 = OLD | 35;
    pub const SINCOS: u32 = OLD | 37;
    pub const REP: u32 = 38;
    pub const ENDREP: u32 = 39;
    pub const IF_BOOL: u32 = 40;
    pub const IF: u32 = 41;
    pub const ELSE: u32 = 42;
    pub const ENDIF: u32 = 43;
    pub const BREAK: u32 = 44;
    pub const BREAK_IF: u32 = 45;
    pub const MOVA: u32 = 46;
    pub const DEFINE_INTEGER: u32 = 48;
    pub const KILL: u32 = OLD | 65;
    pub const TEX: u32 = OLD | 66;
    pub const DEFINE: u32 = 81;
    pub const CMP: u32 = OLD | 88;
    pub const DERIV_X: u32 = OLD | 91;
    pub const DERIV_Y: u32 = OLD | 92;
    pub const TEX_GRAD: u32 = OLD | 93;
    pub const TEX_LEVEL: u32 = OLD | 95;
    /// A bit of `TEX` that takes the fourth coordinate as a bias.
    pub const BIAS: u32 = 2 << 16;
    /// Bits of comparing instructions.
    pub const EQUALS: u32 = 2 << 16;
    pub const DIFFERS: u32 = 5 << 16;
    pub const COMMENT: u32 = 0xfffe;
    pub const END: u32 = 0xffff;
}
/// Kinds of registers.
mod kind {
    pub const TEMP: u32 = 0;
    pub const INPUT: u32 = 1;
    pub const CONSTANT: u32 = 2;
    /// The address of vertex shaders, and the coordinates of pixel shaders of model 2.
    pub const ADDRESS: u32 = 3;
    pub const RASTER_OUT: u32 = 4;
    pub const COLOR_VARYING: u32 = 5;
    pub const OUTPUT: u32 = 6;
    pub const INTEGER: u32 = 7;
    pub const COLOR_OUT: u32 = 8;
    pub const DEPTH_OUT: u32 = 9;
    pub const SAMPLER: u32 = 10;
    pub const BOOL: u32 = 14;
    pub const MISC: u32 = 17;
}
/// A register in a token, with the bit that every operand has.
fn register(kind: u32, number: u32) -> u32 {
    1 << 31 | (kind & 7) << 28 | (kind & 0x18) << 8 | number
}

// --- Other instructions for those that are not there ---

struct Translator<'a> {
    c: &'a mut Code,
    resources: &'a mut Vec<Resource>,
    is_pixel: bool,
    is_2: bool,
    /// Numbers that have moved to another place.
    renamed: HashMap<V, V>,
    /// Truth values with registers of their own, and the number that each of them becomes where it is calculated with.
    truths: HashMap<V, Option<V>>,
    spot: Spot,
}
type Row = Vec<Src>;

impl Translator<'_> {
    /// The same instruction for several numbers, whose results share a register.
    fn row(&mut self, op: u32, lists: &[Row]) -> Row {
        self.c.begin();
        let all = lists.iter().map(|args| {
            let r = self.c.register();
            self.c.push(op, vec![To::Reg(r)], args.iter().map(|s| Arg::One(*s)).collect());
            V::Reg(r).into()
        }).collect();
        self.c.end();
        all
    }
    /// The last instruction for a group, which has the results.
    fn last(&mut self, op: u32, group: &[Inst], lists: &[Row]) {
        let saturates = group[0].saturate;
        let needs_limits = saturates && self.is_2 && !self.is_pixel;
        let (op, lists) = match needs_limits {
            true => {
                let all = self.row(op, lists);
                let above = self.row(nine::MAX, &all.iter().map(|s| vec![*s, ZERO.into()]).collect::<Vec<_>>());
                (nine::MIN, above.iter().map(|s| vec![*s, float(1.0).into()]).collect())
            }
            false => (op, lists.to_vec()),
        };
        for (i, args) in group.iter().zip(&lists) {
            let new = self.c.push(op, i.to.clone(), args.iter().map(|s| Arg::One(*s)).collect());
            (new.bundle, new.saturate) = (i.bundle, saturates && !needs_limits);
        }
    }
    fn source(&mut self, s: Src) -> Src {
        let mut v = self.renamed.get(&s.v).copied().unwrap_or(s.v);
        if let Some(known) = self.truths.get(&v).copied() {
            let value = known.unwrap_or_else(|| V::Reg(self.c.register()));
            self.truths.insert(v, Some(value));
            v = value;
        }
        if let V::Bits(b) = v {
            let b = if s.absolute { b & !(1 << 31) } else { b };
            return V::Bits(if s.negate { b ^ 1 << 31 } else { b }).into();
        }
        Src { v, ..s }
    }
    fn nodes(&mut self, nodes: Vec<Node>) -> Result<Vec<Node>> {
        let before = std::mem::take(&mut self.c.nodes);
        let mut nodes = nodes.into_iter().peekable();
        while let Some(n) = nodes.next() {
            match n {
                Node::Inst(i) => {
                    let mut group = vec![i];
                    while let Some(Node::Inst(next)) = nodes.peek() {
                        if group[0].bundle == 0 || (next.bundle, next.op) != (group[0].bundle, group[0].op) || next.to.len() != 1 {
                            break;
                        }
                        let Some(Node::Inst(next)) = nodes.next() else { unreachable!() };
                        group.push(next);
                    }
                    self.group(group)?;
                }
                Node::If(c, a, b) => {
                    let is_truth = self.truths.contains_key(&c);
                    let c = if is_truth { c } else { self.source(c.into()).v };
                    let (a, b) = (self.nodes(a)?, self.nodes(b)?);
                    self.c.nodes.push(Node::If(c, a, b));
                }
                Node::Loop(body) => {
                    let body = self.without_continue(body);
                    let body = self.nodes(body)?;
                    self.c.nodes.push(Node::Loop(body));
                }
                other => self.c.nodes.push(other),
            }
        }
        Ok(std::mem::replace(&mut self.c.nodes, before))
    }
    /// There is no `continue`. The body becomes a loop with one round, and leaving that goes on with the next round.
    fn without_continue(&mut self, body: Vec<Node>) -> Vec<Node> {
        fn has(nodes: &[Node]) -> bool {
            nodes.iter().any(|n| match n {
                Node::If(_, a, b) => has(a) || has(b),
                n => matches!(n, Node::Continue),
            })
        }
        fn change(nodes: Vec<Node>, leave: &Node) -> Vec<Node> {
            nodes.into_iter().flat_map(|n| match n {
                Node::If(c, a, b) => vec![Node::If(c, change(a, leave), change(b, leave))],
                Node::Continue => vec![Node::Break],
                Node::Break => vec![leave.clone(), Node::Break],
                n => vec![n],
            }).collect()
        }
        if !has(&body) {
            return body;
        }
        let flag = self.c.register();
        let set = |f: f32| {
            let args = vec![Arg::One(float(f).into())];
            Node::Inst(Inst { op: MOV, to: vec![To::Reg(flag)], args, saturate: false, flags: 0, offset: [0; 3], bundle: 0 })
        };
        let mut inner = change(body, &set(1.0));
        inner.push(Node::Break);
        vec![set(0.0), Node::Loop(inner), Node::If(V::Reg(flag), vec![Node::Break], Vec::new())]
    }
    fn group(&mut self, mut group: Vec<Inst>) -> Result<()> {
        for i in &mut group {
            for a in &mut i.args {
                match a {
                    Arg::One(s) | Arg::Chosen(.., s) => *s = self.source(*s),
                    Arg::Vector(all) => all.iter_mut().for_each(|s| *s = self.source(*s)),
                    _ => {}
                }
            }
        }
        let first = group[0].clone();
        match first.op {
            SAMPLE | SAMPLE_L | SAMPLE_B | SAMPLE_D => return self.sample(first),
            SINCOS => {
                self.circle(&first);
                return Ok(());
            }
            DISCARD => {
                // It looks for numbers below zero in a whole register.
                let Arg::One(c) = first.args[0] else { unreachable!() };
                let all = self.row(nine::MOV, &vec![vec![-c]; 4]);
                self.c.push(nine::KILL, Vec::new(), vec![Arg::Vector(all)]);
                return Ok(());
            }
            DP3 | DP4 => {
                let mut i = first;
                i.op = if i.op == DP3 { nine::DP3 } else { nine::DP4 };
                self.c.nodes.push(Node::Inst(i));
                return Ok(());
            }
            _ => {}
        }
        if matches!(first.args[0], Arg::Chosen(..)) {
            for mut i in group {
                i.op = nine::MOV;
                self.c.nodes.push(Node::Inst(i));
            }
            return Ok(());
        }
        let mut lists: Vec<Row> = group.iter().map(|i| i.args.iter().map(|a| match a {
            Arg::One(s) => *s,
            _ => unreachable!("an operand that model 3 does not have"),
        }).collect()).collect();
        if self.is_2 {
            // Here the absolute value is not a part of operands but an instruction.
            for n in 0..first.args.len() {
                if lists.iter().any(|l| l[n].absolute) {
                    let inner: Vec<Row> = lists.iter().map(|l| vec![l[n].v.into()]).collect();
                    let all = self.row(nine::ABS, &inner);
                    lists.iter_mut().zip(all).for_each(|(l, s)| l[n] = Src { negate: l[n].negate, ..s });
                }
            }
        }
        self.by_component(&group, lists)
    }
    fn by_component(&mut self, group: &[Inst], lists: Vec<Row>) -> Result<()> {
        // Lists of operands, made from those of each instruction.
        let each = |f: &dyn Fn(&Row) -> Row| -> Vec<Row> { lists.iter().map(f).collect() };
        /// Adds a result to each list.
        fn with(lists: &[Row], more: Row, f: impl Fn(&Row, Src) -> Row) -> Vec<Row> {
            lists.iter().zip(more).map(|(l, s)| f(l, s)).collect()
        }
        let (zero, one): (Src, Src) = (ZERO.into(), float(1.0).into());
        let size = |s: Src| Src { absolute: true, negate: false, ..s };
        let op = group[0].op;
        let simple = match op {
            MOV => nine::MOV,
            ADD => nine::ADD,
            MUL => nine::MUL,
            MAD => nine::MAD,
            MIN => nine::MIN,
            MAX => nine::MAX,
            FRC => nine::FRC,
            RCP => nine::RCP,
            RSQ => nine::RSQ,
            EXP => nine::EXP,
            LOG => nine::LOG,
            DERIV_X | DERIV_X_COARSE | DERIV_X_FINE => nine::DERIV_X,
            DERIV_Y | DERIV_Y_COARSE | DERIV_Y_FINE => nine::DERIV_Y,
            _ => 0,
        };
        if simple != 0 {
            self.last(simple, group, &lists);
            return Ok(());
        }
        match op {
            DIV => {
                let by = self.row(nine::RCP, &each(&|l| vec![l[1]]));
                self.last(nine::MUL, group, &with(&lists, by, |l, s| vec![l[0], s]));
            }
            SQRT => {
                let all = self.row(nine::RSQ, &lists);
                self.last(nine::RCP, group, &with(&lists, all, |_, s| vec![s]));
            }
            ROUND_NI => {
                let rest = self.row(nine::FRC, &lists);
                self.last(nine::ADD, group, &with(&lists, rest, |l, s| vec![l[0], -s]));
            }
            ROUND_PI => {
                let rest = self.row(nine::FRC, &each(&|l| vec![-l[0]]));
                self.last(nine::ADD, group, &with(&lists, rest, |l, s| vec![l[0], s]));
            }
            ROUND_NE => {
                let above = self.row(nine::ADD, &each(&|l| vec![l[0], float(0.5).into()]));
                let rest = self.row(nine::FRC, &above.iter().map(|s| vec![*s]).collect::<Vec<_>>());
                let all: Vec<Row> = above.iter().zip(rest).map(|(a, r)| vec![*a, -r]).collect();
                self.last(nine::ADD, group, &all);
            }
            ROUND_Z => {
                // The size is rounded, and then gets the sign back.
                let sizes = match self.is_2 {
                    true => self.row(nine::ABS, &lists),
                    false => lists.iter().map(|l| size(l[0])).collect(),
                };
                let rest = self.row(nine::FRC, &sizes.iter().map(|s| vec![*s]).collect::<Vec<_>>());
                let whole = self.row(nine::ADD, &sizes.iter().zip(rest).map(|(a, r)| vec![*a, -r]).collect::<Vec<_>>());
                if self.is_pixel {
                    self.last(nine::CMP, group, &with(&lists, whole, |l, s| vec![l[0], s, -s]));
                } else {
                    let signs = self.row(nine::SGE, &each(&|l| vec![l[0], zero]));
                    let signs: Vec<Row> = signs.iter().map(|s| vec![*s, float(2.0).into(), float(-1.0).into()]).collect();
                    let signs = self.row(nine::MAD, &signs);
                    self.last(nine::MUL, group, &whole.iter().zip(signs).map(|(a, s)| vec![*a, s]).collect::<Vec<_>>());
                }
            }
            LT | GE if !self.is_pixel => self.last(if op == LT { nine::SLT } else { nine::SGE }, group, &lists),
            LT | GE | EQ | NE => {
                let mut distance = self.row(nine::ADD, &each(&|l| vec![l[0], -l[1]]));
                if matches!(op, EQ | NE) {
                    // Only two equal numbers have a distance that is not below zero with a minus in front of it.
                    distance = match self.is_2 {
                        true => self.row(nine::ABS, &distance.iter().map(|s| vec![*s]).collect::<Vec<_>>()),
                        false => distance.iter().map(|s| size(*s)).collect(),
                    };
                    distance.iter_mut().for_each(|s| *s = -*s);
                }
                let is_yes = matches!(op, GE | EQ);
                if self.is_pixel {
                    let [yes, no] = if is_yes { [one, zero] } else { [zero, one] };
                    self.last(nine::CMP, group, &distance.iter().map(|s| vec![*s, yes, no]).collect::<Vec<_>>());
                } else {
                    let op = if is_yes { nine::SGE } else { nine::SLT };
                    self.last(op, group, &distance.iter().map(|s| vec![*s, zero]).collect::<Vec<_>>());
                }
            }
            MOVC if self.is_pixel => self.last(nine::CMP, group, &each(&|l| vec![-l[0], l[2], l[1]])),
            MOVC => self.last(nine::LRP, group, &lists),
            _ => return error(self.spot, "the shader uses something that needs shader model 4 or higher"),
        }
        Ok(())
    }
    fn sample(&mut self, mut i: Inst) -> Result<()> {
        let Arg::Vector(at) = &mut i.args[0] else { unreachable!() };
        let axes = at.len();
        if matches!(i.op, SAMPLE_L | SAMPLE_B) {
            let Some(Arg::One(level)) = i.args.get(3).cloned() else { unreachable!() };
            let Arg::Vector(at) = &mut i.args[0] else { unreachable!() };
            at.resize(3, at[axes - 1]);
            at.push(level);
            i.args.truncate(3);
        }
        // A texture does not exist apart from its sampler.
        if let (Arg::Resource(texture), Arg::Resource(sampler)) = (i.args.remove(1), i.args[1].clone()) {
            i.args[1] = Arg::Resource(self.pair(texture, sampler));
        }
        i.op = match i.op {
            SAMPLE_L => nine::TEX_LEVEL,
            SAMPLE_D => nine::TEX_GRAD,
            _ => {
                i.flags = if i.op == SAMPLE_B { nine::BIAS } else { 0 };
                nine::TEX
            }
        };
        if matches!(i.op, nine::TEX_GRAD) && self.is_2 && !self.is_pixel {
            return error(self.spot, "textures with gradients need shader model 3 here");
        }
        // The result always is a whole register.
        self.whole(&mut i);
        self.c.nodes.push(Node::Inst(i));
        Ok(())
    }
    /// The sampler for a texture and a sampler. Each pair of those that are written apart gets a sampler of its own.
    fn pair(&mut self, texture: u32, sampler: u32) -> u32 {
        let t = self.resources[(texture >> 16) as usize].clone();
        if t.is_implied {
            return sampler;
        }
        let name = |r: &Resource| r.name.trim_start_matches('$').to_string();
        let name: Rc<str> = format!("{}+{}", name(&self.resources[(sampler >> 16) as usize]), name(&t)).into();
        let n = self.resources.iter().position(|r| r.name == name).unwrap_or_else(|| {
            self.resources.push(Resource { name, ..t });
            self.resources.len() - 1
        });
        (n as u32) << 16 | texture & 0xffff
    }
    /// Gives an instruction four new results in one register.
    fn whole(&mut self, i: &mut Inst) {
        self.c.begin();
        let bundle = self.c.current();
        self.c.end();
        let new: Vec<u32> = (0..4).map(|_| self.c.register()).collect();
        for (t, r) in i.to.iter().zip(&new) {
            if let To::Reg(old) = t {
                self.renamed.insert(V::Reg(*old), V::Reg(*r));
            }
        }
        i.to = new.into_iter().map(To::Reg).collect();
        i.bundle = bundle;
    }
    fn circle(&mut self, i: &Inst) {
        let Arg::One(angle) = i.args[0] else { unreachable!() };
        // The instruction only knows angles from -pi to pi.
        let turns = self.row(nine::MAD, &[vec![angle, float(0.5 / PI).into(), float(0.5).into()]]);
        let part = self.row(nine::FRC, &[turns]);
        let angle = self.row(nine::MAD, &[vec![part[0], float(2.0 * PI).into(), float(-PI).into()]]);
        let mut new = Inst { op: nine::SINCOS, to: vec![i.to[1], i.to[0]], args: vec![Arg::One(angle[0])], ..i.clone() };
        if self.is_2 {
            // D3DSINCOSCONST1 and 2 from d3d9types.h
            const FIRST: [f32; 4] = [-1.550_099_2e-6, -2.170_138_9e-5, 0.002_604_166_7, 0.000_260_416_68];
            const SECOND: [f32; 4] = [-0.020_833_334, -0.125, 1.0, 0.5];
            new.args.extend([FIRST, SECOND].map(|all| Arg::Vector(all.iter().map(|f| float(*f).into()).collect())));
        }
        self.whole(&mut new);
        self.c.nodes.push(Node::Inst(new));
    }
}

// --- Registers ---

/// A variable of the program that the shader uses.
struct Used<'a> {
    name: Rc<str>,
    variable: &'a Variable,
    global: usize,
    /// D3DXREGISTER_SET
    set: u32,
    register: u32,
    count: u32,
    /// For a sampler, its D3DXPARAMETER_TYPE.
    shape: u32,
}
mod set {
    pub const BOOL: u32 = 0;
    pub const FLOAT: u32 = 2;
    pub const SAMPLER: u32 = 3;
}
fn has_truth_register(v: &Variable) -> bool {
    matches!(v.register.place, Some(('b', _)))
}
/// Where the variables are: for each vector of a buffer its register.
struct Registers<'a> {
    used: Vec<Used<'a>>,
    vectors: HashMap<(u16, u32), (u32, u32)>,
    /// The first constant that is free.
    end: u32,
}
/// Each part of an array of structures, a matrix or anything else begins with a register of its own.
fn find_registers<'a>(nodes: &[Node], program: &'a Program) -> Registers<'a> {
    let mut vectors: HashMap<(u16, u32), (usize, u32)> = HashMap::new();
    for (b, buffer) in program.buffers.iter().enumerate() {
        for (v, at) in layout::places(program, buffer, true) {
            let count = layout::size(&program.globals[v].variable.ty, true).div_ceil(16);
            vectors.extend((0..count).map(|i| ((b as u16, at / 16 + i), (v, i))));
        }
    }
    // How many vectors of each variable are used
    let mut counts: BTreeMap<usize, u32> = BTreeMap::new();
    let mut note = |buffer: u16, vector: u32, is_all: bool| {
        let (v, i) = vectors[&(buffer, vector)];
        let n = if is_all { layout::size(&program.globals[v].variable.ty, true).div_ceil(16) } else { i + 1 };
        let count = counts.entry(v).or_default();
        *count = n.max(*count);
    };
    each(nodes, &mut |n| match n {
        Node::Inst(i) => {
            sources(i).for_each(|v| if let V::Buffer(b, vector, _) = v { note(b, vector.into(), false) });
            i.args.iter().for_each(|a| if let Arg::Chosen(Many::Buffer(b), vector, ..) = a { note(*b, *vector, true) });
        }
        Node::If(V::Buffer(b, vector, _), ..) => note(*b, (*vector).into(), false),
        _ => {}
    });
    let mut used = Vec::new();
    let mut taken: Vec<(u32, u32, u32)> = Vec::new();
    // Those with a wish come first, and then the largest ones.
    let mut order: Vec<(usize, u32)> = counts.into_iter().collect();
    order.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    for has_wish in [true, false] {
        for (v, count) in &order {
            let variable = &*program.globals[*v].variable;
            let set = if has_truth_register(variable) { set::BOOL } else { set::FLOAT };
            let wish = variable.register.place.filter(|(l, _)| matches!(l, 'c' | 'b')).map(|(_, n)| n);
            if wish.is_some() != has_wish {
                continue;
            }
            let is_free = |n: &u32| taken.iter().all(|(s, at, len)| *s != set || n + count <= *at || *n >= at + len);
            let register = wish.unwrap_or_else(|| (0..).find(is_free).unwrap());
            taken.push((set, register, *count));
            used.push(Used { name: variable.name.clone(), variable, global: *v, set, register, count: *count, shape: 0 });
        }
    }
    let of = |v: usize| used.iter().find(|u| u.global == v);
    let vectors = vectors.iter().filter_map(|(k, (v, i))| {
        let u = of(*v)?;
        Some((*k, (if u.set == set::BOOL { kind::BOOL } else { kind::CONSTANT }, u.register + i)))
    }).collect();
    let end = taken.iter().filter(|t| t.0 == set::FLOAT).map(|t| t.1 + t.2).max().unwrap_or(0);
    Registers { used, vectors, end }
}

// --- Writing ---

struct Writer<'a> {
    places: HashMap<u32, (u32, u8)>,
    vectors: &'a HashMap<(u16, u32), (u32, u32)>,
    inputs: HashMap<u8, u32>,
    outputs: HashMap<u8, u32>,
    /// For each sampler among the resources its first register.
    samplers: HashMap<u32, u32>,
    /// Constants with known numbers, which begin with this register.
    first_known: u32,
    known: Vec<Vec<u32>>,
    /// What the address register has.
    address: Option<V>,
    has_loops: bool,
    out: Vec<u32>,
}
const ALL: u32 = 15 << 16;
const SAME: u32 = 0b11_10_01_00 << 16;

impl Writer<'_> {
    fn put(&mut self, op: u32, operands: &[u32]) {
        self.out.push(op & !OLD | (operands.len() as u32) << 24);
        self.out.extend(operands);
    }
    /// The register for these numbers, and the component for each of them.
    fn constant(&mut self, all: [Option<u32>; 4]) -> (u32, [u8; 4]) {
        let mut wanted: Vec<u32> = all.iter().flatten().copied().collect();
        wanted.sort_unstable();
        wanted.dedup();
        let missing = |row: &Vec<u32>| wanted.iter().filter(|w| !row.contains(w)).count();
        let found = self.known.iter().position(|row| missing(row) + row.len() <= 4);
        let n = found.unwrap_or_else(|| {
            self.known.push(Vec::new());
            self.known.len() - 1
        });
        let row = &mut self.known[n];
        for w in wanted {
            if !row.contains(&w) {
                row.push(w);
            }
        }
        let places = all.map(|b| b.map_or(0, |b| row.iter().position(|r| *r == b).unwrap() as u8));
        (register(kind::CONSTANT, self.first_known + n as u32), places)
    }
    /// A source whose component `c` is the number `all[c]`. None stands for one that does not matter.
    fn source(&mut self, all: [Option<Src>; 4]) -> u32 {
        let first = *all.iter().flatten().next().expect("a source without numbers");
        let (token, components) = match first.v {
            V::Bits(_) => self.constant(all.map(|s| s.and_then(|s| s.v.bits()))),
            _ => {
                let token = match first.v {
                    V::Reg(r) => register(kind::TEMP, self.places[&r].0),
                    V::In(_, _, n, _) => self.inputs[&n],
                    V::Buffer(b, vector, _) => {
                        let (kind, n) = self.vectors[&(b, vector.into())];
                        register(kind, n)
                    }
                    V::Bits(_) => unreachable!(),
                };
                let component = |s: Src| match s.v {
                    V::Reg(r) => self.places[&r].1,
                    V::In(_, _, _, c) | V::Buffer(_, _, c) => c,
                    V::Bits(_) => 0,
                };
                (token, all.map(|s| s.map_or(0, component)))
            }
        };
        token | swizzle(components, all.map(|s| s.is_some())) | match (first.negate, first.absolute) {
            (false, false) => 0,
            (true, false) => 1 << 24,
            (false, true) => 11 << 24,
            (true, true) => 12 << 24,
        }
    }
    fn vector(&mut self, all: &[Src]) -> u32 {
        let mut list = [None; 4];
        list.iter_mut().zip(all).for_each(|(to, s)| *to = Some(*s));
        self.source(list)
    }
    fn destination(&self, to: &[To]) -> u32 {
        let (mut token, mut mask) = (0, 0);
        for t in to {
            match t {
                To::Reg(r) => {
                    let (n, c) = self.places[r];
                    (token, mask) = (register(kind::TEMP, n), mask | 1 << c);
                }
                To::Out(n, c) => (token, mask) = (self.outputs[n], mask | 1 << c),
                _ => {}
            }
        }
        token | mask << 16
    }
    fn by_component(&mut self, group: &[&Inst]) {
        const SATURATE: u32 = 1 << 20;
        let first = group[0];
        let to: Vec<To> = group.iter().map(|i| i.to[0]).collect();
        let to = self.destination(&to) | if first.saturate { SATURATE } else { 0 };
        let component = |i: &Inst| component_of(&self.places, i.to[0]).unwrap() as usize;
        let components: Vec<usize> = group.iter().map(|i| component(i)).collect();
        if let Arg::Chosen(Many::Buffer(b), vector, _, index) = first.args[0] {
            const RELATIVE: u32 = 1 << 13;
            let (kind, n) = self.vectors[&(b, vector)];
            let mut from = ([0; 4], [false; 4]);
            for (i, c) in group.iter().zip(&components) {
                let Arg::Chosen(_, _, component, _) = i.args[0] else { unreachable!() };
                (from.0[*c], from.1[*c]) = (component, true);
            }
            let address = register(kind::ADDRESS, 0);
            if self.address != Some(index.v) {
                let index_source = self.source([Some(index); 4]);
                self.put(nine::MOVA, &[address | 1 << 16, index_source]);
            }
            self.put(nine::MOV, &[to, register(kind, n) | RELATIVE | swizzle(from.0, from.1), address]);
            self.address = Some(index.v);
        } else {
            let mut operands = vec![to];
            for n in 0..first.args.len() {
                let mut all = [None; 4];
                for (i, c) in group.iter().zip(&components) {
                    if let Arg::One(s) = i.args[n] {
                        all[*c] = Some(s);
                    }
                }
                operands.push(self.source(all));
            }
            self.put(first.op, &operands);
        }
        self.forget(&to_registers(group.iter().copied()));
    }
    /// The address register no longer has the number of a register that is written again.
    fn forget(&mut self, written: &[u32]) {
        if let Some(V::Reg(r)) = self.address {
            if written.iter().any(|w| self.places[w] == self.places[&r]) {
                self.address = None;
            }
        }
    }
    fn single(&mut self, i: &Inst) {
        let mut operands = Vec::new();
        if !i.to.is_empty() {
            operands.push(self.destination(&i.to));
        }
        for a in &i.args {
            operands.push(match a {
                Arg::One(s) => self.source([Some(*s); 4]),
                Arg::Vector(all) if i.op == nine::KILL => self.vector(all) & !(0xff << 16) | ALL,
                Arg::Vector(all) => self.vector(all),
                Arg::Resource(id) => register(kind::SAMPLER, self.samplers[&(id >> 16)] + (id & 0xffff)) | SAME,
                _ => unreachable!("an operand that model 3 does not have"),
            });
        }
        // The gradients come behind the sampler, as they do here already.
        self.put(i.op | i.flags, &operands);
        self.forget(&to_registers(std::iter::once(i)));
    }
    fn nodes(&mut self, nodes: &[Node]) {
        let mut at = 0;
        while at < nodes.len() {
            match &nodes[at] {
                Node::Inst(i) if is_by_component(i) => {
                    let mut group = vec![i];
                    // These give one number to all components.
                    let is_lonely = matches!(i.op, nine::RCP | nine::RSQ | nine::EXP | nine::LOG);
                    while let (false, Some(Node::Inst(next))) = (is_lonely, nodes.get(at + group.len())) {
                        if !is_by_component(next) || !joins(&self.places, &group, next) {
                            break;
                        }
                        group.push(next);
                    }
                    self.by_component(&group);
                    at += group.len();
                    continue;
                }
                Node::Inst(i) => self.single(i),
                Node::If(c, a, b) => {
                    let is_truth = matches!(c, V::Buffer(b, n, _) if self.vectors[&(*b, (*n).into())].0 == kind::BOOL);
                    let condition = self.source([Some((*c).into()); 4]);
                    let (mut a, mut b) = (a, b);
                    if is_truth {
                        self.put(nine::IF_BOOL, &[condition | SAME]);
                    } else {
                        let zero = self.source([Some(ZERO.into()); 4]);
                        let mut comparison = nine::DIFFERS;
                        if a.is_empty() {
                            (a, b, comparison) = (b, a, nine::EQUALS);
                        }
                        if let ([Node::Break], []) = (&a[..], &b[..]) {
                            self.put(nine::BREAK_IF | comparison, &[condition, zero]);
                            at += 1;
                            continue;
                        }
                        self.put(nine::IF | comparison, &[condition, zero]);
                    }
                    self.address = None;
                    self.nodes(a);
                    if !b.is_empty() {
                        self.put(nine::ELSE, &[]);
                        self.address = None;
                        self.nodes(b);
                    }
                    self.put(nine::ENDIF, &[]);
                    self.address = None;
                }
                Node::Loop(a) => {
                    // More rounds than this are not possible.
                    self.has_loops = true;
                    self.put(nine::REP, &[register(kind::INTEGER, 0) | SAME]);
                    self.address = None;
                    self.nodes(a);
                    self.put(nine::ENDREP, &[]);
                    self.address = None;
                }
                Node::Break => self.put(nine::BREAK, &[]),
                Node::Continue => unreachable!("replaced before"),
            }
            at += 1;
        }
    }
}
fn to_registers<'a>(all: impl Iterator<Item = &'a Inst>) -> Vec<u32> {
    all.flat_map(|i| &i.to).filter_map(|t| if let To::Reg(r) = t { Some(*r) } else { None }).collect()
}
fn swizzle(components: [u8; 4], is_used: [bool; 4]) -> u32 {
    let mut last = (0..4).find(|i| is_used[*i]).map_or(0, |i| components[i]);
    (0..4).fold(0, |all, i| {
        if is_used[i] {
            last = components[i];
        }
        all | u32::from(last) << (16 + i * 2)
    })
}
fn is_by_component(i: &Inst) -> bool {
    i.to.len() == 1 && !matches!(i.op, nine::DP3 | nine::DP4)
}

/// The usage that a name stands for, and its number.
fn usage(name: &str, index: u32) -> Option<(u32, u32)> {
    let upper = name.to_ascii_uppercase();
    (0..14).find(|n| usage_name(*n) == upper).map(|n| (n, index))
}
/// Gives the values that come in or go out their registers, and declares them.
/// `read` are the components that the code reads of a register.
fn declare(c: &Compiled, parts: &[Part], is_input: bool, read: &HashMap<u8, u8>, out: &mut Vec<u32>) -> Result<HashMap<u8, u32>> {
    let (is_pixel, is_2) = (c.target.stage == Stage::Pixel, c.target.major < 3);
    let mut all = HashMap::new();
    let mut declare = |what: u32, register: u32, mask: u8| out.extend([nine::DCL | 2 << 24, 1 << 31 | what, register | u32::from(mask) << 16]);
    let mut next = 0;
    for p in parts.iter().filter(|p| p.special == 0) {
        let mask = match (is_input, read.get(&(p.register as u8))) {
            (true, None) => continue,
            (true, Some(read)) if is_pixel => *read,
            (true, _) => 15,
            (false, _) => p.mask,
        };
        let what = usage(&p.name, p.index);
        let name = p.name.to_ascii_uppercase();
        let token = match (is_pixel, is_input, is_2) {
            (true, true, false) if name == "VPOS" || name == "VFACE" => {
                let token = register(kind::MISC, (name == "VFACE") as u32);
                declare(0, token, if name == "VFACE" { 15 } else { mask });
                Some(token)
            }
            (true, true, true) => match &*name {
                "TEXCOORD" => Some(register(kind::ADDRESS, p.index)),
                "COLOR" => Some(register(kind::INPUT, p.index)),
                _ => None,
            }.inspect(|token| declare(0, *token, mask)),
            (true, false, _) => match &*name {
                "COLOR" => Some(register(kind::COLOR_OUT, p.index)),
                "DEPTH" => Some(register(kind::DEPTH_OUT, 0)),
                _ => None,
            },
            (false, false, true) => match &*name {
                "POSITION" => Some(register(kind::RASTER_OUT, 0)),
                "FOG" => Some(register(kind::RASTER_OUT, 1)),
                "PSIZE" => Some(register(kind::RASTER_OUT, 2)),
                "COLOR" => Some(register(kind::COLOR_VARYING, p.index)),
                "TEXCOORD" => Some(register(kind::OUTPUT, p.index)),
                _ => None,
            },
            _ => what.map(|(usage, index)| {
                let token = register(if is_input { kind::INPUT } else { kind::OUTPUT }, next);
                next += 1;
                declare(usage | index << 16, token, mask);
                token
            }),
        };
        let Some(token) = token else {
            let way = if is_input { "input" } else { "output" };
            let stage = if is_pixel { "ps" } else { "vs" };
            return error(Spot::default(), format!("invalid {stage}_{}_0 {way} semantic '{}{}'", c.target.major, p.name, p.index));
        };
        all.insert(p.register as u8, token);
    }
    Ok(all)
}

/// Puts the finished shader together.
pub fn write(mut c: Compiled, program: &Program, values: &HashMap<usize, Vec<u8>>) -> Result<Vec<u8>> {
    let (t, spot) = (c.target, Spot::default());
    let (is_pixel, is_2) = (t.stage == Stage::Pixel, t.major < 3);
    let nodes = std::mem::take(&mut c.phases[0].nodes);
    let mut truths = HashMap::new();
    for (b, buffer) in program.buffers.iter().enumerate() {
        for (v, at) in layout::places(program, buffer, true) {
            let variable = &program.globals[v].variable;
            if matches!(variable.register.place, Some(('i', _))) {
                return error(variable.spot, "variables in the registers of whole numbers are not supported");
            }
            if has_truth_register(variable) {
                truths.extend((0..variable.ty.count() as u16).map(|i| (V::Buffer(b as u16, at as u16 / 16 + i, 0), None)));
            }
        }
    }
    let resources = &mut c.resources;
    let mut translator = Translator { c: &mut c.code, resources, is_pixel, is_2, renamed: HashMap::new(), truths, spot };
    let mut nodes = translator.nodes(nodes)?;
    // Truth values can only be asked for. Where one is calculated with, a register gets it at the beginning.
    let truths = translator.truths.into_iter().filter_map(|(k, v)| Some((k, v?)));
    for (from, to) in truths.collect::<Vec<_>>() {
        let V::Reg(r) = to else { unreachable!() };
        let set = |f: f32| {
            let args = vec![Arg::One(float(f).into())];
            Node::Inst(Inst { op: nine::MOV, to: vec![To::Reg(r)], args, saturate: false, flags: 0, offset: [0; 3], bundle: 0 })
        };
        nodes.splice(0..0, [set(0.0), Node::If(from, vec![set(1.0)], Vec::new())]);
    }
    let mut homes = HashMap::new();
    gather(&mut nodes, &mut c.code, &mut homes);
    // That has added instructions with the number of model 4.
    change(&mut nodes, &mut |i| if i.op == MOV { i.op = nine::MOV });
    let (places, count) = allocate(&nodes, &homes);
    let registers = find_registers(&nodes, program);
    let mut used = registers.used;

    let mut declared = Vec::new();
    let mut read: HashMap<u8, u8> = HashMap::new();
    let mut note = |v: V| if let V::In(_, _, n, c) = v { *read.entry(n).or_default() |= 1 << c };
    let mut sampled: Vec<u32> = Vec::new();
    each(&nodes, &mut |n| match n {
        Node::Inst(i) => {
            sources(i).for_each(&mut note);
            sampled.extend(i.args.iter().filter_map(|a| if let Arg::Resource(id) = a { Some(id >> 16) } else { None }));
        }
        Node::If(c, ..) => note(*c),
        _ => {}
    });
    let inputs = declare(&c, &c.inputs, true, &read, &mut declared)?;
    let outputs = declare(&c, &c.outputs, false, &read, &mut declared)?;
    sampled.sort_unstable_by_key(|n| (c.resources[*n as usize].global, *n));
    sampled.dedup();
    let samplers = find_samplers(&c, &sampled, &nodes, program, &mut used, &mut declared);

    let mut w = Writer {
        places, vectors: &registers.vectors, inputs, outputs, samplers, first_known: registers.end, known: Vec::new(), address: None,
        has_loops: false, out: Vec::new(),
    };
    w.nodes(&nodes);
    let constants = registers.end + w.known.len() as u32;
    // The original lets vertex shaders have more than most devices do.
    let most_constants = if !is_pixel { 2048 } else if is_2 { 32 } else { 224 };
    if constants > most_constants {
        return error(spot, format!("the shader needs {constants} constant registers, and there are only {most_constants}"));
    }
    const MOST_REGISTERS: u32 = 32;
    if count > MOST_REGISTERS {
        return error(spot, format!("the shader needs {count} registers, and there are only {MOST_REGISTERS}"));
    }
    let version = if is_pixel { 0xffff_0000 } else { 0xfffe_0000 } | t.major.max(2) << 8 | t.minor;
    let about = table(&used, values, version, &format!("{}_{}_{}", if is_pixel { "ps" } else { "vs" }, t.major.max(2), t.minor));
    let mut words = vec![version, nine::COMMENT | (about.len() as u32 / 4) << 16];
    words.extend(about.chunks(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])));
    for (n, row) in w.known.iter().enumerate() {
        words.extend([nine::DEFINE | 5 << 24, register(kind::CONSTANT, w.first_known + n as u32) | ALL]);
        words.extend((0..4).map(|i| row.get(i).copied().unwrap_or(0)));
    }
    if w.has_loops {
        words.extend([nine::DEFINE_INTEGER | 5 << 24, register(kind::INTEGER, 0) | ALL, 255, 0, 0, 0]);
    }
    words.extend(declared);
    words.extend(w.out);
    words.push(nine::END);
    Ok(words.iter().flat_map(|w| w.to_le_bytes()).collect())
}
/// Whether this is a texture of newer shaders together with its sampler.
fn is_pair(r: &Resource) -> bool {
    letter(&r.ty) == 't'
}
/// What a sampler reads, as D3DSAMPLER_TEXTURE_TYPE. The texture that was taken together with it tells that.
fn shape_of(c: &Compiled, r: &Resource) -> u32 {
    let is_it = |t: &&Resource| t.is_implied && t.global == r.global;
    let texture = if is_pair(r) { Some(r) } else { c.resources.iter().find(is_it) };
    match texture.map(|r| &r.ty) {
        Some(Object::Texture { shape: Shape::Cube, .. }) => 3,
        Some(Object::Texture { shape: Shape::D3, .. }) => 4,
        _ => 2,
    }
}
fn change(nodes: &mut [Node], f: &mut impl FnMut(&mut Inst)) {
    for n in nodes {
        match n {
            Node::Inst(i) => f(i),
            Node::If(_, a, b) => {
                change(a, f);
                change(b, f);
            }
            Node::Loop(a) => change(a, f),
            _ => {}
        }
    }
}
/// Gives the samplers their registers. The declarations say what kind of texture belongs to them.
fn find_samplers<'a>(
    c: &Compiled, sampled: &[u32], nodes: &[Node], program: &'a Program, used: &mut Vec<Used<'a>>, declared: &mut Vec<u32>,
) -> HashMap<u32, u32> {
    let mut all: HashMap<u32, u32> = HashMap::new();
    let mut taken: Vec<(u32, u32)> = Vec::new();
    for has_wish in [true, false] {
        for n in sampled {
            let r = &c.resources[*n as usize];
            let wish = r.register.place.filter(|(l, _)| *l == 's' || is_pair(r)).map(|(_, n)| n);
            if wish.is_some() != has_wish {
                continue;
            }
            let is_free = |n: &u32| taken.iter().all(|(at, len)| n + r.count <= *at || *n >= at + len);
            let at = wish.unwrap_or_else(|| (0..).find(is_free).unwrap());
            taken.push((at, r.count));
            all.insert(*n, at);
            let variable = &*program.globals[r.global].variable;
            // D3DXPT_SAMPLER2D and the like, or D3DXPT_TEXTURE2D for a texture that has a sampler
            let first = if is_pair(r) { 7 } else { 12 };
            let shape = first + [0, 2, 1][shape_of(c, r) as usize - 2];
            used.push(Used { name: r.name.clone(), variable, global: r.global, set: set::SAMPLER, register: at, count: r.count, shape });
        }
    }
    let mut numbers: Vec<u32> = Vec::new();
    each(nodes, &mut |n| {
        if let Node::Inst(i) = n {
            numbers.extend(i.args.iter().filter_map(|a| if let Arg::Resource(id) = a { Some(*id) } else { None }));
        }
    });
    numbers.sort_by_key(|id| all[&(id >> 16)] + (id & 0xffff));
    numbers.dedup();
    for id in numbers {
        let texture = shape_of(c, &c.resources[(id >> 16) as usize]);
        let token = register(kind::SAMPLER, all[&(id >> 16)] + (id & 0xffff));
        declared.extend([nine::DCL | 2 << 24, 1 << 31 | texture << 27, token | ALL]);
    }
    all
}

// --- What the shader says about itself ---

/// D3DXSHADER_CONSTANTTABLE with everything that belongs to it. Places in it are counted from the word behind `CTAB`.
fn table(used: &[Used], values: &HashMap<usize, Vec<u8>>, version: u32, target: &str) -> Vec<u8> {
    let mut out: Vec<u8> = vec![0; 28 + used.len() * 20];
    fn name(out: &mut Vec<u8>, name: &str) -> u32 {
        let at = out.len();
        out.extend(name.as_bytes());
        out.push(0);
        // What the original fills gaps with
        while out.len() % 4 != 0 {
            out.push(0xab);
        }
        at as u32
    }
    fn words(out: &mut Vec<u8>, words: &[u32]) -> u32 {
        let at = out.len();
        out.extend(words.iter().flat_map(|w| w.to_le_bytes()));
        at as u32
    }
    /// D3DXSHADER_TYPEINFO
    fn ty(out: &mut Vec<u8>, t: &Type, sampler: u32) -> u32 {
        let (inner, elements) = t.innermost();
        let (class, kind, rows, columns, members) = match inner {
            Type::Num(n) => {
                let class = match n.form {
                    Form::Scalar => 0,
                    Form::Vector => 1,
                    Form::Matrix if n.by_rows => 2,
                    Form::Matrix => 3,
                };
                let kind = match n.base {
                    Base::Bool => 1,
                    Base::Int | Base::Uint => 2,
                    Base::Float => 3,
                };
                (class, kind, n.rows, n.columns, Vec::new())
            }
            Type::Struct(s) => {
                let members: Vec<[u32; 2]> = s.members.iter().map(|m| [name(out, &m.name), ty(out, &m.ty, 0)]).collect();
                (5, 0, 1, inner.count() as u32, members)
            }
            _ => (4, sampler, 1, if sampler < 10 { 4 } else { 1 }, Vec::new()),
        };
        let first = if members.is_empty() { 0 } else { words(out, &members.concat()) };
        words(out, &[class | kind << 16, rows | columns << 16, elements.max(1) | (members.len() as u32) << 16, first])
    }
    let mut used: Vec<&Used> = used.iter().collect();
    used.sort_by(|a, b| a.name.cmp(&b.name));
    for (i, u) in used.iter().enumerate() {
        let text = name(&mut out, &u.name);
        let kind = ty(&mut out, &u.variable.ty, u.shape);
        let value = values.get(&u.global).filter(|_| u.set == set::FLOAT).map_or(0, |v| {
            let mut v = v.clone();
            v.resize(u.count as usize * 16, 0);
            let at = out.len() as u32;
            out.extend(v);
            at
        });
        let info = [text, u.set | u.register << 16, u.count, kind, value];
        let at = 28 + i * 20;
        out[at..at + 20].copy_from_slice(&info.map(u32::to_le_bytes).concat());
    }
    let target = name(&mut out, target);
    let creator = name(&mut out, "Gunnlod HLSL Compiler");
    let head = [28, creator, version, used.len() as u32, if used.is_empty() { 0 } else { 28 }, 0, target];
    out[..28].copy_from_slice(&head.map(u32::to_le_bytes).concat());
    [b"CTAB".to_vec(), out].concat()
}
