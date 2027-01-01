//! Makes code out of expressions and statements.
//!
//! All functions are written out where they are called. Every variable consists of slots for single numbers, and a slot
//! knows the value that it has at this point, so most copies never get into the code. Behind an `if` the values of both
//! sides meet in a new register. Slots that change in a loop are pinned to a register while the loop runs.
use super::code::*;
use super::text::{error, Error, Spot};
use super::tree::*;
use super::Result;
use crate::dxbc::Stage;
use crate::op::*;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

/// What a shader is compiled for.
#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub stage: Stage,
    pub major: u32,
    pub minor: u32,
    /// Model 4 and later understand the names and functions of Direct3D 9 only if the program asks for that.
    pub is_compatible: bool,
}
#[derive(Clone, Debug)]
pub struct Val {
    pub ty: Type,
    pub v: Vec<V>,
}
impl Val {
    pub fn new(ty: Type, v: Vec<V>) -> Val {
        Val { ty, v }
    }
    /// A scalar or a vector.
    pub fn of(base: Base, v: Vec<V>) -> Val {
        let ty = if v.len() == 1 { Type::Num(Num::scalar(base)) } else { Type::vector(base, v.len() as u32) };
        Val { ty, v }
    }
}
#[derive(Clone, Debug)]
pub enum Root {
    Slots,
    Value(Rc<Vec<V>>),
    /// A constant buffer.
    Buffer(u16),
    /// An element of a structured buffer: the resource and the number of the element.
    Element(u32, V),
    /// Bytes that a group of threads shares.
    Shared(u32),
    /// A place in a texture that can be written, and the type of all that is there.
    Texel(u32, Vec<V>, Num),
}
/// Something that has a place, and can perhaps be written.
#[derive(Clone, Debug)]
pub struct Place {
    pub ty: Type,
    pub root: Root,
    /// Where each number is: slots, or places in the value, or bytes.
    pub at: Vec<u32>,
    /// Numbers that are only known when the shader runs, with the distance and the count of what they choose from.
    pub chosen: Vec<(V, u32, u32)>,
}
impl Place {
    pub fn value(v: Val) -> Place {
        Place { at: (0..v.v.len() as u32).collect(), ty: v.ty, root: Root::Value(Rc::new(v.v)), chosen: Vec::new() }
    }
}
#[derive(Clone, Debug)]
enum Named {
    Slots(Type, usize),
    /// A parameter that stands for something in a buffer. Without this, choosing from an array would need all of it.
    Borrowed(Place),
}
/// Marks the numbers of variables in `Lower::copied` that must not be borrowed, because a function writes the parameter.
const NOT_BORROWED: usize = 1 << 40;
#[derive(Clone, Copy, Debug)]
pub struct Slot {
    value: V,
    /// The register that has the value in a loop.
    pin: Option<u32>,
    is_known: bool,
}
/// What `break` and `continue` leave.
#[derive(Clone)]
enum Exit<'a> {
    /// A loop that stays one. At the end of each round come the step and, for `do`, the condition.
    Loop(Option<&'a Expr>, Option<&'a Expr>),
    /// A loop that is written out in full: the slots that say whether it or this round is left.
    Written(usize, usize),
    Switch(usize),
}
struct Frame {
    /// The first scope and the first exit that the function can see.
    scopes: usize,
    exits: usize,
    /// Says that the function has returned.
    returned: usize,
    result: (Type, usize),
    /// The object of a method.
    this: Option<(Rc<Struct>, usize)>,
}
/// A texture, a sampler or a buffer that can be bound.
#[derive(Clone, Debug)]
pub struct Resource {
    pub name: Rc<str>,
    pub ty: Object,
    pub count: u32,
    pub register: Register,
    pub global: usize,
    /// Whether this is the texture of an old sampler.
    pub is_implied: bool,
}
/// From here on, `Resource::global` is the number of a `tbuffer`.
pub const TEXTURE_BUFFERS: usize = 1 << 32;
struct Saved {
    env: Vec<Slot>,
    nodes: usize,
    tables: usize,
    scopes: usize,
    exits: usize,
    frames: usize,
    fills: usize,
}

pub struct Lower<'a> {
    pub program: &'a Program,
    pub target: Target,
    pub code: Code,
    pub env: Vec<Slot>,
    written: Vec<usize>,
    scopes: Vec<HashMap<Rc<str>, Named>>,
    exits: Vec<Exit<'a>>,
    frames: Vec<Frame>,
    globals: HashMap<Rc<str>, usize>,
    statics: HashMap<usize, usize>,
    /// The numbers of objects among `resources`.
    objects: HashMap<usize, u32>,
    pub resources: Vec<Resource>,
    /// For each variable of a buffer, where its numbers are.
    layouts: HashMap<usize, Rc<Vec<u32>>>,
    /// Groupshared variables, with their sizes.
    pub shared: Vec<(usize, u32)>,
    /// False after something that leaves this place for good.
    reached: bool,
    /// Tables that are filled already, with what is in them.
    pub fills: Vec<(Vec<V>, u16)>,
    /// Without jumps, the conditions under which this place is reached.
    path: Vec<V>,
    /// For each stream of a geometry shader, where the numbers of a vertex go.
    pub streams: Vec<Vec<To>>,
    /// Where a pixel shader gets the side that is seen, if it wants it as a number.
    pub front: Option<(u8, u8)>,
    /// Variables of buffers that the shader writes, so they need a copy. See `write`.
    copied: Rc<RefCell<BTreeSet<usize>>>,
    /// Variables that parameters stand for.
    borrowed: BTreeSet<usize>,
    /// What the attributes of the first function say.
    pub settings: super::entry::Settings,
    /// Where we are in the text, for messages.
    pub spot: Spot,
}

impl<'a> Lower<'a> {
    /// `copied` are variables of buffers that the shader writes. It is empty at first. When compiling fails and there
    /// are more of them than before, it has to be done again.
    pub fn new(program: &'a Program, target: Target, copied: &Rc<RefCell<BTreeSet<usize>>>) -> Result<Lower<'a>> {
        let mut l = Lower {
            program, target, code: Code::new(target.major < 4), env: Vec::new(), written: Vec::new(), scopes: vec![HashMap::new()],
            exits: Vec::new(), frames: Vec::new(), globals: HashMap::new(), statics: HashMap::new(), objects: HashMap::new(),
            resources: Vec::new(), layouts: HashMap::new(), shared: Vec::new(), reached: true, fills: Vec::new(), path: Vec::new(),
            streams: Vec::new(), settings: super::entry::Settings::default(), spot: Spot::default(),
            front: None, copied: copied.clone(), borrowed: BTreeSet::new(),
        };
        for (i, g) in program.globals.iter().enumerate().filter(|(i, _)| !program.parameters.contains(i)) {
            l.globals.insert(g.variable.name.clone(), i);
        }
        for b in &program.buffers {
            for (variable, offset) in super::layout::places(program, b, target.major < 4) {
                let mut all = Vec::new();
                super::layout::bytes(&program.globals[variable].variable.ty, offset, target.major < 4, &mut all);
                l.layouts.insert(variable, Rc::new(all));
            }
        }
        for (i, g) in program.globals.iter().enumerate() {
            let v = &g.variable;
            if g.buffer.is_some() {
                if copied.borrow().contains(&i) {
                    let place = l.global_place(i)?;
                    let value = l.load(&place)?;
                    let at = l.slots(&value.v);
                    l.statics.insert(i, at);
                }
                continue;
            }
            if v.is_shared_memory {
                l.shared.push((i, v.ty.count() as u32 * 4));
                continue;
            }
            if v.is_static {
                let value = match &v.value {
                    Some(e) => l.initial(e, &v.ty)?,
                    None => l.zero(&v.ty),
                };
                let at = l.slots(&value.v);
                l.statics.insert(i, at);
                continue;
            }
            let (inner, count) = v.ty.innermost();
            if let Type::Object(o) = inner {
                l.objects.insert(i, l.resources.len() as u32);
                let (name, register) = (v.name.clone(), v.register.clone());
                l.resources.push(Resource { name, ty: o.clone(), count, register, global: i, is_implied: false });
            }
        }
        Ok(l)
    }
    pub fn is_old(&self) -> bool {
        self.target.major < 4
    }
    pub fn fail<T>(&self, text: impl Into<String>) -> Result<T> {
        error(self.spot, text)
    }
    /// An error that writing out the loop around it can solve.
    pub fn needs_constant<T>(&self, text: &str) -> Result<T> {
        Err(Error { spot: self.spot, text: text.into(), needs_constant: true })
    }
    pub fn zero(&self, ty: &Type) -> Val {
        Val::new(ty.clone(), vec![ZERO; ty.count()])
    }
    pub fn number(&self, base: Base, bits: u32) -> V {
        match base {
            Base::Int if self.is_old() => float(bits as i32 as f32),
            Base::Uint if self.is_old() => float(bits as f32),
            Base::Bool => self.code.truth(bits != 0),
            _ => V::Bits(bits),
        }
    }

    // --- Slots ---

    pub fn slots(&mut self, values: &[V]) -> usize {
        let first = self.env.len();
        self.env.extend(values.iter().map(|v| Slot { value: *v, pin: None, is_known: true }));
        first
    }
    fn read(&mut self, slot: usize) -> V {
        let s = self.env[slot];
        if s.is_known {
            return s.value;
        }
        let value = self.code.copy(V::Reg(s.pin.expect("a slot without a value")));
        self.env[slot] = Slot { value, is_known: true, ..s };
        value
    }
    fn write(&mut self, slot: usize, v: V) {
        self.written.push(slot);
        if let Some(r) = self.env[slot].pin {
            self.code.set(To::Reg(r), v);
        }
        self.env[slot] = Slot { value: v, is_known: true, ..self.env[slot] };
    }
    /// Does something for each number. What does the same for four of them in a row becomes one instruction, so `f` may
    /// add only one.
    pub fn all(&mut self, count: usize, mut f: impl FnMut(&mut Self, usize) -> V) -> Vec<V> {
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            if i % 4 == 0 && count > 1 {
                self.code.begin();
            }
            out.push(f(self, i));
        }
        self.code.end();
        out
    }
    fn write_all(&mut self, slots: &[u32], values: &[V]) {
        self.all(slots.len(), |l, i| {
            l.write(slots[i] as usize, values[i]);
            ZERO
        });
    }
    pub fn op1(&mut self, op: u32, a: &[V]) -> Vec<V> {
        self.all(a.len(), |l, i| l.code.one(op, &[a[i].into()]))
    }
    /// A list with one number stands for as many as are needed.
    pub fn op2(&mut self, op: u32, a: &[V], b: &[V]) -> Vec<V> {
        let count = a.len().max(b.len());
        self.all(count, |l, i| l.code.one(op, &[a[i.min(a.len() - 1)].into(), b[i.min(b.len() - 1)].into()]))
    }
    pub fn op3(&mut self, op: u32, a: &[V], b: &[V], c: &[V]) -> Vec<V> {
        let count = a.len().max(b.len()).max(c.len());
        let of = |v: &[V], i: usize| Src::from(v[i.min(v.len() - 1)]);
        self.all(count, |l, i| l.code.one(op, &[of(a, i), of(b, i), of(c, i)]))
    }
    pub fn minus(&mut self, a: &[V], b: &[V]) -> Vec<V> {
        let count = a.len().max(b.len());
        self.all(count, |l, i| l.code.one(ADD, &[a[i.min(a.len() - 1)].into(), super::code::minus(b[i.min(b.len() - 1)])]))
    }
    pub fn negated(&mut self, a: &[V]) -> Vec<V> {
        self.all(a.len(), |l, i| l.code.negated(a[i]))
    }
    pub fn absolute(&mut self, a: &[V]) -> Vec<V> {
        self.all(a.len(), |l, i| l.code.absolute(a[i]))
    }
    pub fn both(&mut self, a: V, b: V) -> V {
        self.code.one(if self.is_old() { MUL } else { AND }, &[a.into(), b.into()])
    }
    pub fn either(&mut self, a: V, b: V) -> V {
        self.code.one(if self.is_old() { MAX } else { OR }, &[a.into(), b.into()])
    }
    pub fn not(&mut self, a: V) -> V {
        if self.is_old() {
            self.code.one(ADD, &[float(1.0).into(), super::code::minus(a)])
        } else {
            self.code.one(NOT, &[a.into()])
        }
    }

