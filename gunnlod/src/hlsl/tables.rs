//! What a compiled shader says about itself: the signatures, and the part RDEF with its buffers, variables and resources.
//! `reflect.rs` reads the same tables.
use super::code::*;
use super::emit::{has_counter, is_texture_buffer, return_kind, Binds};
use super::entry::{file, Compiled, Part};
use super::layout;
use super::tree::*;
use crate::dxbc::Stage;
use std::collections::{HashMap, HashSet};

/// Bytes with places that are filled in later.
#[derive(Default)]
struct Table {
    bytes: Vec<u8>,
    names: HashMap<String, u32>,
}
impl Table {
    fn words(&mut self, words: &[u32]) -> u32 {
        let at = self.bytes.len() as u32;
        self.bytes.extend(words.iter().flat_map(|w| w.to_le_bytes()));
        at
    }
    fn set(&mut self, at: u32, word: u32) {
        self.bytes[at as usize..][..4].copy_from_slice(&word.to_le_bytes());
    }
    fn align(&mut self) {
        // What the original fills gaps with
        while self.bytes.len() % 4 != 0 {
            self.bytes.push(0xab);
        }
    }
    /// Each name is there once.
    fn name(&mut self, name: &str) -> u32 {
        if let Some(at) = self.names.get(name) {
            return *at;
        }
        let at = self.bytes.len() as u32;
        self.bytes.extend(name.as_bytes());
        self.bytes.push(0);
        self.names.insert(name.into(), at);
        at
    }
}

/// `extra` adds the stream in front of each element.
fn signature(parts: &[&Part], used: impl Fn(&Part) -> u8, extra: bool) -> Vec<u8> {
    let mut t = Table::default();
    let size = if extra { 7 } else { 6 };
    t.words(&[parts.len() as u32, 8]);
    t.words(&vec![0; parts.len() * size]);
    for (i, p) in parts.iter().enumerate() {
        let name = t.name(&p.name);
        let kind = match p.base {
            Base::Float => 3,
            Base::Int => 2,
            _ => 1,
        };
        let mut words = vec![name, p.index, p.system, kind, p.register, u32::from(p.mask) | u32::from(used(p)) << 8];
        if extra {
            words.insert(0, p.stream);
        }
        for (n, w) in words.into_iter().enumerate() {
            t.set((8 + (i * size + n) * 4) as u32, w);
        }
    }
    t.align();
    t.bytes
}

/// D3D_SHADER_VARIABLE_CLASS and D3D_SHADER_VARIABLE_TYPE
fn class_of(ty: &Type) -> (u32, u32, u32, u32) {
    match ty {
        Type::Num(n) => {
            let class = match n.form {
                Form::Scalar => 0,
                Form::Vector => 1,
                Form::Matrix if n.by_rows => 2,
                Form::Matrix => 3,
            };
            let kind = match n.base {
                Base::Bool => 1,
                Base::Int => 2,
                Base::Uint => 19,
                Base::Float => 3,
            };
            (class, kind, n.rows, n.columns)
        }
        Type::Struct(_) => (5, 0, 1, ty.count() as u32),
        _ => (4, 0, 0, 0),
    }
}
struct Describer {
    t: Table,
    is_new: bool,
    /// Types that are written already, by their description.
    known: HashMap<String, u32>,
}
impl Describer {
    fn kind(&mut self, ty: &Type, is_tight: bool) -> u32 {
        let (inner, elements) = ty.innermost();
        let elements = if matches!(ty, Type::Array(..)) { elements } else { 0 };
        let (class, kind, rows, columns) = class_of(inner);
        let text = format!("{class} {elements} {} {:?} {is_tight}", inner.name(), if let Type::Struct(s) = inner { std::rc::Rc::as_ptr(s) as usize } else { 0 });
        if let Some(at) = self.known.get(&text) {
            return *at;
        }
        let mut members = Vec::new();
        if let Type::Struct(s) = inner {
            let mut end = 0;
            for m in &s.members {
                let at = if is_tight { end } else { layout::fit(&m.ty, end, false) };
                end = at + if is_tight { m.ty.count() as u32 * 4 } else { layout::size(&m.ty, false) };
                members.push((self.t.name(&m.name), self.kind(&m.ty, is_tight), at));
            }
        }
        let name = self.t.name(&inner.name());
        self.t.align();
        let words: Vec<u32> = members.iter().flat_map(|(a, b, c)| [*a, *b, *c]).collect();
        let first = if members.is_empty() { 0 } else { self.t.words(&words) };
        let at = self.t.words(&[class | kind << 16, rows | columns << 16, elements | (members.len() as u32) << 16, first]);
        if self.is_new {
            self.t.words(&[0, 0, 0, 0, name]);
        }
        self.known.insert(text, at);
        at
    }
}
struct Variable {
    name: String,
    at: u32,
    size: u32,
    is_used: bool,
    ty: Type,
    value: Option<Vec<u8>>,
}
struct Group {
    name: String,
    kind: u32,
    size: u32,
    variables: Vec<Variable>,
    is_tight: bool,
}

