//! The code between the text and the finished shader. Every instruction works on single numbers, as the numbers of the
//! instructions of model 4 say. Four of them that do the same in a row share a bundle. Their results get a register
//! together, and the writer makes one instruction out of them.
//!
//! What is known already is calculated right away, so much of a shader disappears before it gets here.
use crate::op::*;
use std::collections::HashMap;

/// A single number. All but registers stay the same while the shader runs, and most registers are written once.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum V {
    Bits(u32),
    Reg(u32),
    /// The number of the kind of register, the vertex or NONE, the register, and the component.
    In(u8, u8, u8, u8),
    /// The number in the list of buffers, the vector, and the component.
    Buffer(u16, u16, u8),
}
pub const NO_VERTEX: u8 = 0xff;
pub const ZERO: V = V::Bits(0);
pub const YES: V = V::Bits(u32::MAX);
pub fn float(f: f32) -> V {
    V::Bits(f.to_bits())
}
impl V {
    pub fn bits(self) -> Option<u32> {
        match self {
            V::Bits(b) => Some(b),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Src {
    pub v: V,
    pub negate: bool,
    pub absolute: bool,
}
impl From<V> for Src {
    fn from(v: V) -> Src {
        Src { v, negate: false, absolute: false }
    }
}
impl std::ops::Neg for Src {
    type Output = Src;
    fn neg(self) -> Src {
        Src { negate: !self.negate, ..self }
    }
}
pub fn minus(v: V) -> Src {
    -Src::from(v)
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum To {
    Nothing,
    Reg(u32),
    /// The register and the component.
    Out(u8, u8),
    /// A register without a number, such as the depth.
    Special(u8),
    /// A table, the register in it, and the component.
    Table(u16, u16, u8),
}
/// Places that a calculated number chooses from.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Many {
    /// Vectors of a buffer.
    Buffer(u16),
    Table(u16),
    /// The constants that are part of the shader.
    Constants,
    /// The number chooses the vertex. The kind of register, and the register.
    Vertices(u8, u8),
}
#[derive(Clone, PartialEq, Debug)]
pub enum Arg {
    One(Src),
    /// Up to four numbers of one register.
    Vector(Vec<Src>),
    /// The first vector, the component, and what is added to the vector.
    Chosen(Many, u32, u8, Src),
    /// The number in the list of resources in the upper half, and in its array in the lower one.
    Resource(u32),
    /// Memory that a group of threads shares.
    Shared(u32),
    Stream(u32),
    /// The register for pixels at their samples.
    Rasterizer,
}
#[derive(Clone, Debug)]
pub struct Inst {
    pub op: u32,
    pub to: Vec<To>,
    pub args: Vec<Arg>,
    pub saturate: bool,
    /// More bits for the first word of the instruction.
    pub flags: u32,
    /// Added to the coordinates of textures.
    pub offset: [i32; 3],
    pub bundle: u32,
}
#[derive(Clone, Debug)]
pub enum Node {
    Inst(Inst),
    /// The condition is a mask of all bits or none.
    If(V, Vec<Node>, Vec<Node>),
    Loop(Vec<Node>),
    Break,
    Continue,
}
/// Something with an effect other than its results.
fn has_effect(i: &Inst) -> bool {
    matches!(i.op, DISCARD | EMIT | CUT | EMITTHENCUT | EMIT_STREAM | CUT_STREAM | EMITTHENCUT_STREAM | SYNC
        | STORE_UAV_TYPED | STORE_RAW | STORE_STRUCTURED | ATOMIC_AND..=IMM_ATOMIC_UMIN)
        || i.to.iter().any(|t| matches!(t, To::Out(..) | To::Special(_)))
}

pub struct Code {
    pub nodes: Vec<Node>,
    pub registers: u32,
    bundles: u32,
    bundle: u32,
    /// Registers that only are another number with a sign.
    signs: HashMap<u32, Src>,
    /// For each table the registers and their components.
    pub tables: Vec<(u32, u32)>,
    pub constants: Vec<[u32; 4]>,
    /// Model 3 and older: everything is a float, and yes is 1.
    pub is_old: bool,
}
impl Code {
    pub fn new(is_old: bool) -> Code {
        Code {
            nodes: Vec::new(), registers: 0, bundles: 1, bundle: 0, signs: HashMap::new(), tables: Vec::new(), constants: Vec::new(),
            is_old,
        }
    }
    pub fn register(&mut self) -> u32 {
        self.registers += 1;
        self.registers - 1
    }
    /// The next up to four instructions belong together.
    pub fn begin(&mut self) {
        self.bundle = self.bundles;
        self.bundles += 1;
    }
    /// The number of the bundle that is open.
    pub fn current(&self) -> u32 {
        self.bundle
    }
    /// The next ones stand for themselves.
    pub fn end(&mut self) {
        self.bundle = 0;
    }
    pub fn push(&mut self, op: u32, to: Vec<To>, args: Vec<Arg>) -> &mut Inst {
        let bundle = self.bundle;
        self.nodes.push(Node::Inst(Inst { op, to, args, saturate: false, flags: 0, offset: [0; 3], bundle }));
        let Some(Node::Inst(i)) = self.nodes.last_mut() else { unreachable!() };
        i
    }
    /// An instruction with several results, which share a register.
    pub fn push_many(&mut self, op: u32, count: usize, args: Vec<Arg>) -> (Vec<V>, &mut Inst) {
        let registers: Vec<u32> = (0..count).map(|_| self.register()).collect();
        self.begin();
        let all = registers.iter().map(|r| V::Reg(*r)).collect();
        let bundle = self.bundle;
        self.end();
        let i = self.push(op, registers.iter().map(|r| To::Reg(*r)).collect(), args);
        i.bundle = bundle;
        (all, i)
    }
    pub fn truth(&self, yes: bool) -> V {
        match yes {
            false => ZERO,
            true if self.is_old => float(1.0),
            true => YES,
        }
    }
    pub fn copy(&mut self, v: V) -> V {
        let r = self.register();
        self.push(MOV, vec![To::Reg(r)], vec![Arg::One(v.into())]);
        V::Reg(r)
    }
    pub fn set(&mut self, to: To, v: V) {
        let from = self.signed(v.into());
        self.push(MOV, vec![to], vec![Arg::One(from)]);
    }
    fn signed(&self, s: Src) -> Src {
        let V::Reg(r) = s.v else { return s };
        match self.signs.get(&r) {
            Some(inner) if s.absolute => Src { v: inner.v, negate: s.negate, absolute: true },
            Some(inner) => Src { v: inner.v, negate: s.negate != inner.negate, absolute: inner.absolute },
            None => s,
        }
    }
    pub fn negated(&mut self, v: V) -> V {
        self.with_sign(Src { v, negate: true, absolute: false })
    }
    pub fn absolute(&mut self, v: V) -> V {
        self.with_sign(Src { v, negate: false, absolute: true })
    }
    fn with_sign(&mut self, s: Src) -> V {
        let s = self.signed(s);
        if let Some(b) = constant(s) {
            return V::Bits(b);
        }
        if !s.negate && !s.absolute {
            return s.v;
        }
        let r = self.register();
        self.push(MOV, vec![To::Reg(r)], vec![Arg::One(s)]);
        self.signs.insert(r, s);
        V::Reg(r)
    }
    /// Calculates one number.
    pub fn one(&mut self, op: u32, args: &[Src]) -> V {
        let takes_floats = matches!(op, ADD | MUL | MAD | DIV | MIN | MAX | LT | GE | EQ | NE | FRC | EXP | LOG | SQRT | RSQ | RCP
            | ROUND_NE..=ROUND_Z | FTOI | FTOU | DERIV_X | DERIV_Y | DERIV_X_COARSE..=DERIV_Y_FINE);
        let args: Vec<Src> = args.iter().map(|s| if takes_floats { self.signed(*s) } else { *s }).collect();
        if let Some(known) = self.known(op, &args) {
            return known;
        }
        let r = self.register();
        self.push(op, vec![To::Reg(r)], args.into_iter().map(Arg::One).collect());
        V::Reg(r)
    }
    pub fn saturate(&mut self, v: V) -> V {
        if let V::Bits(b) = v {
            return float(f32::from_bits(b).clamp(0.0, 1.0));
        }
        let from = self.signed(v.into());
        let r = self.register();
        self.push(MOV, vec![To::Reg(r)], vec![Arg::One(from)]).saturate = true;
        V::Reg(r)
    }
    fn plain(&mut self, s: Src) -> V {
        if s.negate || s.absolute { self.with_sign(s) } else { s.v }
    }
    /// The result, if it needs no instruction.
    fn known(&mut self, op: u32, args: &[Src]) -> Option<V> {
        let all: Vec<Option<u32>> = args.iter().map(|s| if op == IADD && s.negate { s.v.bits().map(u32::wrapping_neg) } else { constant(*s) }).collect();
        if let Some(bits) = all.iter().copied().collect::<Option<Vec<u32>>>() {
            if let Some(v) = self.calculate(op, &bits) {
                return Some(v);
            }
        }
        let is = |n: usize, f: f32| all.get(n).copied().flatten() == Some(f.to_bits());
        let is_zero = |n: usize| matches!(all.get(n).copied().flatten(), Some(0 | 0x8000_0000));
        let bits = |n: usize, b: u32| all.get(n).copied().flatten() == Some(b);
        match op {
            ADD if is_zero(0) => Some(self.plain(args[1])),
            ADD if is_zero(1) => Some(self.plain(args[0])),
            MUL if is_zero(0) || is_zero(1) => Some(ZERO),
            MUL if is(0, 1.0) => Some(self.plain(args[1])),
            MUL if is(1, 1.0) || false => Some(self.plain(args[0])),
            MUL if is(0, -1.0) => Some(self.plain(-args[1])),
            MUL if is(1, -1.0) => Some(self.plain(-args[0])),
            DIV if is(1, 1.0) => Some(self.plain(args[0])),
            MAD if is_zero(0) || is_zero(1) => Some(self.plain(args[2])),
            MAD if is(0, 1.0) => Some(self.one(ADD, &[args[1], args[2]])),
            MAD if is(1, 1.0) => Some(self.one(ADD, &[args[0], args[2]])),
            MAD if is_zero(2) => Some(self.one(MUL, &args[..2])),
            IADD if bits(0, 0) && !args[1].negate => Some(args[1].v),
            IADD if bits(1, 0) => Some(args[0].v),
            IMUL if bits(0, 0) || bits(1, 0) => Some(ZERO),
            IMUL if bits(0, 1) => Some(args[1].v),
            IMUL if bits(1, 1) => Some(args[0].v),
            AND if bits(0, 0) || bits(1, 0) => Some(ZERO),
            AND if bits(0, u32::MAX) => Some(args[1].v),
            AND if bits(1, u32::MAX) => Some(args[0].v),
            OR if bits(0, 0) => Some(args[1].v),
            OR if bits(1, 0) => Some(args[0].v),
            OR if bits(0, u32::MAX) || bits(1, u32::MAX) => Some(YES),
            ISHL | ISHR | USHR if bits(1, 0) => Some(args[0].v),
            MOVC if all[0].is_some() => Some(self.plain(args[if is_zero(0) { 2 } else { 1 }])),
            MOVC if args[1] == args[2] => Some(self.plain(args[1])),
            _ => None,
        }
    }
    fn calculate(&self, op: u32, a: &[u32]) -> Option<V> {
        let f = |n: usize| f32::from_bits(a[n]);
        let i = |n: usize| a[n] as i32;
        let yes = |b: bool| Some(self.truth(b));
        let value = |f: f32| Some(float(f));
        let whole = |n: u32| Some(V::Bits(n));
        match op {
            MOV => whole(a[0]),
            ADD => value(f(0) + f(1)),
            MUL => value(f(0) * f(1)),
            MAD => value(f(0) * f(1) + f(2)),
            DIV => value(f(0) / f(1)),
            MIN => value(f(0).min(f(1))),
            MAX => value(f(0).max(f(1))),
            LT => yes(f(0) < f(1)),
            GE => yes(f(0) >= f(1)),
            EQ => yes(f(0) == f(1)),
            NE => yes(f(0) != f(1)),
            FRC => value(f(0) - f(0).floor()),
            EXP => value(f(0).exp2()),
            LOG => value(f(0).log2()),
            SQRT => value(f(0).sqrt()),
            RSQ => value(1.0 / f(0).sqrt()),
            RCP => value(1.0 / f(0)),
            ROUND_NE => value(f(0).round_ties_even()),
            ROUND_NI => value(f(0).floor()),
            ROUND_PI => value(f(0).ceil()),
            ROUND_Z => value(f(0).trunc()),
            DERIV_X | DERIV_Y | DERIV_X_COARSE..=DERIV_Y_FINE => Some(ZERO),
            FTOI => whole(f(0) as i32 as u32),
            FTOU => whole(f(0) as u32),
            ITOF => value(i(0) as f32),
            UTOF => value(a[0] as f32),
            IADD => whole(a[0].wrapping_add(a[1])),
            IMUL => whole(a[0].wrapping_mul(a[1])),
            INEG => whole(a[0].wrapping_neg()),
            IMIN => whole(i(0).min(i(1)) as u32),
            IMAX => whole(i(0).max(i(1)) as u32),
            UMIN => whole(a[0].min(a[1])),
            UMAX => whole(a[0].max(a[1])),
            IEQ => yes(a[0] == a[1]),
            INE => yes(a[0] != a[1]),
            ILT => yes(i(0) < i(1)),
            IGE => yes(i(0) >= i(1)),
            ULT => yes(a[0] < a[1]),
            UGE => yes(a[0] >= a[1]),
            AND => whole(a[0] & a[1]),
            OR => whole(a[0] | a[1]),
            XOR => whole(a[0] ^ a[1]),
            NOT => whole(!a[0]),
            ISHL => whole(a[0] << (a[1] & 31)),
            ISHR => whole((i(0) >> (a[1] & 31)) as u32),
            USHR => whole(a[0] >> (a[1] & 31)),
            COUNTBITS => whole(a[0].count_ones()),
            BFREV => whole(a[0].reverse_bits()),
            _ => None,
        }
    }

    /// Divides whole numbers without a sign. The result and the rest.
    pub fn divide(&mut self, a: V, b: V) -> [V; 2] {
        if let (V::Bits(a), V::Bits(b)) = (a, b) {
            return [a.checked_div(b), a.checked_rem(b)].map(|n| V::Bits(n.unwrap_or(u32::MAX)));
        }
        let (quotient, rest) = (self.register(), self.register());
        let bundle = std::mem::take(&mut self.bundle);
        self.push(UDIV, vec![To::Reg(quotient), To::Nothing], vec![Arg::One(a.into()), Arg::One(b.into())]);
        self.push(UDIV, vec![To::Nothing, To::Reg(rest)], vec![Arg::One(a.into()), Arg::One(b.into())]);
        self.bundle = bundle;
        [V::Reg(quotient), V::Reg(rest)]
    }
    /// The sine and the cosine.
    pub fn circle(&mut self, v: V) -> [V; 2] {
        if let V::Bits(b) = v {
            return [float(f32::from_bits(b).sin()), float(f32::from_bits(b).cos())];
        }
        let from = self.signed(v.into());
        let [sine, cosine] = [self.register(), self.register()];
        let bundle = std::mem::take(&mut self.bundle);
        self.push(SINCOS, vec![To::Reg(sine), To::Nothing], vec![Arg::One(from)]);
        self.push(SINCOS, vec![To::Nothing, To::Reg(cosine)], vec![Arg::One(from)]);
        self.bundle = bundle;
        [V::Reg(sine), V::Reg(cosine)]
    }
    /// The sum of the products of two to four pairs.
    pub fn dot(&mut self, a: &[V], b: &[V]) -> V {
        let is_known = |v: &[V]| v.iter().all(|v| v.bits().is_some());
        let op = match a.len() {
            1 => return self.one(MUL, &[a[0].into(), b[0].into()]),
            2 => DP2,
            3 => DP3,
            _ => DP4,
        };
        // Not all old models have a product for two pairs.
        if is_known(a) && is_known(b) || self.is_old && a.len() == 2 || a.iter().chain(b).any(|v| matches!(v.bits(), Some(0))) {
            let mut sum = self.one(MUL, &[a[0].into(), b[0].into()]);
            for i in 1..a.len() {
                sum = self.one(MAD, &[a[i].into(), b[i].into(), sum.into()]);
            }
            return sum;
        }
        let args = [a, b].map(|list| Arg::Vector(list.iter().map(|v| self.signed((*v).into())).collect()));
        let r = self.register();
        self.push(op, vec![To::Reg(r)], args.into());
        V::Reg(r)
    }
}
fn constant(s: Src) -> Option<u32> {
    let bits = s.v.bits()?;
    let bits = if s.absolute { bits & !(1 << 31) } else { bits };
    Some(if s.negate { bits ^ 1 << 31 } else { bits })
}

// --- Cleaning up ---

pub fn each<'a>(nodes: &'a [Node], f: &mut impl FnMut(&'a Node)) {
    for n in nodes {
        f(n);
        match n {
            Node::If(_, a, b) => {
                each(a, f);
                each(b, f);
            }
            Node::Loop(a) => each(a, f),
            _ => {}
        }
    }
}
pub fn sources<'a>(i: &'a Inst) -> impl Iterator<Item = V> + 'a {
    i.args.iter().flat_map(|a| -> &[Src] {
        match a {
            Arg::One(s) | Arg::Chosen(.., s) => std::slice::from_ref(s),
            Arg::Vector(all) => all,
            _ => &[],
        }
    }).map(|s| s.v)
}
/// Removes everything whose results nobody needs.
pub fn clean(nodes: &mut Vec<Node>, registers: u32) {
    // Who writes each register, and each table
    let mut writers: HashMap<u32, Vec<&Inst>> = HashMap::new();
    let mut tables: HashMap<u16, Vec<&Inst>> = HashMap::new();
    let mut waiting: Vec<V> = Vec::new();
    let mut waiting_tables: Vec<u16> = Vec::new();
    let mut is_live = vec![false; registers as usize];
    let mut live_tables: Vec<u16> = Vec::new();
    fn note(i: &Inst, waiting: &mut Vec<V>, tables: &mut Vec<u16>) {
        waiting.extend(sources(i));
        for a in &i.args {
            if let Arg::Chosen(Many::Table(t), ..) = a {
                tables.push(*t);
            }
        }
    }
    each(nodes, &mut |n| match n {
        Node::Inst(i) => {
            for t in &i.to {
                match t {
                    To::Reg(r) => writers.entry(*r).or_default().push(i),
                    To::Table(t, ..) => tables.entry(*t).or_default().push(i),
                    _ => {}
                }
            }
            if has_effect(i) {
                note(i, &mut waiting, &mut waiting_tables);
            }
        }
        Node::If(c, ..) => waiting.push(*c),
        _ => {}
    });
    loop {
        if let Some(v) = waiting.pop() {
            let V::Reg(r) = v else { continue };
            if !std::mem::replace(&mut is_live[r as usize], true) {
                writers.get(&r).into_iter().flatten().for_each(|i| note(i, &mut waiting, &mut waiting_tables));
            }
        } else if let Some(t) = waiting_tables.pop() {
            if !live_tables.contains(&t) {
                live_tables.push(t);
                tables.get(&t).into_iter().flatten().for_each(|i| note(i, &mut waiting, &mut waiting_tables));
            }
        } else {
            break;
        }
    }
    drop((writers, tables));
    sweep(nodes, &is_live, &live_tables);
}
fn sweep(nodes: &mut Vec<Node>, is_live: &[bool], tables: &[u16]) {
    nodes.retain_mut(|n| match n {
        Node::Inst(i) => {
            let keeps_all = has_effect(i);
            let mut is_used = keeps_all;
            for t in &mut i.to {
                match *t {
                    To::Reg(r) if is_live[r as usize] => is_used = true,
                    To::Table(table, ..) if tables.contains(&table) => is_used = true,
                    To::Reg(_) | To::Table(..) => *t = To::Nothing,
                    _ => {}
                }
            }
            is_used
        }
        Node::If(_, a, b) => {
            sweep(a, is_live, tables);
            sweep(b, is_live, tables);
            !a.is_empty() || !b.is_empty()
        }
        Node::Loop(a) => {
            sweep(a, is_live, tables);
            true
        }
        _ => true,
    });
}

/// Gives each instruction that needs several numbers from one register such a register.
pub fn gather(nodes: &mut Vec<Node>, code: &mut Code, homes: &mut HashMap<u32, u32>) {
    // Which bundle a register belongs to
    each(nodes, &mut |n| {
        if let Node::Inst(i) = n {
            for t in &i.to {
                if let To::Reg(r) = t {
                    // Those that are written in several places belong to the first.
                    homes.entry(*r).or_insert(if i.bundle == 0 { u32::MAX - r } else { i.bundle });
                }
            }
        }
    });
    gather_in(nodes, code, homes);
}
fn gather_in(nodes: &mut Vec<Node>, code: &mut Code, homes: &mut HashMap<u32, u32>) {
    let mut out = Vec::with_capacity(nodes.len());
    for mut n in std::mem::take(nodes) {
        match &mut n {
            Node::If(_, a, b) => {
                gather_in(a, code, homes);
                gather_in(b, code, homes);
            }
            Node::Loop(a) => gather_in(a, code, homes),
            Node::Inst(i) => {
                for a in &mut i.args {
                    let Arg::Vector(all) = a else { continue };
                    if is_one_place(all, homes) {
                        continue;
                    }
                    code.begin();
                    for s in all.iter_mut() {
                        let r = code.register();
                        code.push(MOV, vec![To::Reg(r)], vec![Arg::One(*s)]);
                        homes.insert(r, code.bundle);
                        *s = V::Reg(r).into();
                    }
                    code.end();
                    out.append(&mut code.nodes);
                }
            }
            _ => {}
        }
        out.push(n);
    }
    *nodes = out;
}
/// Whether one operand can name all of these numbers.
pub fn is_one_place(all: &[Src], homes: &HashMap<u32, u32>) -> bool {
    let first = all[0];
    all.iter().all(|s| {
        let same_signs = (s.negate, s.absolute) == (first.negate, first.absolute);
        match (s.v, first.v) {
            (V::Bits(_), V::Bits(_)) => !s.negate && !s.absolute && !first.negate && !first.absolute,
            (V::Reg(a), V::Reg(b)) => same_signs && homes.get(&a) == homes.get(&b) && homes.contains_key(&a),
            (V::In(a, b, c, _), V::In(d, e, f, _)) => same_signs && (a, b, c) == (d, e, f),
            (V::Buffer(a, b, _), V::Buffer(c, d, _)) => same_signs && (a, b) == (c, d),
            _ => false,
        }
    })
}

/// Where each number of the code lives: the register and the component. Registers are used again when nobody needs
/// their contents any more.
pub fn allocate(nodes: &[Node], homes: &HashMap<u32, u32>) -> (HashMap<u32, (u32, u8)>, u32) {
    #[derive(Default)]
    struct Lives {
        /// The first and the last place for each register.
        spans: HashMap<u32, (u32, u32)>,
        at: u32,
        loops: Vec<(u32, u32)>,
    }
    fn walk(nodes: &[Node], l: &mut Lives) {
        fn touch(v: V, l: &mut Lives) {
            if let V::Reg(r) = v {
                let at = l.at;
                let span = l.spans.entry(r).or_insert((at, at));
                span.1 = at;
            }
        }
        for n in nodes {
            l.at += 1;
            match n {
                Node::Inst(i) => {
                    sources(i).for_each(|v| touch(v, l));
                    i.to.iter().for_each(|t| if let To::Reg(r) = t { touch(V::Reg(*r), l) });
                }
                Node::If(c, a, b) => {
                    touch(*c, l);
                    walk(a, l);
                    walk(b, l);
                    l.at += 1;
                }
                Node::Loop(a) => {
                    let start = l.at;
                    walk(a, l);
                    l.at += 1;
                    let end = l.at;
                    l.loops.push((start, end));
                }
                _ => {}
            }
        }
    }
    let mut lives = Lives::default();
    walk(nodes, &mut lives);
    // What goes into a loop or comes out of it stays for the whole of it. Inner loops come first in the list.
    for (start, end) in &lives.loops {
        for span in lives.spans.values_mut() {
            let (from, to) = *span;
            if from < *start && to >= *start {
                span.1 = to.max(*end);
            }
            if from >= *start && from <= *end && to > *end {
                span.0 = *start;
            }
        }
    }
    let mut groups: HashMap<u32, Vec<u32>> = HashMap::new();
    for r in lives.spans.keys() {
        groups.entry(homes.get(r).copied().unwrap_or(u32::MAX - r)).or_default().push(*r);
    }
    let mut groups: Vec<(u32, Vec<u32>)> = groups.into_values().map(|mut g| {
        g.sort_unstable();
        (g.iter().map(|r| lives.spans[r].0).min().unwrap(), g)
    }).collect();
    groups.sort();
    let mut free: Vec<[u32; 4]> = Vec::new();
    let mut places = HashMap::new();
    for (start, group) in groups {
        let fits = |ends: &[u32; 4]| ends.iter().filter(|e| **e < start).count() >= group.len();
        let register = free.iter().position(fits).unwrap_or_else(|| {
            free.push([0; 4]);
            free.len() - 1
        });
        let mut component = 0;
        for r in group {
            while free[register][component] >= start {
                component += 1;
            }
            free[register][component] = lives.spans[&r].1;
            places.insert(r, (register as u32, component as u8));
            component += 1;
        }
    }
    (places, free.len() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_numbers() {
        let mut c = Code::new(false);
        let (two, x) = (float(2.0), V::In(1, NO_VERTEX, 0, 0));
        assert_eq!(c.one(ADD, &[two.into(), minus(float(0.5))]), float(1.5));
        assert_eq!(c.one(MUL, &[x.into(), float(1.0).into()]), x);
        assert_eq!(c.one(IADD, &[V::Bits(3).into(), minus(V::Bits(5))]), V::Bits(-2i32 as u32));
        assert_eq!(c.one(LT, &[two.into(), float(3.0).into()]), YES);
        assert!(c.nodes.is_empty());
        let n = c.negated(x);
        assert_eq!(c.negated(n), x);
    }
    #[test]
    fn registers_are_used_again() {
        let mut c = Code::new(false);
        let x = V::In(1, NO_VERTEX, 0, 0);
        let mut v = x;
        for _ in 0..50 {
            c.begin();
            let all: Vec<V> = (0..4).map(|_| c.one(ADD, &[v.into(), x.into()])).collect();
            c.end();
            v = all[3];
        }
        c.push(MOV, vec![To::Out(0, 0)], vec![Arg::One(v.into())]);
        let mut nodes = std::mem::take(&mut c.nodes);
        clean(&mut nodes, c.registers);
        assert_eq!(nodes.len(), 51); // three of four had no use
        let mut homes = HashMap::new();
        gather(&mut nodes, &mut c, &mut homes);
        let (_, count) = allocate(&nodes, &homes);
        assert_eq!(count, 1);
    }
}