    // --- Changing types ---

    pub fn convert(&mut self, v: V, from: Base, to: Base) -> V {
        use Base::*;
        let src = Src::from(v);
        if self.is_old() {
            return match (from, to) {
                (Float, Int | Uint) => self.code.one(ROUND_Z, &[src]),
                (Float | Int | Uint, Bool) => self.code.one(NE, &[src, ZERO.into()]),
                _ => v,
            };
        }
        match (from, to) {
            (Bool, Float) => self.code.one(AND, &[src, float(1.0).into()]),
            (Bool, Int | Uint) => self.code.one(AND, &[src, V::Bits(1).into()]),
            (Int, Float) => self.code.one(ITOF, &[src]),
            (Uint, Float) => self.code.one(UTOF, &[src]),
            (Float, Int) => self.code.one(FTOI, &[src]),
            (Float, Uint) => self.code.one(FTOU, &[src]),
            (Float, Bool) => self.code.one(NE, &[src, ZERO.into()]),
            (Int | Uint, Bool) => self.code.one(INE, &[src, ZERO.into()]),
            _ => v,
        }
    }
    pub fn with_base(&mut self, v: Val, to: Base) -> Val {
        let Some(n) = v.ty.num() else { return v };
        let all = self.all(v.v.len(), |l, i| l.convert(v.v[i], n.base, to));
        Val::new(Type::Num(n.with(to)), all)
    }
    /// The value as another type. That a part gets lost is only a warning in HLSL, and there are none here.
    pub fn cast(&mut self, v: Val, to: &Type) -> Result<Val> {
        if v.ty == *to {
            return Ok(Val::new(to.clone(), v.v));
        }
        let refuse = |l: &Self, v: &Val| l.fail(format!("cannot convert from '{}' to '{}'", v.ty.name(), to.name()));
        match (&v.ty, to) {
            (Type::Num(from), Type::Num(n)) => {
                let (from, n) = (*from, *n);
                let picked: Vec<V> = if from.count() == 1 {
                    vec![v.v[0]; n.count() as usize]
                } else if n.form == Form::Matrix && from.form == Form::Matrix {
                    if n.rows > from.rows || n.columns > from.columns {
                        return refuse(self, &v);
                    }
                    (0..n.rows).flat_map(|r| (0..n.columns).map(move |c| (r * from.columns + c) as usize)).map(|i| v.v[i]).collect()
                } else if n.count() <= from.count() {
                    v.v[..n.count() as usize].to_vec()
                } else {
                    return refuse(self, &v);
                };
                let all = self.all(picked.len(), |l, i| l.convert(picked[i], from.base, n.base));
                Ok(Val::new(to.clone(), all))
            }
            (Type::Object(a), Type::Object(b)) => {
                // Old effects have one name for all kinds of textures, and functions take any sampler.
                let is_sampler = |o: &Object| matches!(o, Object::Sampler | Object::Comparer);
                let is_texture = |o: &Object| matches!(o, Object::Texture { .. } | Object::Of(_));
                if is_sampler(a) && is_sampler(b) || is_texture(a) && is_texture(b) || std::mem::discriminant(a) == std::mem::discriminant(b) {
                    return Ok(Val::new(v.ty.clone(), v.v));
                }
                refuse(self, &v)
            }
            (from, to) => {
                let (mut a, mut b) = (Vec::new(), Vec::new());
                from.bases(&mut a);
                to.bases(&mut b);
                let is_single = a.len() == 1;
                if !is_single && a.len() < b.len() {
                    return refuse(self, &v);
                }
                let mut out = Vec::with_capacity(b.len());
                for (i, want) in b.iter().enumerate() {
                    let n = if is_single { 0 } else { i };
                    match (a[n], want) {
                        (Some(from), Some(to)) => out.push(self.convert(v.v[n], from, *to)),
                        // `(Input)0` may have textures in it, which nobody then uses.
                        (_, None) => out.push(v.v[n]),
                        _ => return refuse(self, &v),
                    }
                }
                Ok(Val::new(to.clone(), out))
            }
        }
    }
    /// The value of a variable. Lists of numbers give it all parts one after the other.
    pub fn initial(&mut self, e: &Expr, ty: &Type) -> Result<Val> {
        let What::List(list) = &e.what else {
            let v = self.expr(e)?;
            self.spot = e.spot;
            return self.cast(v, ty);
        };
        let mut all = Vec::new();
        self.flat(list, &mut all)?;
        self.spot = e.spot;
        self.fill(all, ty)
    }
    fn flat(&mut self, list: &[Expr], out: &mut Vec<(Option<Base>, V)>) -> Result<()> {
        for e in list {
            if let What::List(inner) = &e.what {
                self.flat(inner, out)?;
                continue;
            }
            let v = self.expr(e)?;
            let mut bases = Vec::new();
            v.ty.bases(&mut bases);
            out.extend(bases.into_iter().zip(v.v));
        }
        Ok(())
    }
    fn fill(&mut self, from: Vec<(Option<Base>, V)>, ty: &Type) -> Result<Val> {
        let mut bases = Vec::new();
        ty.bases(&mut bases);
        if from.len() != bases.len() {
            return self.fail(format!("'{}' needs {} values, and there are {}", ty.name(), bases.len(), from.len()));
        }
        let all = self.all(bases.len(), |l, i| match (from[i].0, bases[i]) {
            (Some(a), Some(b)) => l.convert(from[i].1, a, b),
            _ => from[i].1,
        });
        Ok(Val::new(ty.clone(), all))
    }

    // --- Places ---

