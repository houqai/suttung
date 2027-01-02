//! Writes the code as the words of shader models 4 and 5. The format is described in d3d11TokenizedProgramFormat.hpp.
use super::code::*;
use super::entry::{file, Compiled, Part};
use super::lower::TEXTURE_BUFFERS;
use super::tree::*;
use crate::dxbc::{system, Stage};
use crate::op::*;
use std::collections::{BTreeMap, HashMap};

const SATURATE: u32 = 1 << 13;
const NOT_ZERO: u32 = 1 << 18;
const NULL: u32 = 13 << 12;

/// Where a resource or a buffer is bound.
#[derive(Clone, Copy, Debug)]
pub struct Bind {
    pub register: u32,
    pub space: u32,
    /// In model 5.1 instructions name the declaration.
    pub id: u32,
}
/// What a shader really uses, and where it is bound.
pub struct Binds {
    /// By the number of the resource.
    pub resources: BTreeMap<u32, Bind>,
    /// By the number of the buffer, with the count of vectors.
    pub buffers: BTreeMap<u16, (Bind, u32)>,
}
pub fn letter(o: &Object) -> char {
    match o {
        Object::Sampler | Object::Comparer => 's',
        Object::Texture { is_writable, .. } | Object::Bytes { is_writable, .. } => if *is_writable { 'u' } else { 't' },
        Object::Structured { access: Access::Read, .. } => 't',
        Object::Structured { .. } => 'u',
        _ => 't',
    }
}
/// Gives registers to everything that is used and has none. Those that the text gives stay free of others.
pub fn bind(c: &Compiled, program: &Program) -> Binds {
    let mut resources: Vec<u32> = Vec::new();
    let mut buffers: BTreeMap<u16, u32> = BTreeMap::new();
    let whole = |b: u16| {
        let places = super::layout::places(program, &program.buffers[b as usize], false);
        let end = places.iter().map(|(v, at)| at + super::layout::size(&program.globals[*v].variable.ty, false)).max().unwrap_or(0);
        end.div_ceil(16)
    };
    for phase in &c.phases {
        each(&phase.nodes, &mut |n| {
            let Node::Inst(i) = n else { return };
            for v in sources(i) {
                if let V::Buffer(b, vector, _) = v {
                    let size = buffers.entry(b).or_default();
                    *size = (*size).max(u32::from(vector) + 1);
                }
            }
            for a in &i.args {
                match a {
                    Arg::Resource(r) if !resources.contains(&(r >> 16)) => resources.push(r >> 16),
                    Arg::Chosen(Many::Buffer(b), ..) => {
                        buffers.insert(*b, whole(*b));
                    }
                    _ => {}
                }
            }
        });
        each(&phase.nodes, &mut |n| {
            if let Node::If(V::Buffer(b, vector, _), ..) = n {
                let size = buffers.entry(*b).or_default();
                *size = (*size).max(u32::from(*vector) + 1);
            }
        });
    }
    // Outputs of pixel shaders and writable resources share numbers before model 5.1.
    let targets = c.outputs.iter().filter(|p| p.register != u32::MAX).map(|p| p.register + 1).max().unwrap_or(0);
    let has_targets = c.target.stage == Stage::Pixel && (c.target.major, c.target.minor) < (5, 1);
    resources.sort_by_key(|n| {
        // Buffers made of textures come behind the textures. The textures of old samplers come first, in the order in
        // which the shader uses them.
        let r = &c.resources[*n as usize];
        (!r.is_implied, if r.is_implied { *n as usize } else { r.global }, letter(&r.ty))
    });
    struct Wish {
        letter: char,
        wanted: Option<u32>,
        space: u32,
        count: u32,
    }
    let wish = |letter: char, r: &Register, count: u32| {
        let wanted = r.place.filter(|(l, _)| *l == letter).map(|(_, n)| n);
        Wish { letter, wanted, space: r.space, count }
    };
    let mut wishes: Vec<Wish> = resources.iter().map(|r| {
        let r = &c.resources[*r as usize];
        wish(letter(&r.ty), &r.register, r.count)
    }).collect();
    wishes.extend(buffers.keys().map(|b| wish('b', &program.buffers[*b as usize].register, 1)));
    let mut taken: Vec<(char, u32, u32, u32)> = Vec::new();
    if has_targets && targets > 0 {
        taken.push(('u', 0, 0, targets));
    }
    for w in &wishes {
        if let Some(n) = w.wanted {
            taken.push((w.letter, w.space, n, w.count));
        }
    }
    let mut ids: HashMap<char, u32> = HashMap::new();
    let mut found = Vec::new();
    for w in &wishes {
        let register = w.wanted.unwrap_or_else(|| {
            let is_free = |n: u32| taken.iter().all(|(l, s, at, count)| (*l, *s) != (w.letter, w.space) || n + w.count <= *at || n >= at + count);
            let n = (0..).find(|n| is_free(*n)).unwrap();
            taken.push((w.letter, w.space, n, w.count));
            n
        });
        let id = ids.entry(w.letter).or_default();
        found.push(Bind { register, space: w.space, id: *id });
        *id += 1;
    }
    let of_buffers = found.split_off(resources.len());
    Binds {
        resources: resources.into_iter().zip(found).collect(),
        buffers: buffers.into_iter().zip(of_buffers).map(|((b, size), bind)| (b, (bind, size))).collect(),
    }
}