/// `values` has the first values of variables that the text gives, in bytes as they lie in their buffer.
fn description(c: &Compiled, binds: &Binds, program: &Program, values: &HashMap<usize, Vec<u8>>, flags: u32) -> Vec<u8> {
    let t = c.target;
    let is_new = t.major >= 5;
    let used = used_bytes(c);
    let mut groups = Vec::new();
    let of_buffer = |b: usize, kind: u32| {
        let buffer = &program.buffers[b];
        let mut size = 0;
        let variables = layout::places(program, buffer, false).into_iter().map(|(v, at)| {
            let variable = &program.globals[v].variable;
            let len = layout::size(&variable.ty, false);
            size = size.max(at + len);
            // Without knowing the vector, all of the buffer counts.
            let is_used = kind == 1 || used.contains(&(b as u16, u32::MAX)) || (at / 4..(at + len).div_ceil(4)).any(|i| used.contains(&(b as u16, i)));
            Variable { name: variable.name.to_string(), at, size: len, is_used, ty: variable.ty.clone(), value: values.get(&v).cloned() }
        }).collect();
        Group { name: buffer.name.to_string(), kind, size: size.next_multiple_of(16), variables, is_tight: false }
    };
    groups.extend(binds.buffers.keys().map(|b| of_buffer(*b as usize, 0)));
    for n in binds.resources.keys() {
        let r = &c.resources[*n as usize];
        if is_texture_buffer(r.global) {
            groups.push(of_buffer(r.global - super::lower::TEXTURE_BUFFERS, 1));
        } else if let (Object::Structured { element, .. }, true) = (&r.ty, is_new) {
            let size = element.count() as u32 * 4;
            let ty = (**element).clone();
            let variable = Variable { name: "$Element".into(), at: 0, size, is_used: true, ty, value: None };
            groups.push(Group { name: r.name.to_string(), kind: 3, size, variables: vec![variable], is_tight: true });
        }
    }

    // What is bound, with samplers first and buffers last
    let has_space = (t.major, t.minor) == (5, 1);
    let mut bindings: Vec<(u32, String, Vec<u32>)> = Vec::new();
    for (n, bind) in &binds.resources {
        let r = &c.resources[*n as usize];
        const NONE: u32 = u32::MAX;
        let (order, kind, returns, dimension, samples, mut more) = match &r.ty {
            Object::Sampler => (0, 3, 0, 0, 0, 0),
            Object::Comparer => (0, 3, 0, 0, 0, 2),
            Object::Texture { .. } if is_texture_buffer(r.global) => (1, 1, 0, 0, 0, 0),
            Object::Texture { shape, is_writable, element, samples, .. } => {
                let dimension = match shape {
                    Shape::Buffer => 1,
                    Shape::D1 => 2,
                    Shape::D1Array => 3,
                    Shape::D2 => 4,
                    Shape::D2Array => 5,
                    Shape::D2Samples => 6,
                    Shape::D2SamplesArray => 7,
                    Shape::D3 => 8,
                    Shape::Cube => 9,
                    Shape::CubeArray => 10,
                };
                let samples = if shape.has_samples() { *samples } else { NONE };
                let parts = (element.count() - 1) << 2;
                (if *is_writable { 2 } else { 1 }, if *is_writable { 4 } else { 2 }, return_kind(element.base), dimension, samples, parts)
            }
            Object::Bytes { is_writable, .. } => (if *is_writable { 2 } else { 1 }, if *is_writable { 8 } else { 7 }, 6, 1, 0, 0),
            Object::Structured { element, access, .. } => {
                let kind = match access {
                    Access::Read => 5,
                    Access::Append => 9,
                    Access::Consume => 10,
                    Access::Write if has_counter(c, binds, *bind) => 11,
                    Access::Write => 6,
                };
                (if kind == 5 { 1 } else { 2 }, kind, 6, 1, element.count() as u32 * 4, 0)
            }
            _ => continue,
        };
        let letter = super::emit::letter(&r.ty);
        more |= r.register.place.is_some_and(|(l, _)| l == letter) as u32;
        let mut words = vec![kind, returns, dimension, samples, bind.register, r.count, more];
        if has_space {
            words.extend([bind.space, bind.id]);
        }
        bindings.push((order, r.name.to_string(), words));
    }
    for (b, (bind, _)) in &binds.buffers {
        let buffer = &program.buffers[*b as usize];
        let mut words = vec![0, 0, 0, 0, bind.register, 1, buffer.register.place.is_some() as u32];
        if has_space {
            words.extend([bind.space, bind.id]);
        }
        bindings.push((3, buffer.name.to_string(), words));
    }
    bindings.sort_by_key(|b| b.0);

    let kind = match t.stage {
        Stage::Pixel => 0xffff,
        Stage::Vertex => 0xfffe,
        Stage::Geometry => 0x4753,
        Stage::Hull => 0x4853,
        Stage::Domain => 0x4453,
        _ => 0x4353,
    };
    let mut d = Describer { t: Table::default(), is_new, known: HashMap::new() };
    d.t.words(&[groups.len() as u32, 0, bindings.len() as u32, 0, kind << 16 | t.major << 8 | t.minor, flags, 0]);
    if is_new {
        let size = if has_space { 40 } else { 32 };
        d.t.words(&[u32::from_le_bytes(*b"RD11"), 60, 24, size, 40, 36, 12, 0]);
    }
    let first_binding = d.t.words(&[]);
    let size = bindings.first().map_or(0, |b| b.2.len() + 1);
    d.t.words(&vec![0; size * bindings.len()]);
    for (i, (_, name, words)) in bindings.iter().enumerate() {
        let name = d.t.name(name);
        let at = first_binding + (i * size * 4) as u32;
        d.t.set(at, name);
        words.iter().enumerate().for_each(|(n, w)| d.t.set(at + 4 + n as u32 * 4, *w));
    }
    d.t.align();
    let first_group = d.t.words(&vec![0; groups.len() * 6]);
    for (i, g) in groups.iter().enumerate() {
        let name = d.t.name(&g.name);
        let mut rows = Vec::new();
        for v in &g.variables {
            let name = d.t.name(&v.name);
            let kind = d.kind(&v.ty, g.is_tight);
            d.t.align();
            let value = v.value.as_ref().map_or(0, |bytes| {
                let at = d.t.words(&[]);
                d.t.bytes.extend(bytes);
                d.t.align();
                at
            });
            rows.extend([name, v.at, v.size, (v.is_used as u32) << 1, kind, value]);
            if is_new {
                rows.extend([u32::MAX, 0, u32::MAX, 0]);
            }
        }
        d.t.align();
        let at = d.t.words(&rows);
        for (n, w) in [name, g.variables.len() as u32, at, g.size, 0, g.kind].into_iter().enumerate() {
            d.t.set(first_group + (i * 24 + n * 4) as u32, w);
        }
    }
    let creator = d.t.name("Suttung HLSL compiler");
    d.t.align();
    d.t.set(4, if groups.is_empty() { 0 } else { first_group });
    d.t.set(12, first_binding);
    d.t.set(24, creator);
    d.t.bytes
}
/// The numbers of buffers that the code reads, as the buffer and a fourth of the byte. u32::MAX stands for all.
fn used_bytes(c: &Compiled) -> HashSet<(u16, u32)> {
    let mut used = HashSet::new();
    for phase in &c.phases {
        each(&phase.nodes, &mut |n| {
            if let Node::Inst(i) = n {
                used.extend(sources(i).filter_map(|v| match v {
                    V::Buffer(b, vector, component) => Some((b, u32::from(vector) * 4 + u32::from(component))),
                    _ => None,
                }));
                used.extend(i.args.iter().filter_map(|a| match a {
                    // The fixed part of the place is inside of the variable.
                    Arg::Chosen(Many::Buffer(b), vector, component, _) => Some((*b, vector * 4 + u32::from(*component))),
                    _ => None,
                }));
            }
        });
    }
    used
}