    pub fn place_of(&mut self, e: &Expr) -> Result<Place> {
        self.spot = e.spot;
        match &e.what {
            What::Name(name) => self.named(name),
            What::Member(inner, name) => {
                let inner = self.place_of(inner)?;
                self.spot = e.spot;
                self.member(inner, name)
            }
            What::Index(inner, index) => {
                // `t.mips[level][place]`
                if let What::Index(mips, level) = &inner.what {
                    if let What::Member(texture, name) = &mips.what {
                        if matches!(&**name, "mips" | "sample") {
                            let texture = self.place_of(texture)?;
                            if matches!(texture.ty, Type::Object(Object::Texture { .. })) {
                                let (texture, level, at) = (self.load(&texture)?, self.expr(level)?, self.expr(index)?);
                                self.spot = e.spot;
                                return Ok(Place::value(self.texel(&texture, at, Some(level), &**name == "sample")?));
                            }
                        }
                    }
                }
                let inner = self.place_of(inner)?;
                let index = self.expr(index)?;
                self.spot = e.spot;
                self.index(inner, index)
            }
            _ => {
                let v = self.value(e)?;
                Ok(Place::value(v))
            }
        }
    }
    fn named(&mut self, name: &Rc<str>) -> Result<Place> {
        let first = self.frames.last().map_or(0, |f| f.scopes);
        let found = self.scopes[first..].iter().rev().find_map(|s| s.get(name)).cloned();
        let slots = |ty: Type, at: usize| {
            let at = (at as u32..).take(ty.count()).collect();
            Ok(Place { ty, root: Root::Slots, at, chosen: Vec::new() })
        };
        match found {
            Some(Named::Slots(ty, at)) => return slots(ty, at),
            Some(Named::Borrowed(p)) => return Ok(p),
            None => {}
        }
        if let Some((object, at)) = self.frames.last().and_then(|f| f.this.clone()) {
            let mut offset = at;
            for m in &object.members {
                if m.name == *name {
                    return slots(m.ty.clone(), offset);
                }
                offset += m.ty.count();
            }
        }
        match self.globals.get(name) {
            Some(g) => self.global_place(*g),
            None => self.fail(format!("undeclared identifier '{name}'")),
        }
    }
    /// The variable that a place in a buffer belongs to.
    fn owner(&self, buffer: u16, at: u32) -> Option<usize> {
        let is_it = |g: &usize| self.program.globals[*g].buffer == Some(buffer as usize) && self.layouts[g].contains(&at);
        self.layouts.keys().copied().find(is_it)
    }
    /// Whether a parameter can stand for its argument instead of having a copy.
    fn borrows(&mut self, a: &Place, ty: &Type) -> bool {
        let Root::Buffer(b) = a.root else { return false };
        let can_choose = match ty {
            Type::Array(..) | Type::Struct(_) => true,
            Type::Num(n) => n.form == Form::Matrix,
            _ => false,
        };
        // A number that chooses could change later.
        if !can_choose || a.ty != *ty || !a.chosen.is_empty() {
            return false;
        }
        let Some(owner) = self.owner(b, a.at[0]) else { return false };
        if self.copied.borrow().contains(&(owner | NOT_BORROWED)) {
            return false;
        }
        self.borrowed.insert(owner);
        true
    }
    /// The variable that stands for a uniform parameter of the first function.
    pub fn uniform(&mut self, name: &str) -> Result<Option<Place>> {
        // Textures and samplers get a `$` in front of their names.
        let is_it = |p: &&usize| self.program.globals[**p].variable.name.trim_start_matches('$') == name;
        let Some(global) = self.program.parameters.iter().find(is_it) else { return Ok(None) };
        self.global_place(*global).map(Some)
    }
    fn global_place(&mut self, global: usize) -> Result<Place> {
        let slots = |ty: Type, at: usize| {
            let at = (at as u32..).take(ty.count()).collect();
            Ok(Place { ty, root: Root::Slots, at, chosen: Vec::new() })
        };
        let variable = self.program.globals[global].variable.clone();
        if let Some(at) = self.statics.get(&global) {
            return slots(variable.ty.clone(), *at);
        }
        if let Some(buffer) = self.program.globals[global].buffer {
            let at = self.layouts[&global].to_vec();
            return Ok(Place { ty: variable.ty.clone(), root: Root::Buffer(buffer as u16), at, chosen: Vec::new() });
        }
        if let Some(object) = self.objects.get(&global) {
            let v = (0..variable.ty.count() as u32).map(|i| V::Bits(object << 16 | i)).collect();
            return Ok(Place::value(Val::new(variable.ty.clone(), v)));
        }
        if let Some(n) = self.shared.iter().position(|(g, _)| *g == global) {
            let mut at = Vec::new();
            super::layout::tight(&variable.ty, 0, &mut at);
            return Ok(Place { ty: variable.ty.clone(), root: Root::Shared(n as u32), at, chosen: Vec::new() });
        }
        self.fail(format!("'{}' cannot be used here", variable.name))
    }
    fn member(&mut self, p: Place, name: &str) -> Result<Place> {
        match &p.ty {
            Type::Struct(s) => {
                let mut from = 0;
                for m in &s.members {
                    let count = m.ty.count();
                    if *m.name == *name {
                        return Ok(Place { ty: m.ty.clone(), at: p.at[from..from + count].to_vec(), ..p });
                    }
                    from += count;
                }
                self.fail(format!("invalid subscript '{name}'"))
            }
            Type::Num(n) => {
                let Some(picked) = swizzle(n, name) else { return self.fail(format!("invalid subscript '{name}'")) };
                let ty = if picked.len() == 1 { Type::Num(Num::scalar(n.base)) } else { Type::vector(n.base, picked.len() as u32) };
                Ok(Place { ty, at: picked.iter().map(|i| p.at[*i]).collect(), ..p })
            }
            _ => self.fail(format!("invalid subscript '{name}'")),
        }
    }
    fn index(&mut self, p: Place, index: Val) -> Result<Place> {
        let (ty, count) = match &p.ty {
            Type::Array(t, n) => ((**t).clone(), *n),
            Type::Num(n) if n.form == Form::Matrix => (Type::vector(n.base, n.columns), n.rows),
            Type::Num(n) => (Type::Num(Num::scalar(n.base)), n.columns),
            Type::Object(o) => {
                let o = o.clone();
                let resource = self.load(&p)?;
                return self.indexed_object(&o, resource, index);
            }
            _ => return self.fail("array, matrix, vector, or indexable object type expected in index expression"),
        };
        if index.ty.num().is_none() {
            return self.fail("an index has to be a number");
        }
        let is_old = self.is_old();
        let index = self.cast(index, &if is_old { Type::INT } else { Type::UINT })?.v[0];
        let size = ty.count();
        if let Some(bits) = index.bits() {
            let i = if is_old { f32::from_bits(bits) as u32 } else { bits };
            if i >= count {
                // Code that is never reached can do this while a loop is written out.
                return self.fail(format!("array index out of bounds: {} of {count}", i as i32));
            }
            let from = i as usize * size;
            return Ok(Place { ty, at: p.at[from..from + size].to_vec(), ..p });
        }
        if ty.has_objects() {
            return self.needs_constant("sampler and texture arrays need an index that is known when the shader is compiled");
        }
        if count == 1 {
            return Ok(Place { ty, ..p });
        }
        let stride = p.at[size] - p.at[0];
        let mut chosen = p.chosen.clone();
        // Columns of a matrix in a constant buffer are components, which nothing can choose. Old pixel shaders cannot even
        // choose vectors.
        let is_fixed = is_old && self.target.stage == Stage::Pixel;
        if matches!(p.root, Root::Buffer(_)) && (stride % 16 != 0 || is_fixed) {
            let mut choices = Vec::new();
            for i in 0..count as usize {
                let part = Place { ty: ty.clone(), at: p.at[i * size..][..size].to_vec(), ..p.clone() };
                choices.push(self.load(&part)?.v);
            }
            let v = self.pick(&choices, index)?;
            return Ok(Place::value(Val::new(ty, v)));
        }
        chosen.push((index, stride, count));
        Ok(Place { ty, root: p.root, at: p.at[..size].to_vec(), chosen })
    }
    /// The sum of everything that is only known later.
    fn distance(&mut self, chosen: &[(V, u32, u32)], unit: u32) -> V {
        let mut sum = ZERO;
        for (index, stride, _) in chosen {
            let n = self.number(Base::Uint, stride / unit);
            let op = if self.is_old() { [MUL, ADD] } else { [IMUL, IADD] };
            let part = self.code.one(op[0], &[(*index).into(), n.into()]);
            sum = self.code.one(op[1], &[sum.into(), part.into()]);
        }
        sum
    }
    /// One of several lists of numbers.
    fn pick(&mut self, choices: &[Vec<V>], index: V) -> Result<Vec<V>> {
        let size = choices[0].len();
        // The vertices of a primitive or a patch
        let vertices = choices.iter().enumerate().all(|(n, c)| c.iter().zip(&choices[0]).all(|(a, b)| match (a, b) {
            (V::In(k, v, r, c), V::In(k0, 0, r0, c0)) => (k, r, c) == (k0, r0, c0) && *v as usize == n,
            _ => false,
        }));
        if vertices {
            return Ok(self.all(size, |l, i| {
                let V::In(kind, _, register, component) = choices[0][i] else { unreachable!() };
                let r = l.code.register();
                let from = Arg::Chosen(Many::Vertices(kind, register), 0, component, index.into());
                l.code.push(MOV, vec![To::Reg(r)], vec![from]);
                V::Reg(r)
            }));
        }
        let all_bits: Option<Vec<u32>> = choices.iter().flatten().map(|v| v.bits()).collect();
        if choices.len() <= 4 || self.is_old() {
            let mut value = choices[choices.len() - 1].clone();
            for (n, choice) in choices.iter().enumerate().rev().skip(1) {
                let number = self.number(Base::Uint, n as u32);
                let is_it = self.code.one(if self.is_old() { EQ } else { IEQ }, &[index.into(), number.into()]);
                value = self.op3(MOVC, &[is_it], choice, &value);
            }
            return Ok(value);
        }
        // Each choice has as many registers as it needs.
        let each = size.div_ceil(4) as u32;
        let number = self.number(Base::Uint, each);
        let at = self.code.one(IMUL, &[index.into(), number.into()]);
        let from = if let Some(bits) = all_bits {
            let first = self.code.constants.len() as u32;
            for choice in bits.chunks(size) {
                for part in choice.chunks(4) {
                    let mut row = [0; 4];
                    row[..part.len()].copy_from_slice(part);
                    self.code.constants.push(row);
                }
            }
            (Many::Constants, first)
        } else {
            let contents: Vec<V> = choices.iter().flatten().copied().collect();
            let known = self.fills.iter().find(|(c, _)| *c == contents).map(|(_, t)| *t);
            let table = known.unwrap_or_else(|| {
                let table = self.code.tables.len() as u16;
                self.code.tables.push((each * choices.len() as u32, size.min(4) as u32));
                for (n, choice) in choices.iter().enumerate() {
                    self.all(size, |l, i| {
                        let register = n as u32 * each + i as u32 / 4;
                        l.code.set(To::Table(table, register as u16, (i % 4) as u8), choice[i]);
                        ZERO
                    });
                }
                self.fills.push((contents, table));
                table
            });
            (Many::Table(table), 0)
        };
        Ok(self.all(size, |l, i| {
            let r = l.code.register();
            let from = Arg::Chosen(from.0, from.1 + i as u32 / 4, (i % 4) as u8, at.into());
            l.code.push(MOV, vec![To::Reg(r)], vec![from]);
            V::Reg(r)
        }))
    }
    /// All slots, or numbers of a value, that a place can mean: the lists and the number that chooses one.
    fn choices(&mut self, p: &Place) -> (Vec<Vec<u32>>, V) {
        let mut lists = vec![p.at.clone()];
        let mut index = ZERO;
        for (i, stride, count) in &p.chosen {
            lists = lists.iter().flat_map(|l| (0..*count).map(move |n| l.iter().map(|at| at + n * stride).collect())).collect();
            let count = self.number(Base::Uint, *count);
            let op = if self.is_old() { [MUL, ADD] } else { [IMUL, IADD] };
            let scaled = self.code.one(op[0], &[index.into(), count.into()]);
            index = self.code.one(op[1], &[scaled.into(), (*i).into()]);
        }
        (lists, index)
    }
    pub fn load(&mut self, p: &Place) -> Result<Val> {
        let v = match &p.root {
            Root::Slots | Root::Value(_) => {
                let of = |l: &mut Self, at: u32| match &p.root {
                    Root::Value(all) => all[at as usize],
                    _ => l.read(at as usize),
                };
                if p.chosen.is_empty() {
                    self.all(p.at.len(), |l, i| of(l, p.at[i]))
                } else {
                    let (lists, index) = self.choices(p);
                    let values: Vec<Vec<V>> = lists.iter().map(|list| self.all(list.len(), |l, i| of(l, list[i]))).collect();
                    self.pick(&values, index)?
                }
            }
            Root::Buffer(b) if self.program.buffers[*b as usize].is_texture => {
                let index = self.distance(&p.chosen, 16);
                let resource = self.texture_buffer(*b as usize);
                let mut known: HashMap<u32, Vec<V>> = HashMap::new();
                let mut all = Vec::new();
                for at in &p.at {
                    let vector = at / 16;
                    if !known.contains_key(&vector) {
                        let place = self.code.one(IADD, &[index.into(), V::Bits(vector).into()]);
                        let args = vec![Arg::Vector(vec![place.into()]), Arg::Resource(resource)];
                        known.insert(vector, self.code.push_many(LD, 4, args).0);
                    }
                    all.push(known[&vector][(at / 4 % 4) as usize]);
                }
                self.from_memory(&p.ty, all)
            }
            Root::Buffer(b) => {
                let index = self.distance(&p.chosen, 16);
                let all = self.all(p.at.len(), |l, i| {
                    let (vector, component) = (p.at[i] / 16, (p.at[i] / 4 % 4) as u8);
                    if p.chosen.is_empty() {
                        return V::Buffer(*b, vector as u16, component);
                    }
                    let r = l.code.register();
                    l.code.push(MOV, vec![To::Reg(r)], vec![Arg::Chosen(Many::Buffer(*b), vector, component, index.into())]);
                    V::Reg(r)
                });
                self.from_memory(&p.ty, all)
            }
            Root::Element(resource, index) => {
                let offset = self.distance(&p.chosen, 1);
                let all = self.read_bytes(Arg::Resource(*resource), Some(*index), offset, &p.at);
                self.from_memory(&p.ty, all)
            }
            Root::Shared(n) => {
                let offset = self.distance(&p.chosen, 1);
                let all = self.read_bytes(Arg::Shared(*n), None, offset, &p.at);
                self.from_memory(&p.ty, all)
            }
            Root::Texel(resource, at, _) => {
                let args = vec![Arg::Vector(at.iter().map(|v| (*v).into()).collect()), Arg::Resource(*resource)];
                let (all, _) = self.code.push_many(LD_UAV_TYPED, 4, args);
                p.at.iter().map(|i| all[*i as usize]).collect()
            }
        };
        Ok(Val::new(p.ty.clone(), v))
    }
    /// The resource that a `tbuffer` is read from.
    fn texture_buffer(&mut self, buffer: usize) -> u32 {
        let global = TEXTURE_BUFFERS + buffer;
        let n = self.resources.iter().position(|r| r.global == global).unwrap_or_else(|| {
            let b = &self.program.buffers[buffer];
            let element = Num::vector(Base::Float, 4);
            let ty = Object::Texture { shape: Shape::Buffer, is_writable: false, is_coherent: false, element, samples: 0 };
            self.resources.push(Resource { name: b.name.clone(), ty, count: 1, register: b.register.clone(), global, is_implied: false });
            self.resources.len() - 1
        });
        (n as u32) << 16
    }
    /// In memory every number but 0 means yes.
    fn from_memory(&mut self, ty: &Type, v: Vec<V>) -> Vec<V> {
        let mut bases = Vec::new();
        ty.bases(&mut bases);
        if self.is_old() || !bases.contains(&Some(Base::Bool)) {
            return v;
        }
        self.all(v.len(), |l, i| if bases[i] == Some(Base::Bool) { l.code.one(INE, &[v[i].into(), ZERO.into()]) } else { v[i] })
    }
    /// Groups of numbers that lie next to each other: the place in the list and the count.
    fn runs(at: &[u32]) -> Vec<(usize, usize)> {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for (i, offset) in at.iter().enumerate() {
            match runs.last_mut() {
                Some((_, n)) if *n < 4 && at[i - 1] + 4 == *offset => *n += 1,
                _ => runs.push((i, 1)),
            }
        }
        runs
    }
    pub fn read_bytes(&mut self, from: Arg, index: Option<V>, offset: V, at: &[u32]) -> Vec<V> {
        let mut out = Vec::new();
        for (first, count) in Self::runs(at) {
            let offset = self.code.one(IADD, &[offset.into(), V::Bits(at[first]).into()]);
            let mut args: Vec<Arg> = index.into_iter().chain([offset]).map(|v| Arg::One(v.into())).collect();
            args.push(from.clone());
            out.extend(self.code.push_many(if index.is_some() { LD_STRUCTURED } else { LD_RAW }, count, args).0);
        }
        out
    }
    pub fn write_bytes(&mut self, to: Arg, index: Option<V>, offset: V, at: &[u32], v: &[V]) {
        for (first, count) in Self::runs(at) {
            let offset = self.code.one(IADD, &[offset.into(), V::Bits(at[first]).into()]);
            let mut args = vec![to.clone()];
            args.extend(index.into_iter().chain([offset]).map(|v| Arg::One(v.into())));
            args.push(Arg::Vector(v[first..first + count].iter().map(|v| (*v).into()).collect()));
            self.code.push(if index.is_some() { STORE_STRUCTURED } else { STORE_RAW }, Vec::new(), args);
        }
    }
    pub fn store(&mut self, p: &Place, v: &[V]) -> Result<()> {
        match &p.root {
            Root::Slots if p.chosen.is_empty() => self.write_all(&p.at, v),
            Root::Slots => {
                let (lists, index) = self.choices(p);
                for (n, list) in lists.iter().enumerate() {
                    let number = self.number(Base::Uint, n as u32);
                    let is_it = self.code.one(if self.is_old() { EQ } else { IEQ }, &[index.into(), number.into()]);
                    let old = self.all(list.len(), |l, i| l.read(list[i] as usize));
                    let new = self.op3(MOVC, &[is_it], v, &old);
                    self.write_all(list, &new);
                }
            }
            Root::Element(resource, index) => {
                let offset = self.distance(&p.chosen, 1);
                self.write_bytes(Arg::Resource(*resource), Some(*index), offset, &p.at, v);
            }
            Root::Shared(n) => {
                let offset = self.distance(&p.chosen, 1);
                self.write_bytes(Arg::Shared(*n), None, offset, &p.at, v);
            }
            Root::Texel(resource, at, n) => {
                let count = n.count() as usize;
                let mut all = if p.at.len() < count {
                    let whole = Place { ty: Type::Num(*n), at: (0..count as u32).collect(), ..p.clone() };
                    self.load(&whole)?.v
                } else {
                    vec![ZERO; count]
                };
                p.at.iter().zip(v).for_each(|(i, v)| all[*i as usize] = *v);
                // The instruction always writes four.
                all.resize(4, all[0]);
                let vector = |v: &[V]| Arg::Vector(v.iter().map(|v| (*v).into()).collect());
                self.code.push(STORE_UAV_TYPED, Vec::new(), vec![Arg::Resource(*resource), vector(at), vector(&all)]);
            }
            // Before model 4 global variables could be written, which changed nothing outside of the shader.
            Root::Buffer(b) => {
                let owner = self.owner(*b, p.at[0]).expect("a variable");
                if self.borrowed.contains(&owner) {
                    self.copied.borrow_mut().insert(owner | NOT_BORROWED);
                } else if self.is_old() || self.target.is_compatible {
                    self.copied.borrow_mut().insert(owner);
                }
                return self.fail("l-value specifies const object");
            }
            Root::Value(_) => return self.fail("l-value specifies const object"),
        }
        Ok(())
    }