/// Instructions whose results each only depend on the same component of the sources.
fn is_by_component(op: u32) -> bool {
    matches!(op, ADD | AND | DERIV_X | DERIV_Y | DIV | EQ | EXP | FRC | FTOI | FTOU | GE | IADD | IEQ..=ISHR | ITOF | LOG | LT
        | MAD | MIN | MAX | MOV | MOVC | MUL | NE | NOT | OR | ROUND_NE..=RSQ | SQRT | ULT..=XOR
        | DERIV_X_COARSE..=DERIV_Y_FINE | RCP | F32TOF16 | F16TOF32 | COUNTBITS..=BFREV)
}

/// `places` say for each register which one it became, and the component.
pub fn component_of(places: &HashMap<u32, (u32, u8)>, t: To) -> Option<u8> {
    match t {
        To::Nothing => None,
        To::Reg(r) => Some(places[&r].1),
        To::Out(_, c) | To::Table(_, _, c) => Some(c),
        To::Special(_) => Some(0),
    }
}
/// Whether `b` can be done by the same instruction as the ones before it.
pub fn joins(places: &HashMap<u32, (u32, u8)>, group: &[&Inst], b: &Inst) -> bool {
    let a = group[0];
    if a.bundle == 0 || (a.bundle, a.op, a.saturate, a.flags) != (b.bundle, b.op, b.saturate, b.flags) || group.len() == 4 {
        return false;
    }
    let same_register = match (a.to[0], b.to[0]) {
        (To::Reg(x), To::Reg(y)) => places[&x].0 == places[&y].0,
        (To::Out(x, _), To::Out(y, _)) => x == y,
        (To::Table(x, r, _), To::Table(y, s, _)) => (x, r) == (y, s),
        _ => false,
    };
    // Nothing may be read that one of the others has just written.
    let is_written = |v: V| {
        let V::Reg(r) = v else { return false };
        group.iter().any(|i| matches!(i.to[0], To::Reg(w) if places[&w] == places[&r]))
    };
    let same_component = group.iter().any(|i| component_of(places, i.to[0]) == component_of(places, b.to[0]));
    same_register && !same_component && !sources(b).any(is_written) && a.args.iter().zip(&b.args).all(|(x, y)| match (x, y) {
        (Arg::One(x), Arg::One(y)) => {
            let signs = (x.negate, x.absolute) == (y.negate, y.absolute);
            match (x.v, y.v) {
                (V::Bits(_), V::Bits(_)) => true,
                (V::Reg(p), V::Reg(q)) => signs && places[&p].0 == places[&q].0,
                (V::In(a, b, c, _), V::In(d, e, f, _)) => signs && (a, b, c) == (d, e, f) && !is_single(a),
                (V::Buffer(a, b, _), V::Buffer(c, d, _)) => signs && (a, b) == (c, d),
                _ => false,
            }
        }
        (Arg::Chosen(a, b, _, i), Arg::Chosen(c, d, _, j)) => (a, b, i) == (c, d, j),
        _ => false,
    })
}

struct Writer<'a> {
    c: &'a Compiled,
    binds: &'a Binds,
    places: HashMap<u32, (u32, u8)>,
    homes: HashMap<u32, u32>,
    out: Vec<u32>,
    count: u32,
    is_51: bool,
}
/// One of the sources, for the components that an instruction asks for.
struct Operand {
    tokens: Vec<u32>,
}
/// A 4-component operand that picks with a swizzle.
fn swizzled(kind: u32, swizzle: [u8; 4], index: &[u32]) -> Operand {
    let s = swizzle.iter().enumerate().fold(0, |all, (i, c)| all | u32::from(*c) << (i * 2));
    let mut tokens = vec![2 | 1 << 2 | s << 4 | kind << 12 | (index.len() as u32) << 20];
    tokens.extend(index);
    Operand { tokens }
}
fn masked(kind: u32, mask: u8, index: &[u32]) -> Operand {
    let mut tokens = vec![2 | u32::from(mask) << 4 | kind << 12 | (index.len() as u32) << 20];
    tokens.extend(index);
    Operand { tokens }
}
fn bare(kind: u32, index: &[u32]) -> Operand {
    let mut tokens = vec![kind << 12 | (index.len() as u32) << 20];
    tokens.extend(index);
    Operand { tokens }
}
/// Registers of the processor that only have one number.
fn is_single(kind: u8) -> bool {
    matches!(kind, file::PRIMITIVE | file::DEPTH | file::COVERAGE | file::OUTPUT_POINT | file::INPUT_COVERAGE | file::THREAD_INDEX
        | file::GEOMETRY_INSTANCE | file::DEPTH_GREATER | file::DEPTH_LESS)
}