/// Puts the finished shader together.
pub fn file(c: &mut Compiled, program: &Program, values: &HashMap<usize, Vec<u8>>, flags: u32) -> Vec<u8> {
    let binds = super::emit::bind(c, program);
    let t = c.target;
    let (words, count, temporaries) = super::emit::write(c, &binds);
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let about = description(c, &binds, program, values, flags);

    let mut read: HashMap<(u8, u8), u8> = HashMap::new();
    // What each phase writes. Only hull shaders have two of them.
    let mut written: [HashMap<u8, u8>; 2] = Default::default();
    for (n, phase) in c.phases.iter().enumerate() {
        let written = &mut written[n];
        each(&phase.nodes, &mut |n| {
            if let Node::Inst(i) = n {
                for t in &i.to {
                    if let To::Out(register, component) = t {
                        *written.entry(*register).or_default() |= 1 << component;
                    }
                }
                for v in sources(i) {
                    if let V::In(kind, _, register, component) = v {
                        *read.entry((kind, register)).or_default() |= 1 << component;
                    }
                }
                for a in &i.args {
                    if let Arg::Chosen(Many::Vertices(kind, register), _, component, _) = a {
                        *read.entry((*kind, *register)).or_default() |= 1 << component;
                    }
                }
            }
        });
    }
    let used = |kinds: &[u8], p: &Part| {
        if p.special != 0 {
            return read.get(&(p.special, 0)).copied().unwrap_or(0);
        }
        kinds.iter().filter_map(|k| read.get(&(*k, p.register as u8))).fold(0, |a, b| a | b) & p.mask
    };
    // Registers such as the number of a thread are not part of signatures.
    let is_listed = |p: &&Part| p.special == 0 || t.stage == Stage::Geometry && p.special == file::PRIMITIVE
        || matches!(p.special, file::INPUT_COVERAGE | file::DEPTH | file::COVERAGE | file::DEPTH_GREATER | file::DEPTH_LESS);
    let listed = |parts: &'_ [Part]| -> Vec<Part> {
        let mut parts: Vec<Part> = parts.iter().filter(is_listed).cloned().collect();
        parts.sort_by_key(|p| (p.stream, p.register, p.mask.trailing_zeros()));
        parts
    };
    let (inputs, outputs, patch) = (listed(&c.inputs), listed(&c.outputs), listed(&c.patch));
    let inputs = signature(&inputs.iter().collect::<Vec<_>>(), |p| used(&[file::INPUT, file::POINTS], p), false);
    let has_streams = t.stage == Stage::Geometry && t.major >= 5 && outputs.iter().any(|p| p.stream > 0);
    // For outputs this is what the shader never writes.
    let open = |phase: usize, p: &Part| {
        let all = if p.special != 0 { p.mask } else { written[phase].get(&(p.register as u8)).copied().unwrap_or(0) };
        !(all & p.mask) & 15
    };
    let outputs = signature(&outputs.iter().collect::<Vec<_>>(), |p| open(0, p), has_streams);
    let mut statistics = [0u32; 37];
    (statistics[0], statistics[1]) = (count, temporaries);
    let statistics: Vec<u8> = statistics.iter().flat_map(|w| w.to_le_bytes()).collect();
    let mut parts: Vec<(&[u8; 4], &[u8])> = vec![(b"RDEF", &about), (b"ISGN", &inputs), (if has_streams { b"OSG5" } else { b"OSGN" }, &outputs)];
    let patch = signature(&patch.iter().collect::<Vec<_>>(), |p| if t.stage == Stage::Hull { open(1, p) } else { used(&[file::PATCH], p) }, false);
    if matches!(t.stage, Stage::Hull | Stage::Domain) {
        parts.push((b"PCSG", &patch));
    }
    parts.push((if t.major >= 5 { b"SHEX" } else { b"SHDR" }, &code));
    parts.push((b"STAT", &statistics));
    crate::reflect::container(&parts)
}