    // --- Expressions ---

    pub fn expr(&mut self, e: &Expr) -> Result<Val> {
        match &e.what {
            What::Name(_) | What::Member(..) | What::Index(..) => {
                let p = self.place_of(e)?;
                self.load(&p)
            }
            _ => self.value(e),
        }
    }
    fn value(&mut self, e: &Expr) -> Result<Val> {
        self.spot = e.spot;
        match &e.what {
            What::Number(base, bits) => Ok(Val::of(*base, vec![self.number(*base, *bits)])),
            What::Name(_) | What::Member(..) | What::Index(..) => self.expr(e),
            What::Unary(sign, a) => {
                let a = self.expr(a)?;
                self.spot = e.spot;
                let Some(n) = a.ty.num() else { return self.fail(format!("type mismatch for '{sign}'")) };
                match *sign {
                    "!" => {
                        let a = self.with_base(a, Base::Bool);
                        let v = self.all(a.v.len(), |l, i| l.not(a.v[i]));
                        Ok(Val::new(a.ty, v))
                    }
                    "~" => {
                        let a = if n.base == Base::Bool { self.with_base(a, Base::Int) } else { a };
                        if n.base == Base::Float || self.is_old() {
                            return self.fail("'~' needs whole numbers");
                        }
                        Ok(Val::new(a.ty, self.op1(NOT, &a.v)))
                    }
                    _ => {
                        let a = if n.base == Base::Bool { self.with_base(a, Base::Int) } else { a };
                        let is_float = n.base == Base::Float || self.is_old();
                        let v = if is_float { self.negated(&a.v) } else { self.op1(INEG, &a.v) };
                        Ok(Val::new(a.ty, v))
                    }
                }
            }
            What::Binary(sign, a, b) => {
                let (a, b) = (self.expr(a)?, self.expr(b)?);
                self.spot = e.spot;
                self.binary(sign, a, b)
            }
            What::Assign(sign, to, from) => {
                let p = self.place_of(to)?;
                let value = if sign.is_empty() {
                    self.initial(from, &p.ty)?
                } else {
                    let from = self.expr(from)?;
                    let old = self.load(&p)?;
                    self.spot = e.spot;
                    let new = self.binary(sign, old, from)?;
                    self.cast(new, &p.ty)?
                };
                self.spot = e.spot;
                let raw = self.to_memory(&p, &value);
                self.store(&p, &raw)?;
                Ok(value)
            }
            What::Step(sign, is_late, a) => {
                let p = self.place_of(a)?;
                let old = self.load(&p)?;
                self.spot = e.spot;
                let one = Val::of(Base::Int, vec![self.number(Base::Int, 1)]);
                let new = self.binary(sign, old.clone(), one)?;
                let new = self.cast(new, &p.ty)?;
                let raw = self.to_memory(&p, &new);
                self.store(&p, &raw)?;
                Ok(if *is_late { old } else { new })
            }
            What::Choose(c, a, b) => {
                let c = self.expr(c)?;
                let c = self.with_base(c, Base::Bool);
                // Both sides are always calculated, as in the original.
                let (a, b) = (self.expr(a)?, self.expr(b)?);
                self.spot = e.spot;
                let (Some(x), Some(y)) = (a.ty.num(), b.ty.num()) else {
                    if a.ty != b.ty || c.v.len() != 1 {
                        return self.fail("the two sides of '?' have different types");
                    }
                    let v = self.op3(MOVC, &c.v, &a.v, &b.v);
                    return Ok(Val::new(a.ty, v));
                };
                let ty = self.common(x, y)?;
                let ty = if c.v.len() > 1 && ty.count() == 1 {
                    Num { base: ty.base, ..c.ty.num().unwrap() }
                } else {
                    ty
                };
                let (a, b) = (self.cast(a, &Type::Num(ty))?, self.cast(b, &Type::Num(ty))?);
                if c.v.len() > 1 && c.v.len() < a.v.len() {
                    return self.fail("the condition of '?' has fewer parts than its values");
                }
                Ok(Val::new(Type::Num(ty), self.op3(MOVC, &c.v[..c.v.len().min(a.v.len())], &a.v, &b.v)))
            }
            What::Call(name, arguments) => self.call(e, name, arguments),
            What::Method(object, name, arguments) => {
                let p = self.place_of(object)?;
                self.spot = e.spot;
                if let Type::Struct(s) = &p.ty {
                    let s = s.clone();
                    return self.struct_method(&p, &s, name, arguments);
                }
                self.method(p, name, arguments)
            }
            What::Construct(ty, arguments) => {
                let mut all = Vec::new();
                self.flat(arguments, &mut all)?;
                self.spot = e.spot;
                if all.len() == 1 && ty.count() != 1 {
                    let (Some(base), v) = all[0] else { return self.fail("a number is needed here") };
                    return self.cast(Val::of(base, vec![v]), ty);
                }
                self.fill(all, ty)
            }
            What::Cast(ty, a) => {
                let a = self.expr(a)?;
                self.spot = e.spot;
                self.cast(a, ty)
            }
            What::Comma(a, b) => {
                self.expr(a)?;
                self.expr(b)
            }
            What::List(_) => self.fail("a list of values is only possible where a variable is declared"),
            What::Text(_) | What::Compile(..) | What::State(_) => self.fail("this is only possible in effects"),
        }
    }
    /// Yes is 1 in memory.
    fn to_memory(&mut self, p: &Place, v: &Val) -> Vec<V> {
        if matches!(p.root, Root::Slots | Root::Value(_)) {
            return v.v.clone();
        }
        let mut bases = Vec::new();
        v.ty.bases(&mut bases);
        self.all(v.v.len(), |l, i| if bases[i] == Some(Base::Bool) { l.convert(v.v[i], Base::Bool, Base::Uint) } else { v.v[i] })
    }
    /// The type that both sides of an operator become.
    pub fn common(&self, a: Num, b: Num) -> Result<Num> {
        let base = a.base.max(b.base);
        let shape = match (a.count(), b.count()) {
            (1, 1) => if a.form == Form::Scalar { b } else { a },
            (1, _) => b,
            (_, 1) => a,
            _ if a.form == Form::Matrix && b.form == Form::Matrix => {
                Num { rows: a.rows.min(b.rows), columns: a.columns.min(b.columns), ..a }
            }
            _ if a.form == b.form => if a.columns <= b.columns { a } else { b },
            (m, n) if m == n => if a.form == Form::Vector { a } else { b },
            _ => return self.fail(format!("type mismatch between '{}' and '{}'", Type::Num(a).name(), Type::Num(b).name())),
        };
        Ok(Num { base, ..shape })
    }
    /// Both values with the type that they have in common.
    pub fn same(&mut self, a: Val, b: Val) -> Result<(Num, Vec<V>, Vec<V>)> {
        let (Some(x), Some(y)) = (a.ty.num(), b.ty.num()) else { return self.fail("numbers are needed here") };
        let n = self.common(x, y)?;
        Ok((n, self.cast(a, &Type::Num(n))?.v, self.cast(b, &Type::Num(n))?.v))
    }
    pub fn binary(&mut self, sign: &str, a: Val, mut b: Val) -> Result<Val> {
        // Only the left side says whether a shift keeps the sign.
        if let (true, Some(n)) = (matches!(sign, "<<" | ">>"), a.ty.num()) {
            b = self.with_base(b, if n.base == Base::Bool { Base::Int } else { n.base });
        }
        let (mut n, mut x, mut y) = self.same(a, b)?;
        if matches!(sign, "&&" | "||") {
            x = self.all(x.len(), |l, i| l.convert(x[i], n.base, Base::Bool));
            y = self.all(y.len(), |l, i| l.convert(y[i], n.base, Base::Bool));
            let v = self.all(x.len(), |l, i| if sign == "&&" { l.both(x[i], y[i]) } else { l.either(x[i], y[i]) });
            return Ok(Val::new(Type::Num(n.with(Base::Bool)), v));
        }
        let compares = matches!(sign, "<" | ">" | "<=" | ">=" | "==" | "!=");
        if n.base == Base::Bool && !matches!(sign, "&" | "|" | "^" | "==" | "!=") {
            x = self.all(x.len(), |l, i| l.convert(x[i], Base::Bool, Base::Int));
            y = self.all(y.len(), |l, i| l.convert(y[i], Base::Bool, Base::Int));
            n.base = Base::Int;
        }
        let is_float = n.base == Base::Float || self.is_old();
        if compares {
            let is_signed = n.base == Base::Int;
            let (less, not_less, equal, different) = match (is_float, is_signed) {
                (true, _) => (LT, GE, EQ, NE),
                (_, true) => (ILT, IGE, IEQ, INE),
                _ => (ULT, UGE, IEQ, INE),
            };
            let v = match sign {
                "<" => self.op2(less, &x, &y),
                ">" => self.op2(less, &y, &x),
                "<=" => self.op2(not_less, &y, &x),
                ">=" => self.op2(not_less, &x, &y),
                "==" => self.op2(equal, &x, &y),
                _ => self.op2(different, &x, &y),
            };
            return Ok(Val::new(Type::Num(n.with(Base::Bool)), v));
        }
        let ty = Type::Num(n);
        let v = match (sign, is_float) {
            ("+", true) => self.op2(ADD, &x, &y),
            ("-", true) => self.minus(&x, &y),
            ("*", true) => self.op2(MUL, &x, &y),
            ("/", true) => {
                let q = self.op2(DIV, &x, &y);
                match n.base {
                    Base::Float => q,
                    Base::Uint => self.op1(ROUND_NI, &q),
                    _ => self.op1(ROUND_Z, &q),
                }
            }
            ("%", true) if n.base == Base::Uint => {
                let q = self.op2(DIV, &x, &y);
                let part = self.op1(FRC, &q);
                let rest = self.op2(MUL, &part, &y);
                self.op1(ROUND_NE, &rest)
            }
            ("%", true) => {
                // The sign is that of the first number.
                let q = self.op2(DIV, &x, &y);
                let size = self.absolute(&q);
                let part = self.op1(FRC, &size);
                let other = self.negated(&part);
                let opposite = self.negated(&q);
                let is_positive = self.op2(GE, &q, &opposite);
                let part = self.op3(MOVC, &is_positive, &part, &other);
                let rest = self.op2(MUL, &part, &y);
                if n.base == Base::Float { rest } else { self.op1(ROUND_NE, &rest) }
            }
            (_, true) => return self.fail(format!("'{sign}' needs whole numbers")),
            ("+", _) => self.op2(IADD, &x, &y),
            ("-", _) => self.all(x.len(), |l, i| l.code.one(IADD, &[x[i].into(), super::code::minus(y[i])])),
            ("*", _) => self.op2(IMUL, &x, &y),
            ("/" | "%", _) if n.base == Base::Uint => {
                let which = (sign == "%") as usize;
                (0..x.len()).map(|i| self.code.divide(x[i], y[i])[which]).collect()
            }
            ("/" | "%", _) => {
                let sizes = [&x, &y].map(|v| {
                    let other = self.op1(INEG, v);
                    self.op2(IMAX, v, &other)
                });
                let which = (sign == "%") as usize;
                let size: Vec<V> = (0..x.len()).map(|i| self.code.divide(sizes[0][i], sizes[1][i])[which]).collect();
                let signs = if sign == "%" { x } else { self.op2(XOR, &x, &y) };
                let is_negative = self.op2(AND, &signs, &[V::Bits(1 << 31)]);
                let other = self.op1(INEG, &size);
                self.op3(MOVC, &is_negative, &other, &size)
            }
            ("&", _) => self.op2(AND, &x, &y),
            ("|", _) => self.op2(OR, &x, &y),
            ("^", _) => self.op2(XOR, &x, &y),
            ("<<", _) => self.op2(ISHL, &x, &y),
            (">>", _) => self.op2(if n.base == Base::Int { ISHR } else { USHR }, &x, &y),
            _ => return self.fail(format!("unknown operator '{sign}'")),
        };
        Ok(Val::new(ty, v))
    }