impl Writer<'_> {
    fn put(&mut self, op: u32, offset: [i32; 3], operands: Vec<Operand>, rest: &[u32]) {
        let has_offset = offset != [0; 3];
        let len = 1 + has_offset as usize + operands.iter().map(|o| o.tokens.len()).sum::<usize>() + rest.len();
        self.out.push(op | (len as u32) << 24 | (has_offset as u32) << 31);
        if has_offset {
            self.out.push(offset.iter().zip([9, 13, 17]).fold(1, |t, (o, shift)| t | (*o as u32 & 15) << shift));
        }
        operands.into_iter().for_each(|o| self.out.extend(o.tokens));
        self.out.extend(rest);
        if op & 0x7ff < DCL_RESOURCE || (op & 0x7ff) >= LOD && !(140 < op & 0x7ff && op & 0x7ff < 163) {
            self.count += 1;
        }
    }
    /// A source whose component `c` is the number `all[c]`. None stands for one that does not matter.
    fn source(&self, all: [Option<Src>; 4]) -> Operand {
        let first = all.iter().flatten().next().expect("a source without numbers");
        if let V::Bits(_) = first.v {
            let bits = |s: &Option<Src>| s.and_then(|s| s.v.bits());
            let first = bits(&Some(*first)).unwrap();
            let values = [0, 1, 2, 3].map(|i| bits(&all[i]).unwrap_or(if all.iter().flatten().count() == 1 { first } else { 0 }));
            if values.iter().all(|v| *v == first) {
                return Operand { tokens: vec![1 | 4 << 12, first] };
            }
            return Operand { tokens: [vec![2 | 4 << 12], values.to_vec()].concat() };
        }
        let component = |s: &Src| match s.v {
            V::Reg(r) => self.places[&r].1,
            V::In(_, _, _, c) | V::Buffer(_, _, c) => c,
            V::Bits(_) => 0,
        };
        let mut last = component(first);
        let swizzle = [0, 1, 2, 3].map(|i| {
            last = all[i].as_ref().map_or(last, component);
            last
        });
        let mut operand = match first.v {
            V::Reg(r) => swizzled(0, swizzle, &[self.places[&r].0]),
            V::In(kind, ..) if is_single(kind) => Operand { tokens: vec![1 | u32::from(kind) << 12] },
            V::In(kind @ (file::THREAD..=file::THREAD_IN_GROUP | file::DOMAIN), ..) => swizzled(kind.into(), swizzle, &[]),
            V::In(kind, NO_VERTEX, register, _) => swizzled(kind.into(), swizzle, &[register.into()]),
            V::In(kind, vertex, register, _) => swizzled(kind.into(), swizzle, &[vertex.into(), register.into()]),
            V::Buffer(b, vector, _) => {
                let bind = self.binds.buffers[&b].0;
                if self.is_51 {
                    swizzled(8, swizzle, &[bind.id, bind.register, vector.into()])
                } else {
                    swizzled(8, swizzle, &[bind.register, vector.into()])
                }
            }
            V::Bits(_) => unreachable!(),
        };
        if first.negate || first.absolute {
            operand.tokens[0] |= 1 << 31;
            operand.tokens.insert(1, 1 | (first.negate as u32) << 6 | (first.absolute as u32) << 7);
        }
        operand
    }
    /// A source of which a calculated number chooses the register.
    fn chosen(&self, from: Many, base: u32, components: [Option<u8>; 4], index: Src) -> Operand {
        let mut last = components.iter().flatten().next().copied().unwrap_or(0);
        let swizzle = components.map(|c| {
            last = c.unwrap_or(last);
            last
        });
        /// The register is a fixed number plus another register.
        const RELATIVE: u32 = 3;
        let relative = match index.v {
            V::Bits(_) => None,
            _ => {
                let mut o = self.source([Some(index), None, None, None]);
                // Indices name one component instead of a swizzle.
                if o.tokens[0] & 3 == 2 {
                    let component = o.tokens[0] >> 4 & 3;
                    o.tokens[0] = o.tokens[0] & !0xfff | 2 | 2 << 2 | component << 4;
                }
                Some(o.tokens)
            }
        };
        let fixed = index.v.bits().unwrap_or(0);
        let (kind, mut before, base, after): (u32, Vec<u32>, u32, Option<u32>) = match from {
            Many::Buffer(b) => {
                let bind = self.binds.buffers[&b].0;
                (8, if self.is_51 { vec![bind.id, bind.register] } else { vec![bind.register] }, base, None)
            }
            Many::Table(t) => (3, vec![t.into()], base, None),
            Many::Constants => (9, Vec::new(), base, None),
            Many::Vertices(kind, register) => (kind.into(), Vec::new(), 0, Some(register.into())),
        };
        let place = before.len();
        before.push(base + fixed);
        let mut o = swizzled(kind, swizzle, &[]);
        let count = before.len() + after.is_some() as usize;
        o.tokens[0] |= (count as u32) << 20;
        if relative.is_some() {
            o.tokens[0] |= RELATIVE << (22 + place * 3);
        }
        o.tokens.append(&mut before);
        o.tokens.extend(relative.into_iter().flatten());
        o.tokens.extend(after);
        o
    }
    fn destination(&self, to: &[To]) -> Operand {
        let (mut register, mut mask) = (None, 0);
        for t in to {
            let (place, c) = match *t {
                To::Nothing => continue,
                To::Reg(r) => {
                    let (register, c) = self.places[&r];
                    ((0, vec![register]), c)
                }
                To::Out(register, c) => ((2, vec![register.into()]), c),
                To::Special(kind) => return Operand { tokens: vec![1 | u32::from(kind) << 12] },
                To::Table(t, register, c) => ((3, vec![t.into(), register.into()]), c),
            };
            register = Some(place);
            mask |= 1 << c;
        }
        match register {
            Some((kind, index)) => masked(kind, mask, &index),
            None => Operand { tokens: vec![NULL] },
        }
    }
    fn component(&self, t: To) -> Option<u8> {
        component_of(&self.places, t)
    }
    fn resource_index(&self, id: u32) -> Vec<u32> {
        let bind = self.binds.resources[&(id >> 16)];
        let register = bind.register + (id & 0xffff);
        if self.is_51 { vec![bind.id, register] } else { vec![register] }
    }
    fn kind_of(&self, id: u32) -> u32 {
        match letter(&self.c.resources[(id >> 16) as usize].ty) {
            's' => 6,
            't' => 7,
            _ => 30,
        }
    }

    // --- Instructions ---

    fn by_component(&mut self, group: &[&Inst]) {
        let first = group[0];
        let to: Vec<To> = group.iter().map(|i| i.to[0]).collect();
        let mut operands = vec![self.destination(&to)];
        if first.op == IMUL || first.op == UMUL {
            operands.insert(0, Operand { tokens: vec![NULL] }); // the upper half
        }
        for n in 0..first.args.len() {
            let mut all = [None; 4];
            let mut components = [None; 4];
            let mut choice = None;
            for i in group {
                let c = self.component(i.to[0]).unwrap() as usize;
                match &i.args[n] {
                    Arg::One(s) => {
                        // A sign of a number that is known becomes a part of it.
                        let bits = s.v.bits().filter(|_| s.negate || s.absolute).map(|b| {
                            if first.op == IADD {
                                return b.wrapping_neg();
                            }
                            let b = if s.absolute { b & !(1 << 31) } else { b };
                            if s.negate { b ^ 1 << 31 } else { b }
                        });
                        all[c] = Some(bits.map_or(*s, |b| V::Bits(b).into()));
                    }
                    Arg::Chosen(from, base, component, index) => {
                        components[c] = Some(*component);
                        choice = Some((*from, *base, *index));
                    }
                    _ => unreachable!(),
                }
            }
            operands.push(match choice {
                Some((from, base, index)) => self.chosen(from, base, components, index),
                None => self.source(all),
            });
        }
        let token = first.op | first.flags | if first.saturate { SATURATE } else { 0 };
        self.put(token, [0; 3], operands, &[]);
    }
    fn vector(&self, all: &[Src]) -> Operand {
        let mut list = [None; 4];
        for (to, s) in list.iter_mut().zip(all) {
            *to = Some(*s);
        }
        self.source(list)
    }
    fn single(&mut self, i: &Inst) {
        match i.op {
            UDIV | SINCOS => {
                let source: Vec<Operand> = i.args.iter().map(|a| match a {
                    Arg::One(s) => self.source([Some(*s); 4]),
                    _ => unreachable!(),
                }).collect();
                let mut operands: Vec<Operand> = i.to.iter().map(|t| self.destination(&[*t])).collect();
                operands.extend(source);
                return self.put(i.op, [0; 3], operands, &[]);
            }
            _ => {}
        }
        let mut op = i.op;
        let has_result = i.to.iter().any(|t| *t != To::Nothing);
        if !has_result {
            // Without a result there is a simpler form.
            op = match op {
                IMM_ATOMIC_IADD => 173,
                181..=183 => op - 12,
                185 => 172,
                186..=189 => op - 12,
                other => other,
            };
        }
        let is_atomic = (ATOMIC_AND..=IMM_ATOMIC_UMIN).contains(&op);
        let is_store = matches!(op, STORE_UAV_TYPED | STORE_RAW | STORE_STRUCTURED);
        // Where the numbers of the resource end up. The instruction names them by the component of the result.
        let mut swizzle = [0; 4];
        let mut last = None;
        for (n, t) in i.to.iter().enumerate() {
            if let Some(c) = self.component(*t) {
                swizzle[c as usize] = n as u8;
                last = last.or(Some(n as u8));
            }
        }
        if i.to.iter().filter(|t| **t != To::Nothing).count() == 4 || i.to.is_empty() {
            if i.to.is_empty() {
                swizzle = [0, 1, 2, 3];
            }
        } else {
            let used: Vec<usize> = i.to.iter().filter_map(|t| self.component(*t)).map(usize::from).collect();
            (0..4).filter(|c| !used.contains(c)).for_each(|c| swizzle[c] = last.unwrap_or(0));
        }
        let mut operands = Vec::new();
        let writes = !i.to.is_empty() && (has_result || op != i.op || !is_atomic) || matches!(op, 184 | IMM_ATOMIC_ALLOC | IMM_ATOMIC_CONSUME);
        if writes && !(is_atomic && op < IMM_ATOMIC_ALLOC) {
            operands.push(self.destination(&i.to));
        }
        let component = i.flags >> 24;
        let is_gather = matches!(op, GATHER4 | GATHER4_C | GATHER4_PO | GATHER4_PO_C);
        for (n, a) in i.args.iter().enumerate() {
            operands.push(match a {
                Arg::One(s) => self.source([Some(*s); 4]),
                Arg::Vector(all) => self.vector(all),
                Arg::Chosen(from, base, c, index) => self.chosen(*from, *base, [Some(*c); 4], *index),
                Arg::Stream(s) => bare(16, &[*s]),
                Arg::Rasterizer => swizzled(14, [0; 4], &[]),
                Arg::Shared(_) | Arg::Resource(_) => {
                    let (kind, index) = match a {
                        Arg::Shared(s) => (31, vec![*s]),
                        Arg::Resource(id) => (self.kind_of(*id), self.resource_index(*id)),
                        _ => unreachable!(),
                    };
                    if kind == 6 && is_gather {
                        let mut o = bare(kind, &index);
                        o.tokens[0] |= 2 | 2 << 2 | component << 4;
                        o
                    } else if kind == 6 || is_atomic {
                        bare(kind, &index)
                    } else if is_store && n == 0 {
                        let count = match i.args.last() {
                            Some(Arg::Vector(all)) => all.len(),
                            _ => 4,
                        };
                        masked(kind, ((1 << count) - 1) as u8, &index)
                    } else {
                        swizzled(kind, swizzle, &index)
                    }
                }
            });
        }
        let flags = if is_gather { 0 } else { i.flags };
        self.put(op | flags, i.offset, operands, &[]);
    }
    fn nodes(&mut self, nodes: &[Node]) {
        let mut at = 0;
        while at < nodes.len() {
            match &nodes[at] {
                Node::Inst(i) if is_by_component(i.op) => {
                    let mut group = vec![i];
                    while let Some(Node::Inst(next)) = nodes.get(at + group.len()) {
                        if !is_by_component(next.op) || !joins(&self.places, &group, next) {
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
                    let condition = self.source([Some((*c).into()); 4]);
                    match (&a[..], &b[..]) {
                        ([Node::Break], []) => self.put(BREAKC | NOT_ZERO, [0; 3], vec![condition], &[]),
                        ([], [Node::Break]) => self.put(BREAKC, [0; 3], vec![condition], &[]),
                        ([], b) => {
                            self.put(IF, [0; 3], vec![condition], &[]);
                            self.nodes(b);
                            self.put(ENDIF, [0; 3], Vec::new(), &[]);
                        }
                        (a, b) => {
                            self.put(IF | NOT_ZERO, [0; 3], vec![condition], &[]);
                            self.nodes(a);
                            if !b.is_empty() {
                                self.put(ELSE, [0; 3], Vec::new(), &[]);
                                self.nodes(b);
                            }
                            self.put(ENDIF, [0; 3], Vec::new(), &[]);
                        }
                    }
                }
                Node::Loop(a) => {
                    self.put(LOOP, [0; 3], Vec::new(), &[]);
                    self.nodes(a);
                    self.put(ENDLOOP, [0; 3], Vec::new(), &[]);
                }
                Node::Break => self.put(BREAK, [0; 3], Vec::new(), &[]),
                Node::Continue => self.put(CONTINUE, [0; 3], Vec::new(), &[]),
            }
            at += 1;
        }
    }

    // --- Declarations ---

    fn declare(&mut self, op: u32, operand: Option<Operand>, rest: &[u32]) {
        self.put(op, [0; 3], operand.into_iter().collect(), rest);
    }
    fn declare_resources(&mut self) {
        let binds = self.binds;
        for (bind, size) in binds.buffers.values().filter(|_| true) {
            if self.is_51 {
                let o = swizzled(8, [0, 1, 2, 3], &[bind.id, bind.register, bind.register]);
                self.declare(DCL_CONSTANT_BUFFER, Some(o), &[*size, bind.space]);
            } else {
                self.declare(DCL_CONSTANT_BUFFER, Some(swizzled(8, [0, 1, 2, 3], &[bind.register, *size])), &[]);
            }
        }
        for wanted in ['s', 't', 'u'] {
            for (n, bind) in &binds.resources {
                let r = &self.c.resources[*n as usize];
                if letter(&r.ty) != wanted {
                    continue;
                }
                let copies = if self.is_51 { 1 } else { r.count };
                for i in 0..copies {
                    self.declare_resource(&r.ty, *bind, i, r.count);
                }
            }
        }
    }
    fn declare_resource(&mut self, ty: &Object, bind: Bind, i: u32, count: u32) {
        let kind = match letter(ty) {
            's' => 6,
            't' => 7,
            _ => 30,
        };
        let index = if self.is_51 { vec![bind.id, bind.register, bind.register + count - 1] } else { vec![bind.register + i] };
        let o = bare(kind, &index);
        let space: &[u32] = if self.is_51 { &[bind.space] } else { &[] };
        let coherent = |yes: &bool| (*yes as u32) << 16;
        match ty {
            Object::Sampler => self.declare(DCL_SAMPLER, Some(o), space),
            Object::Comparer => self.declare(DCL_SAMPLER | 1 << 11, Some(o), space),
            Object::Texture { shape, is_writable, is_coherent, element, samples } => {
                let returns = 0x1111 * return_kind(element.base);
                let (op, flags) = if *is_writable { (DCL_UAV_TYPED, coherent(is_coherent)) } else { (DCL_RESOURCE, samples << 16) };
                self.declare(op | (*shape as u32) << 11 | flags, Some(o), &[&[returns], space].concat());
            }
            Object::Bytes { is_writable, is_coherent } => {
                self.declare(if *is_writable { DCL_UAV_RAW | coherent(is_coherent) } else { DCL_RESOURCE_RAW }, Some(o), space);
            }
            Object::Structured { element, access, is_coherent } => {
                const COUNTER: u32 = 1 << 23;
                let has_counter = !matches!(access, Access::Read) && self.has_counter(bind);
                let op = match access {
                    Access::Read => DCL_RESOURCE_STRUCTURED,
                    _ => DCL_UAV_STRUCTURED | coherent(is_coherent) | if has_counter { COUNTER } else { 0 },
                };
                self.declare(op, Some(o), &[&[element.count() as u32 * 4], space].concat());
            }
            _ => {}
        }
    }
    fn has_counter(&self, bind: Bind) -> bool {
        has_counter(self.c, self.binds, bind)
    }
    fn declare_inputs(&mut self, nodes: &[Node]) {
        let stage = self.c.target.stage;
        // The components of each register that are read, and the kinds of registers without a number
        let mut used: BTreeMap<(u8, u8), u8> = BTreeMap::new();
        let mut note = |v: V| {
            if let V::In(kind, _, register, component) = v {
                *used.entry((kind, register)).or_default() |= 1 << component;
            }
        };
        each(nodes, &mut |n| match n {
            Node::Inst(i) => {
                sources(i).for_each(&mut note);
                for a in &i.args {
                    if let Arg::Chosen(Many::Vertices(kind, register), _, component, _) = a {
                        note(V::In(*kind, 0, *register, *component));
                    }
                }
            }
            Node::If(c, ..) => note(*c),
            _ => {}
        });
        for ((kind, register), mask) in used {
            if is_single(kind) {
                self.declare(DCL_INPUT, Some(Operand { tokens: vec![1 | u32::from(kind) << 12] }), &[]);
                continue;
            }
            if matches!(kind, file::THREAD..=file::THREAD_IN_GROUP | file::DOMAIN) {
                self.declare(DCL_INPUT, Some(masked(kind.into(), mask, &[])), &[]);
                continue;
            }
            let settings = &self.c.settings;
            let vertices = match (stage, kind) {
                (Stage::Geometry, _) => Some(match settings.primitive {
                    1 => 1,
                    2 => 2,
                    3 => 3,
                    6 => 4,
                    _ => 6,
                }),
                (_, file::OUTPUT_POINTS) => Some(settings.output_points),
                (Stage::Hull, _) | (_, file::POINTS) => Some(settings.input_points),
                _ => None,
            };
            let index: Vec<u32> = vertices.into_iter().chain([register.into()]).collect();
            let parts = if kind == file::PATCH { &self.c.patch } else { &self.c.inputs };
            // Values that share a register have declarations of their own if they mean something.
            let parts: Vec<&Part> = parts.iter().filter(|p| p.register == u32::from(register) && p.mask & mask != 0).collect();
            let plain = parts.iter().filter(|p| p.system == 0).fold(0, |m, p| m | p.mask) & mask;
            let interpolation = parts.first().map_or(0, |p| p.interpolation);
            let (usual, generated, interpreted) = if stage == Stage::Pixel {
                let how = interpolation << 11;
                (98 | how, 99 | how, DCL_INPUT_PS_SIV | how)
            } else {
                (DCL_INPUT, 96, 97)
            };
            if plain != 0 || parts.is_empty() {
                let mask = if parts.is_empty() { mask } else { plain };
                self.declare(usual, Some(masked(kind.into(), mask, &index)), &[]);
            }
            for p in parts.iter().filter(|p| p.system != 0) {
                let is_generated = matches!(p.system, system::VERTEX_ID..=system::SAMPLE_INDEX);
                let op = if kind != file::INPUT || stage == Stage::Hull { usual } else if is_generated { generated } else { interpreted };
                let rest = if op == usual { Vec::new() } else { vec![p.system] };
                self.declare(op, Some(masked(kind.into(), p.mask & mask, &index)), &rest);
            }
        }
    }
    fn declare_outputs(&mut self, parts: &[Part]) {
        for p in parts {
            if p.special != 0 {
                self.declare(101, Some(Operand { tokens: vec![1 | u32::from(p.special) << 12] }), &[]);
                continue;
            }
            let o = Some(masked(2, p.mask, &[p.register]));
            if p.declared == 0 || self.c.target.stage == Stage::Pixel {
                self.declare(101, o, &[]);
            } else {
                let is_generated = matches!(p.declared, system::VERTEX_ID..=system::SAMPLE_INDEX);
                self.declare(if is_generated { 102 } else { DCL_OUTPUT_SIV }, o, &[p.declared]);
            }
        }
    }
}
pub fn return_kind(base: Base) -> u32 {
    match base {
        Base::Int => 3,
        Base::Float => 5,
        _ => 4,
    }
}
/// Whether a shader uses the counter of a buffer.
pub fn has_counter(c: &Compiled, binds: &Binds, bind: Bind) -> bool {
    let mut found = false;
    for phase in &c.phases {
        each(&phase.nodes, &mut |n| {
            if let Node::Inst(Inst { op: IMM_ATOMIC_ALLOC | IMM_ATOMIC_CONSUME, args, .. }) = n {
                if let Some(Arg::Resource(id)) = args.first() {
                    let b = binds.resources[&(id >> 16)];
                    found |= (b.register, b.space) == (bind.register, bind.space);
                }
            }
        });
    }
    found
}

/// The code of a shader, the count of its instructions and that of its registers.
pub fn write(c: &mut Compiled, binds: &Binds) -> (Vec<u32>, u32, u32) {
    let mut phases = std::mem::take(&mut c.phases);
    let mut allocated = Vec::new();
    for phase in &mut phases {
        let mut homes = HashMap::new();
        gather(&mut phase.nodes, &mut c.code, &mut homes);
        let (places, count) = allocate(&phase.nodes, &homes);
        allocated.push((homes, places, count));
    }
    c.phases = phases;
    let c = &*c;
    let t = c.target;
    let kind = match t.stage {
        Stage::Pixel => 0,
        Stage::Vertex => 1,
        Stage::Geometry => 2,
        Stage::Hull => 3,
        Stage::Domain => 4,
        _ => 5,
    };
    let mut w = Writer {
        c, binds, places: HashMap::new(), homes: HashMap::new(), out: vec![kind << 16 | t.major << 4 | t.minor, 0], count: 0,
        is_51: (t.major, t.minor) == (5, 1),
    };
    let s = c.settings;
    if t.stage == Stage::Hull {
        w.declare(HS_DECLS, None, &[]);
        w.declare(DCL_INPUT_CONTROL_POINT_COUNT | s.input_points << 11, None, &[]);
        w.declare(DCL_OUTPUT_CONTROL_POINT_COUNT | s.output_points << 11, None, &[]);
    }
    if t.stage == Stage::Domain {
        w.declare(DCL_INPUT_CONTROL_POINT_COUNT | s.input_points << 11, None, &[]);
    }
    if matches!(t.stage, Stage::Hull | Stage::Domain) {
        w.declare(DCL_TESS_DOMAIN | s.domain << 11, None, &[]);
    }
    if t.stage == Stage::Hull {
        w.declare(DCL_TESS_PARTITIONING | s.partition << 11, None, &[]);
        w.declare(DCL_TESS_OUTPUT_PRIMITIVE | s.output_primitive << 11, None, &[]);
        if let Some(most) = s.most_factor {
            w.declare(DCL_HS_MAX_TESSFACTOR, None, &[most.to_bits()]);
        }
    }
    const MAY_REORDER: u32 = 1 << 11;
    const EARLY_DEPTH: u32 = 1 << 13;
    const RAW_BUFFERS: u32 = 1 << 14;
    let has_raw = t.major == 4 && binds.resources.keys().any(|r| matches!(c.resources[*r as usize].ty, Object::Bytes { .. } | Object::Structured { .. }));
    let flags = if s.is_exact { 0 } else { MAY_REORDER } | if s.early_depth { EARLY_DEPTH } else { 0 } | if has_raw { RAW_BUFFERS } else { 0 };
    w.declare(DCL_GLOBAL_FLAGS | flags, None, &[]);
    if !c.code.constants.is_empty() {
        const TABLE: u32 = 3 << 11;
        w.out.extend([CUSTOM_DATA | TABLE, c.code.constants.len() as u32 * 4 + 2]);
        w.out.extend(c.code.constants.iter().flatten());
    }
    w.declare_resources();
    for (phase, (homes, places, count)) in c.phases.iter().zip(&allocated) {
        (w.homes, w.places) = (homes.clone(), places.clone());
        if phase.begins != 0 {
            w.declare(phase.begins, None, &[]);
        }
        w.declare_inputs(&phase.nodes);
        if *count > 0 {
            w.declare(DCL_TEMPS, None, &[*count]);
        }
        let mut tables = Vec::new();
        each(&phase.nodes, &mut |n| {
            if let Node::Inst(i) = n {
                for t in &i.to {
                    if let To::Table(t, ..) = t {
                        if !tables.contains(t) {
                            tables.push(*t);
                        }
                    }
                }
            }
        });
        for t in tables {
            let (registers, components) = c.code.tables[t as usize];
            w.declare(DCL_INDEXABLE_TEMP, None, &[t.into(), registers, components]);
        }
        if t.stage == Stage::Geometry {
            if s.instances > 1 {
                w.declare(DCL_GS_INSTANCE_COUNT, None, &[s.instances]);
            }
            w.declare(DCL_GS_INPUT | s.primitive << 11, None, &[]);
            let streams = c.outputs.iter().map(|p| p.stream).max().unwrap_or(0);
            for stream in 0..=streams {
                if t.major >= 5 {
                    w.declare(DCL_STREAM, Some(bare(16, &[stream])), &[]);
                }
                w.declare(DCL_GS_OUTPUT | s.topology << 11, None, &[]);
                let parts: Vec<Part> = c.outputs.iter().filter(|p| p.stream == stream).cloned().collect();
                w.declare_outputs(&parts);
            }
            w.declare(DCL_GS_MOST_VERTICES, None, &[s.most]);
        } else {
            w.declare_outputs(if phase.begins == HS_FORK_PHASE { &c.patch } else { &c.outputs });
        }
        if t.stage == Stage::Compute {
            for (n, size) in c.shared.iter().enumerate() {
                w.declare(DCL_SHARED_RAW, Some(bare(31, &[n as u32])), &[*size]);
            }
            w.declare(DCL_THREAD_GROUP, None, &s.group);
        }
        w.nodes(&phase.nodes);
        w.put(RET, [0; 3], Vec::new(), &[]);
    }
    w.out[1] = w.out.len() as u32;
    let temporaries = allocated.iter().map(|a| a.2).max().unwrap_or(0);
    (w.out, w.count, temporaries)
}
/// Whether a resource stands for a `tbuffer`.
pub fn is_texture_buffer(global: usize) -> bool {
    global >= TEXTURE_BUFFERS
}