    // --- Functions ---

    /// Of several functions with a name, the one that fits best.
    fn choose(&self, all: &[Rc<Function>], name: &str, types: &[Type]) -> Option<Rc<Function>> {
        let cost = |from: &Type, to: &Type| -> Option<u32> {
            if from == to {
                return Some(0);
            }
            match (from, to) {
                (Type::Num(a), Type::Num(b)) => {
                    let base = if a.base == b.base { 0 } else if a.base < b.base { 1 } else { 2 };
                    let shape = match (a.count(), b.count()) {
                        (x, y) if x == y => 0,
                        (1, _) => 4,
                        (x, y) if x > y => 16,
                        _ => return None,
                    };
                    Some(base + shape)
                }
                (Type::Object(a), Type::Object(b)) => {
                    let close = |a: &Object, b: &Object| match (a, b) {
                        (Object::Texture { shape: a, .. }, Object::Texture { shape: b, .. }) => a == b,
                        (Object::Of(_), _) | (_, Object::Of(_)) => true,
                        _ => std::mem::discriminant(a) == std::mem::discriminant(b),
                    };
                    close(a, b).then_some(1)
                }
                (Type::Object(_), _) | (_, Type::Object(_)) => None,
                (a, b) => (a.count() >= b.count() || a.count() == 1).then_some(32),
            }
        };
        let fits = |f: &Rc<Function>| {
            let needed = f.parameters.iter().filter(|p| p.value.is_none()).count();
            if *f.name != *name || f.body.is_none() || types.len() > f.parameters.len() || types.len() < needed {
                return None;
            }
            types.iter().zip(&f.parameters).map(|(t, p)| cost(t, &p.ty)).sum::<Option<u32>>().map(|c| (c, f.clone()))
        };
        // Of two equal ones the later one counts.
        all.iter().rev().filter_map(fits).min_by_key(|(c, _)| *c).map(|(_, f)| f)
    }
    fn call(&mut self, e: &Expr, name: &Rc<str>, arguments: &[Expr]) -> Result<Val> {
        // The method of the object that we are in
        let this = self.frames.last().and_then(|f| f.this.clone());
        if let Some((s, at)) = this.filter(|(s, _)| s.methods.iter().any(|m| m.name == *name)) {
            let ty = Type::Struct(s.clone());
            let at = (at as u32..).take(ty.count()).collect();
            let p = Place { ty, root: Root::Slots, at, chosen: Vec::new() };
            return self.struct_method(&p, &s, name, arguments);
        }
        if !self.program.functions.iter().any(|f| f.name == *name) {
            return self.intrinsic(e, name, arguments);
        }
        let mut places = Vec::new();
        for a in arguments {
            places.push(self.place_of(a)?);
        }
        self.spot = e.spot;
        let types: Vec<Type> = places.iter().map(|p| p.ty.clone()).collect();
        let Some(f) = self.choose(&self.program.functions, name, &types) else {
            if super::intrinsics::is_known(name) {
                return self.intrinsic(e, name, arguments);
            }
            let types: Vec<String> = types.iter().map(Type::name).collect();
            return self.fail(format!("'{name}': no matching function for ({})", types.join(", ")));
        };
        self.run(&f, &places, None)
    }
    fn struct_method(&mut self, p: &Place, s: &Rc<Struct>, name: &str, arguments: &[Expr]) -> Result<Val> {
        let spot = self.spot;
        let mut places = Vec::new();
        for a in arguments {
            places.push(self.place_of(a)?);
        }
        self.spot = spot;
        let types: Vec<Type> = places.iter().map(|p| p.ty.clone()).collect();
        let Some(f) = self.choose(&s.methods, name, &types) else { return self.fail(format!("invalid method '{name}'")) };
        let object = self.load(p)?;
        let at = self.slots(&object.v);
        let result = self.run(&f, &places, Some((s.clone(), at)))?;
        if matches!(p.root, Root::Slots) {
            let new = self.all(object.v.len(), |l, i| l.read(at + i));
            if new != object.v {
                self.store(p, &new)?;
            }
        }
        Ok(result)
    }
    /// Writes out a function with these arguments.
    pub fn run(&mut self, f: &Rc<Function>, arguments: &[Place], this: Option<(Rc<Struct>, usize)>) -> Result<Val> {
        /// HLSL has no functions that call themselves.
        const DEEPEST: usize = 64;
        if self.frames.len() > DEEPEST {
            return self.fail(format!("recursive functions not allowed in '{}'", f.name));
        }
        let spot = self.spot;
        let mut scope = HashMap::new();
        let mut outputs = Vec::new();
        for (i, p) in f.parameters.iter().enumerate() {
            let value = match arguments.get(i) {
                Some(a) if p.direction == Direction::In && self.borrows(a, &p.ty) => {
                    scope.insert(p.name.clone(), Named::Borrowed(a.clone()));
                    continue;
                }
                Some(_) if p.direction == Direction::Out => self.zero(&p.ty),
                Some(a) => {
                    let v = self.load(a)?;
                    self.cast(v, &p.ty)?
                }
                None => self.initial(p.value.as_ref().expect("a parameter without a value"), &p.ty)?,
            };
            let at = self.slots(&value.v);
            // Textures keep their own type, which can say more than that of the parameter.
            let ty = if matches!(value.ty, Type::Object(_)) { value.ty } else { p.ty.clone() };
            scope.insert(p.name.clone(), Named::Slots(ty, at));
            if p.direction != Direction::In {
                outputs.push((i, at));
            }
        }
        let result = self.zero(&f.returns);
        let result = (f.returns.clone(), self.slots(&result.v));
        let returned = self.slots(&[ZERO]);
        self.frames.push(Frame { scopes: self.scopes.len(), exits: self.exits.len(), returned, result: result.clone(), this });
        self.scopes.push(scope);
        // The tree lives as long as the program, and the function is a part of it.
        let body: &'a [Statement] = unsafe { std::mem::transmute(f.body.as_deref().unwrap_or(&[])) };
        self.list(body)?;
        self.scopes.pop();
        self.frames.pop();
        self.spot = spot;
        for (i, at) in outputs {
            let p = &f.parameters[i];
            let v = self.all(p.ty.count(), |l, i| l.read(at + i));
            if p.ty.has_objects() {
                continue;
            }
            let v = self.cast(Val::new(p.ty.clone(), v), &arguments[i].ty)?;
            let raw = self.to_memory(&arguments[i], &v);
            self.store(&arguments[i], &raw)?;
        }
        let v = self.all(result.0.count(), |l, i| l.read(result.1 + i));
        Ok(Val::new(result.0, v))
    }

    // --- Statements ---

    fn save(&self) -> Saved {
        Saved {
            env: self.env.clone(), nodes: self.code.nodes.len(), tables: self.code.tables.len(), scopes: self.scopes.len(),
            exits: self.exits.len(), frames: self.frames.len(), fills: self.fills.len(),
        }
    }
    fn restore(&mut self, s: &Saved) {
        self.env.clone_from(&s.env);
        self.code.nodes.truncate(s.nodes);
        self.code.tables.truncate(s.tables);
        self.scopes.truncate(s.scopes);
        self.exits.truncate(s.exits);
        self.frames.truncate(s.frames);
        self.fills.truncate(s.fills);
        self.code.end();
        self.reached = true;
    }
    /// Code of its own, whose statements end up in the result.
    fn apart<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<(T, Vec<Node>)> {
        let outer = std::mem::take(&mut self.code.nodes);
        let fills = self.fills.len();
        let result = f(self);
        self.fills.truncate(fills);
        let inner = std::mem::replace(&mut self.code.nodes, outer);
        Ok((result?, inner))
    }
    /// Runs one of two sides, and brings together what they leave behind.
    fn branch(
        &mut self, condition: V, stays: bool, a: impl FnOnce(&mut Self) -> Result<()>, b: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        if let Some(bits) = condition.bits() {
            return if bits != 0 { a(self) } else { b(self) };
        }
        // What changes in a loop has a register of its own, which both sides must not write.
        let pins: HashSet<u32> = self.env.iter().filter_map(|s| s.pin).collect();
        // The first models have no jumps. Both sides run, and the results are chosen.
        let is_flat = self.target.major < 3 && pins.is_empty();
        let before = self.env.clone();
        if is_flat {
            self.path.push(condition);
        }
        let ((), mut yes) = self.apart(a)?;
        let env_a = std::mem::replace(&mut self.env, before.clone());
        let reached_a = std::mem::replace(&mut self.reached, true);
        if is_flat {
            self.path.pop();
            let opposite = self.not(condition);
            self.path.push(opposite);
        }
        let ((), mut no) = self.apart(b)?;
        let env_b = std::mem::replace(&mut self.env, before);
        let reached_b = self.reached;
        if is_flat {
            self.path.pop();
        }
        self.reached = reached_a || reached_b;
        let is_small = |nodes: &[Node]| {
            const MOST: usize = 12;
            let is_pinned = |t: &To| matches!(t, To::Reg(r) if pins.contains(r));
            nodes.len() <= MOST && nodes.iter().all(|n| matches!(n, Node::Inst(i) if is_cheap(i) && !i.to.iter().any(is_pinned)))
        };
        let changed: Vec<usize> = (0..self.env.len())
            .filter(|i| (env_a[*i].value, env_a[*i].is_known) != (env_b[*i].value, env_b[*i].is_known)).collect();
        let is_flat = is_flat || !stays && reached_a && reached_b && is_small(&yes) && is_small(&no);
        for i in 0..self.env.len() {
            self.env[i] = if reached_a { env_a[i] } else { env_b[i] };
        }
        if !(reached_a && reached_b) {
            self.code.nodes.push(Node::If(condition, yes, no));
            return Ok(());
        }
        if is_flat {
            self.code.nodes.append(&mut yes);
            self.code.nodes.append(&mut no);
        }
        // Registers for all that can have two values now. Slots next to each other share one.
        let (mut previous, mut count) = (usize::MAX, 0);
        let mut joins: Vec<(usize, u32)> = Vec::new();
        let mut bundles = Vec::new();
        for i in changed {
            if env_a[i].pin.is_some() {
                self.env[i].is_known = false;
                continue;
            }
            if previous.wrapping_add(1) != i || count == 4 {
                bundles.push(Vec::new());
                count = 0;
            }
            (previous, count) = (i, count + 1);
            let r = self.code.register();
            joins.push((i, r));
            bundles.last_mut().unwrap().push((i, r));
        }
        for bundle in bundles {
            if is_flat {
                self.code.begin();
                for (i, _) in &bundle {
                    let (a, b) = (env_a[*i].value, env_b[*i].value);
                    self.env[*i].value = self.code.one(MOVC, &[condition.into(), a.into(), b.into()]);
                }
                self.code.end();
                continue;
            }
            for (side, env) in [(&mut yes, &env_a), (&mut no, &env_b)] {
                self.code.begin();
                let outer = std::mem::replace(&mut self.code.nodes, std::mem::take(side));
                bundle.iter().for_each(|(i, r)| self.code.set(To::Reg(*r), env[*i].value));
                *side = std::mem::replace(&mut self.code.nodes, outer);
                self.code.end();
            }
        }
        if !is_flat {
            joins.iter().for_each(|(i, r)| self.env[*i].value = V::Reg(*r));
            self.code.nodes.push(Node::If(condition, yes, no));
        }
        Ok(())
    }
    /// Whether the rest of a list does not run any more.
    fn has_left(&mut self) -> V {
        let Some(frame) = self.frames.last() else { return ZERO };
        let mut slots = vec![frame.returned];
        for exit in self.exits[frame.exits..].iter().rev() {
            match exit {
                Exit::Loop(..) => break,
                Exit::Written(a, b) => slots.extend([*a, *b]),
                Exit::Switch(a) => slots.push(*a),
            }
        }
        let mut sum = ZERO;
        for s in slots {
            let v = self.read(s);
            sum = self.either(sum, v);
        }
        sum
    }
    fn is_in_loop(&self) -> bool {
        let first = self.frames.last().map_or(0, |f| f.exits);
        matches!(self.exits[first..].last(), Some(Exit::Loop(..)))
    }
    fn list(&mut self, list: &'a [Statement]) -> Result<()> {
        for (i, s) in list.iter().enumerate() {
            let rest = &list[i + 1..];
            if let (Does::If(c, a, b), false) = (&s.what, rest.is_empty()) {
                let leaves_b = b.as_ref().is_some_and(|b| leaves(b));
                if leaves(a) || leaves_b {
                    // The rest belongs to the other side.
                    let c = self.condition(c)?;
                    return self.branch(c, true, |l| {
                        l.statement(a)?;
                        if !leaves(a) { l.rest(rest) } else { Ok(()) }
                    }, |l| {
                        b.as_ref().map_or(Ok(()), |b| l.statement(b))?;
                        if !leaves_b { l.rest(rest) } else { Ok(()) }
                    });
                }
            }
            self.statement(s)?;
            if !self.reached {
                return Ok(());
            }
            if !can_leave(s) {
                continue;
            }
            let gone = self.has_left();
            match gone.bits() {
                Some(0) => {}
                Some(_) => return Ok(()),
                None if self.is_in_loop() => {
                    self.code.nodes.push(Node::If(gone, vec![Node::Break], Vec::new()));
                }
                None => return self.branch(gone, true, |_| Ok(()), |l| l.list(rest)),
            }
        }
        Ok(())
    }
    /// What comes after a statement that may have left.
    fn rest(&mut self, rest: &'a [Statement]) -> Result<()> {
        if !self.reached {
            return Ok(());
        }
        let gone = self.has_left();
        match gone.bits() {
            Some(0) => self.list(rest),
            Some(_) => Ok(()),
            None if self.is_in_loop() => {
                self.code.nodes.push(Node::If(gone, vec![Node::Break], Vec::new()));
                self.list(rest)
            }
            None => self.branch(gone, true, |_| Ok(()), |l| l.list(rest)),
        }
    }
    fn condition(&mut self, e: &Expr) -> Result<V> {
        let v = self.expr(e)?;
        self.spot = e.spot;
        Ok(self.cast(v, &Type::BOOL)?.v[0])
    }
    fn statement(&mut self, s: &'a Statement) -> Result<()> {
        self.spot = s.spot;
        let has = |name: &str| s.attributes.iter().any(|a| a.name == name);
        match &s.what {
            Does::Nothing => {}
            Does::Expr(e) => {
                self.expr(e)?;
            }
            Does::Declare(all) => {
                for v in all {
                    self.declare(v)?;
                }
            }
            Does::Block(list) => {
                self.scopes.push(HashMap::new());
                self.list(list)?;
                self.scopes.pop();
            }
            Does::If(c, a, b) => {
                let c = self.condition(c)?;
                let stays = has("branch");
                self.branch(c, stays, |l| l.inner(a), |l| b.as_ref().map_or(Ok(()), |b| l.inner(b)))?;
            }
            Does::Loop(start, condition, step, body, is_late) => {
                self.scopes.push(HashMap::new());
                if let Some(start) = start {
                    self.statement(start)?;
                }
                let round = Round { condition: condition.as_ref(), step: step.as_ref(), body, is_late: *is_late };
                self.repeat(round, has("unroll"), has("loop") || has("fastopt"))?;
                self.scopes.pop();
            }
            Does::Switch(value, cases) => {
                let v = self.expr(value)?;
                self.spot = s.spot;
                let v = self.cast(v, &if self.is_old() { Type::INT } else { Type::UINT })?.v[0];
                let left = self.slots(&[ZERO]);
                self.exits.push(Exit::Switch(left));
                self.scopes.push(HashMap::new());
                self.cases(v, cases, 0)?;
                self.scopes.pop();
                self.exits.pop();
            }
            Does::Return(value) => {
                let (ty, at) = self.frames.last().expect("a function").result.clone();
                if let Some(e) = value {
                    let v = self.expr(e)?;
                    self.spot = e.spot;
                    let v = self.cast(v, &ty)?;
                    let slots: Vec<u32> = (at as u32..).take(v.v.len()).collect();
                    self.write_all(&slots, &v.v);
                }
                let yes = self.code.truth(true);
                self.write(self.frames.last().unwrap().returned, yes);
                if self.is_in_loop() {
                    self.code.nodes.push(Node::Break);
                    self.reached = false;
                }
            }
            Does::Break | Does::Continue => self.jump(matches!(s.what, Does::Continue))?,
            Does::Discard => {
                let yes = self.code.truth(true);
                self.discard(yes);
            }
        }
        Ok(())
    }
    /// A statement with variables of its own, even without braces.
    fn inner(&mut self, s: &'a Statement) -> Result<()> {
        self.scopes.push(HashMap::new());
        self.statement(s)?;
        self.scopes.pop();
        Ok(())
    }
    pub fn discard(&mut self, condition: V) {
        let mut c = condition;
        for p in self.path.clone() {
            c = self.both(c, p);
        }
        const NOT_ZERO: u32 = 1 << 18;
        if c.bits() != Some(0) {
            self.code.push(DISCARD, Vec::new(), vec![Arg::One(c.into())]).flags = NOT_ZERO;
        }
    }
    fn declare(&mut self, v: &Variable) -> Result<()> {
        if v.is_static {
            // It keeps its value, but only a constant one makes sense in a shader.
            if !v.is_const && v.value.is_none() {
                return self.fail("static variables inside of functions need a value");
            }
        }
        let value = match &v.value {
            Some(e) => self.initial(e, &v.ty)?,
            None => self.zero(&v.ty),
        };
        let at = self.slots(&value.v);
        let ty = if matches!(value.ty, Type::Object(_)) { value.ty } else { v.ty.clone() };
        self.scopes.last_mut().unwrap().insert(v.name.clone(), Named::Slots(ty, at));
        Ok(())
    }
    fn cases(&mut self, v: V, cases: &'a [Case], n: usize) -> Result<()> {
        let Some(case) = cases.get(n) else {
            let default = cases.iter().find(|c| c.values.iter().any(Option::is_none));
            return default.map_or(Ok(()), |c| self.list(&c.body));
        };
        if case.values.iter().any(Option::is_none) {
            return self.cases(v, cases, n + 1); // it comes last
        }
        let mut is_it = ZERO;
        for value in case.values.iter().flatten() {
            let value = self.expr(value)?;
            let value = self.cast(value, &if self.is_old() { Type::INT } else { Type::UINT })?.v[0];
            let same = self.code.one(if self.is_old() { EQ } else { IEQ }, &[v.into(), value.into()]);
            is_it = self.either(is_it, same);
        }
        self.branch(is_it, true, |l| l.list(&case.body), |l| l.cases(v, cases, n + 1))
    }
    fn jump(&mut self, continues: bool) -> Result<()> {
        let first = self.frames.last().map_or(0, |f| f.exits);
        let found = self.exits[first..].iter().rev().find(|e| !continues || !matches!(e, Exit::Switch(_))).cloned();
        let yes = self.code.truth(true);
        match found {
            Some(Exit::Loop(step, condition)) => {
                if continues {
                    self.round_ends(step, condition)?;
                }
                self.code.nodes.push(if continues { Node::Continue } else { Node::Break });
                self.reached = false;
            }
            Some(Exit::Written(a, b)) => self.write(if continues { b } else { a }, yes),
            Some(Exit::Switch(a)) => self.write(a, yes),
            None => return self.fail("break and continue need a loop"),
        }
        Ok(())
    }

    // --- Loops ---

    fn round_ends(&mut self, step: Option<&'a Expr>, late: Option<&'a Expr>) -> Result<()> {
        if let Some(step) = step {
            self.expr(step)?;
        }
        if let Some(c) = late {
            let c = self.condition(c)?;
            self.code.nodes.push(Node::If(c, Vec::new(), vec![Node::Break]));
        }
        Ok(())
    }
    fn repeat(&mut self, round: Round<'a>, unrolls: bool, stays: bool) -> Result<()> {
        let can_loop = self.target.major >= 3;
        let saved = self.save();
        if !stays || !can_loop {
            let mut budget = Budget { is_strict: !unrolls && can_loop, registers: self.code.registers };
            match self.write_out(round, &mut budget) {
                Ok(true) => return Ok(()),
                // Model 2 only has loops with a fixed count. Here it gets one of model 3, which our Direct3D 9 can run.
                Ok(false) | Err(_) => {}
            }
            self.restore(&saved);
        }
        match self.stay(round) {
            Err(e) if e.needs_constant => {
                self.restore(&saved);
                let mut budget = Budget { is_strict: false, registers: 0 };
                if self.write_out(round, &mut budget)? { Ok(()) } else { Err(e) }
            }
            other => other,
        }
    }
    /// Repeats the code for each round. False if that is not a good idea.
    fn write_out(&mut self, round: Round<'a>, budget: &mut Budget) -> Result<bool> {
        let first = self.slots(&[ZERO, ZERO]);
        self.exits.push(Exit::Written(first, first + 1));
        let result = self.one_round(round, budget, 0)?;
        self.exits.pop();
        Ok(result)
    }
    fn one_round(&mut self, round: Round<'a>, budget: &mut Budget, n: u32) -> Result<bool> {
        const MOST: u32 = 1024;
        const MOST_STRICT: u32 = 32;
        const MOST_REGISTERS: u32 = 3000;
        if n > MOST || budget.is_strict && (n > MOST_STRICT || self.code.registers - budget.registers > MOST_REGISTERS) {
            return Ok(false);
        }
        let Some(c) = round.condition.filter(|_| !round.is_late || n > 0) else { return self.write_body(round, budget, n) };
        let c = self.condition(c)?;
        match c.bits() {
            Some(0) => Ok(true),
            Some(_) => self.write_body(round, budget, n),
            None if budget.is_strict => Ok(false),
            None => {
                let mut result = true;
                self.branch(c, true, |l| {
                    result = l.write_body(round, budget, n)?;
                    Ok(())
                }, |_| Ok(()))?;
                Ok(result)
            }
        }
    }
    fn write_body(&mut self, round: Round<'a>, budget: &mut Budget, n: u32) -> Result<bool> {
        let Some(Exit::Written(left, skipped)) = self.exits.last().cloned() else { unreachable!() };
        self.write(skipped, ZERO);
        self.inner(round.body)?;
        self.write(skipped, ZERO);
        if !self.reached {
            return Ok(true);
        }
        let returned = self.frames.last().map_or(left, |f| f.returned);
        let (a, b) = (self.read(left), self.read(returned));
        let gone = self.either(a, b);
        match gone.bits() {
            Some(0) => {
                if let Some(step) = round.step {
                    self.expr(step)?;
                }
                self.one_round(round, budget, n + 1)
            }
            Some(_) => Ok(true),
            None if budget.is_strict => Ok(false),
            None => {
                let mut result = true;
                self.branch(gone, true, |_| Ok(()), |l| {
                    if let Some(step) = round.step {
                        l.expr(step)?;
                    }
                    result = l.one_round(round, budget, n + 1)?;
                    Ok(())
                })?;
                Ok(result)
            }
        }
    }
    /// A loop in the code. Which slots change in it is only known afterwards, so it is made until nothing new turns up.
    fn stay(&mut self, round: Round<'a>) -> Result<()> {
        let mut pins: BTreeSet<usize> = BTreeSet::new();
        let mark = self.written.len();
        loop {
            let saved = self.save();
            let mut mine = Vec::new();
            for s in &pins {
                if self.env[*s].pin.is_none() {
                    let v = self.read(*s);
                    let r = self.code.register();
                    self.code.set(To::Reg(r), v);
                    self.env[*s].pin = Some(r);
                    mine.push(*s);
                }
                self.env[*s].is_known = false;
            }
            let len = self.env.len();
            let late = round.condition.filter(|_| round.is_late);
            self.exits.push(Exit::Loop(round.step, late));
            let ((), body) = self.apart(|l| {
                if let Some(c) = round.condition.filter(|_| !round.is_late) {
                    let c = l.condition(c)?;
                    match c.bits() {
                        Some(0) => l.code.nodes.push(Node::Break),
                        Some(_) => {}
                        None => l.code.nodes.push(Node::If(c, Vec::new(), vec![Node::Break])),
                    }
                }
                l.inner(round.body)?;
                if l.reached { l.round_ends(round.step, late) } else { Ok(()) }
            })?;
            self.reached = true;
            self.exits.pop();
            let new: BTreeSet<usize> = self.written[mark..].iter().copied().filter(|s| *s < len && !pins.contains(s)).collect();
            if !new.is_empty() {
                pins.extend(new);
                self.restore(&saved);
                continue;
            }
            self.env.truncate(len);
            self.code.nodes.push(Node::Loop(body));
            for s in &pins {
                self.env[*s].is_known = false;
            }
            for s in mine {
                self.read(s);
                self.env[s].pin = None;
            }
            return Ok(());
        }
    }
}
#[derive(Clone, Copy)]
struct Round<'a> {
    condition: Option<&'a Expr>,
    step: Option<&'a Expr>,
    body: &'a Statement,
    is_late: bool,
}
struct Budget {
    /// Stops when a loop in the code would be better.
    is_strict: bool,
    registers: u32,
}

/// Instructions that may run even if their result is not needed.
fn is_cheap(i: &Inst) -> bool {
    let is_slow = matches!(i.op, SAMPLE..=SAMPLE_B | LD | LD_MS | DISCARD | EMIT | CUT | UDIV | SINCOS | DERIV_X | DERIV_Y)
        || i.op >= DCL_RESOURCE && !matches!(i.op, RCP | F32TOF16 | F16TOF32 | UBFE | IBFE | BFI | BFREV | COUNTBITS);
    !is_slow && i.to.iter().all(|t| matches!(t, To::Reg(_)))
}
/// Whether a statement always ends with a jump.
fn leaves(s: &Statement) -> bool {
    match &s.what {
        Does::Return(_) | Does::Break | Does::Continue => true,
        Does::Block(list) => list.last().is_some_and(leaves),
        Does::If(_, a, Some(b)) => leaves(a) && leaves(b),
        _ => false,
    }
}
/// Whether there is any jump in it.
fn can_leave(s: &Statement) -> bool {
    match &s.what {
        Does::Return(_) | Does::Break | Does::Continue => true,
        Does::Block(list) => list.iter().any(can_leave),
        Does::If(_, a, b) => can_leave(a) || b.as_ref().is_some_and(|b| can_leave(b)),
        Does::Loop(.., body, _) => can_leave(body),
        Does::Switch(_, cases) => cases.iter().any(|c| c.body.iter().any(can_leave)),
        _ => false,
    }
}
/// The places that a name such as `xyz`, `rg`, `_m00_m11` or `_11` means.
fn swizzle(n: &Num, name: &str) -> Option<Vec<usize>> {
    if n.form == Form::Matrix {
        let mut all = Vec::new();
        for part in name.strip_prefix('_')?.split('_') {
            let (digits, first) = match part.strip_prefix('m') {
                Some(digits) => (digits, 0),
                None => (part, 1),
            };
            let &[r, c] = digits.as_bytes() else { return None };
            let (r, c) = (u32::from(r).checked_sub(48 + first)?, u32::from(c).checked_sub(48 + first)?);
            if r >= n.rows || c >= n.columns {
                return None;
            }
            all.push((r * n.columns + c) as usize);
        }
        return (all.len() <= 4).then_some(all);
    }
    let set = if "xyzw".contains(name.chars().next()?) { "xyzw" } else { "rgba" };
    let all: Option<Vec<usize>> = name.chars().map(|c| set.find(c).filter(|i| *i < n.columns as usize)).collect();
    all.filter(|a| a.len() <= 4)
}
