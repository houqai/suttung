//! The function where a shader begins: what comes into it, what goes out, and in which registers.
use super::code::*;
use super::lower::{Lower, Place, Resource, Root, Target, Val};
use super::tree::*;
use super::Result;
use crate::dxbc::{system, Stage};
use crate::op::*;
use std::rc::Rc;

/// The numbers of kinds of registers in operands.
pub mod file {
    pub const INPUT: u8 = 1;
    pub const PRIMITIVE: u8 = 11;
    pub const DEPTH: u8 = 12;
    pub const COVERAGE: u8 = 15;
    pub const OUTPUT_POINT: u8 = 22;
    pub const POINTS: u8 = 25;
    pub const OUTPUT_POINTS: u8 = 26;
    pub const PATCH: u8 = 27;
    pub const DOMAIN: u8 = 28;
    pub const THREAD: u8 = 32;
    pub const GROUP: u8 = 33;
    pub const THREAD_IN_GROUP: u8 = 34;
    pub const INPUT_COVERAGE: u8 = 35;
    pub const THREAD_INDEX: u8 = 36;
    pub const GEOMETRY_INSTANCE: u8 = 37;
    pub const DEPTH_GREATER: u8 = 38;
    pub const DEPTH_LESS: u8 = 39;
}
/// One register, or a part of it, in a signature.
#[derive(Clone, Debug)]
pub struct Part {
    pub name: String,
    pub index: u32,
    /// The meaning that the signature gives.
    pub system: u32,
    /// The meaning in declarations, which tells factors of tessellation apart.
    pub declared: u32,
    pub base: Base,
    /// u32::MAX for those without a number.
    pub register: u32,
    /// The kind of a register without a number.
    pub special: u8,
    pub mask: u8,
    pub interpolation: u32,
    pub stream: u32,
}
/// A part of a shader with its own registers. Only hull shaders have several.
pub struct Phase {
    /// The instruction that begins it, or 0.
    pub begins: u32,
    pub nodes: Vec<Node>,
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Settings {
    pub group: [u32; 3],
    /// Of a geometry shader: the kinds of primitives, the most vertices, and how often it runs.
    pub primitive: u32,
    pub topology: u32,
    pub most: u32,
    pub instances: u32,
    pub domain: u32,
    pub partition: u32,
    pub output_primitive: u32,
    pub input_points: u32,
    pub output_points: u32,
    pub most_factor: Option<f32>,
    pub early_depth: bool,
    pub is_exact: bool,
}
pub struct Compiled {
    pub target: Target,
    pub phases: Vec<Phase>,
    pub code: Code,
    pub inputs: Vec<Part>,
    pub outputs: Vec<Part>,
    pub patch: Vec<Part>,
    pub settings: Settings,
    pub resources: Vec<Resource>,
    /// The sizes of memory that groups share.
    pub shared: Vec<u32>,
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    In,
    Out,
    /// What is the same for a whole patch.
    Patch,
}
/// Numbers that follow each other in one or several registers.
struct Leaf {
    semantic: Semantic,
    rows: Vec<Vec<usize>>,
    base: Base,
    interpolation: u32,
}
fn is(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Gives numbers their places in registers, in the same way for the outputs of one stage and the inputs of the next.
#[derive(Default)]
struct Packer {
    /// How many components are taken, and what the register is for.
    registers: Vec<(u32, u32, u32)>,
}
impl Packer {
    /// The register and the first component for `rows` registers with `count` numbers each.
    fn place(&mut self, rows: usize, count: u32, interpolation: u32, system: u32) -> (u32, u32) {
        // Values of the same kind share registers. A position, and distances for clipping, are kinds of their own.
        let kind = match system {
            system::POSITION => 1,
            system::CLIP_DISTANCE | 3 => 2,
            _ => 0,
        };
        let fits = |at: usize, registers: &[(u32, u32, u32)]| {
            (at..at + rows).all(|r| registers.get(r).is_none_or(|(used, i, k)| used + count <= 4 && *i == interpolation && *k == kind))
        };
        // Factors of tessellation are always the first number of their register.
        const FACTORS: std::ops::RangeInclusive<u32> = 11..=16;
        let first_free = if FACTORS.contains(&system) { self.registers.len() } else { 0 };
        // The register with the most free components is the best one, and among equals the first.
        let fullest = |at: usize| self.registers[at..at + rows].iter().map(|r| r.0).max();
        let inside = first_free..(self.registers.len() + 1).saturating_sub(rows);
        let at = inside.filter(|at| fits(*at, &self.registers)).min_by_key(|at| fullest(*at));
        let at = at.unwrap_or_else(|| (first_free..=self.registers.len()).find(|at| fits(*at, &self.registers)).unwrap());
        let first = (at..at + rows).filter_map(|r| self.registers.get(r)).map(|r| r.0).max().unwrap_or(0);
        if self.registers.len() < at + rows {
            self.registers.resize(at + rows, (0, interpolation, kind));
        }
        self.registers[at..at + rows].iter_mut().for_each(|r| r.0 = first + count);
        (at as u32, first)
    }
}

impl<'a> Lower<'a> {
    /// The parts of a type that have a semantic.
    fn leaves(&self, ty: &Type, semantic: Option<&Semantic>, interpolation: u32, at: &mut usize, out: &mut Vec<Leaf>) -> Result<()> {
        match ty {
            Type::Num(n) => {
                let Some(semantic) = semantic else { return self.fail("a value that goes into or out of a shader has no semantics") };
                let (rows, columns) = (n.rows as usize, n.columns as usize);
                let rows = match n.form {
                    Form::Matrix if !n.by_rows => (0..columns).map(|c| (0..rows).map(|r| *at + r * columns + c).collect()).collect(),
                    _ => (0..rows).map(|r| (0..columns).map(|c| *at + r * columns + c).collect()).collect(),
                };
                *at += n.count() as usize;
                out.push(Leaf { semantic: semantic.clone(), rows, base: n.base, interpolation });
            }
            Type::Array(t, n) => {
                let mut semantic = semantic.cloned();
                let first = out.len();
                for _ in 0..*n {
                    let before = out.len();
                    self.leaves(t, semantic.as_ref(), interpolation, at, out)?;
                    let used: usize = out[before..].iter().map(|l| l.rows.len()).sum();
                    if let Some(s) = &mut semantic {
                        s.index += used as u32;
                    }
                }
                // An array of numbers is one block of registers.
                if matches!(**t, Type::Num(_)) {
                    let more: Vec<Vec<usize>> = out.drain(first + 1..).flat_map(|l| l.rows).collect();
                    out[first].rows.extend(more);
                }
            }
            Type::Struct(s) => {
                let mut outer = semantic.cloned();
                for m in &s.members {
                    let interpolation = if m.interpolation != 0 { m.interpolation } else { interpolation };
                    // A semantic of the whole structure goes on counting through its members.
                    let before = out.len();
                    match &outer {
                        Some(o) => self.leaves(&m.ty, Some(&o.clone()), interpolation, at, out)?,
                        None => self.leaves(&m.ty, m.semantic.as_ref(), interpolation, at, out)?,
                    }
                    let used: usize = out[before..].iter().map(|l| l.rows.len()).sum();
                    if let Some(o) = &mut outer {
                        o.index += used as u32;
                    }
                }
            }
            _ => return self.fail(format!("'{}' cannot go into or out of a shader", ty.name())),
        }
        Ok(())
    }
    /// The meaning of a name in a signature. None if the value has no place in the signature but a register of its own.
    fn meaning(&self, name: &str, index: u32, way: Way) -> Result<(u32, u32, u8)> {
        let stage = self.target.stage;
        let plain = |n: u32| Ok((n, n, 0));
        let special = |f: u8| Ok((0, 0, f));
        if name.len() < 3 || !name[..3].eq_ignore_ascii_case("SV_") {
            return plain(0);
        }
        let lower = name[3..].to_ascii_lowercase();
        let is_input = way == Way::In;
        match &*lower {
            // For these it is a value like any other.
            "position" if stage == Stage::Vertex && is_input || stage == Stage::Hull && !is_input || stage == Stage::Domain && is_input => {
                plain(0)
            }
            "position" => plain(system::POSITION),
            "clipdistance" => plain(system::CLIP_DISTANCE),
            "culldistance" => plain(3),
            "rendertargetarrayindex" => plain(system::TARGET_ARRAY_INDEX),
            "viewportarrayindex" => plain(system::VIEWPORT_INDEX),
            "vertexid" => plain(system::VERTEX_ID),
            "primitiveid" if is_input && matches!(stage, Stage::Geometry | Stage::Hull | Stage::Domain) => special(file::PRIMITIVE),
            "primitiveid" => plain(system::PRIMITIVE_ID),
            "instanceid" => plain(system::INSTANCE_ID),
            "isfrontface" => plain(system::IS_FRONT_FACE),
            "sampleindex" => plain(system::SAMPLE_INDEX),
            "target" if stage == Stage::Pixel => plain(0),
            "depth" => special(file::DEPTH),
            "depthgreaterequal" => special(file::DEPTH_GREATER),
            "depthlessequal" => special(file::DEPTH_LESS),
            "coverage" => special(if is_input { file::INPUT_COVERAGE } else { file::COVERAGE }),
            "dispatchthreadid" => special(file::THREAD),
            "groupid" => special(file::GROUP),
            "groupthreadid" => special(file::THREAD_IN_GROUP),
            "groupindex" => special(file::THREAD_INDEX),
            "gsinstanceid" => special(file::GEOMETRY_INSTANCE),
            "outputcontrolpointid" => special(file::OUTPUT_POINT),
            "domainlocation" => special(file::DOMAIN),
            "tessfactor" | "insidetessfactor" => {
                let is_inside = lower.starts_with('i');
                let (meaning, declared) = match (self.settings.domain, is_inside) {
                    (3, false) => (11, 11 + index),
                    (3, true) => (12, 15 + index),
                    (2, false) => (13, 17 + index),
                    (2, true) => (14, 20),
                    _ => (16 - index.min(1), 22 - index.min(1)),
                };
                Ok((meaning, declared, 0))
            }
            _ => self.fail(format!("invalid semantic '{name}' for this kind of shader")),
        }
    }
    /// Gives all numbers of a type places in registers. The result has the register and the component for each of them,
    /// with the kind of register for those without a number.
    #[allow(clippy::too_many_arguments)]
    fn places(
        &mut self, ty: &Type, semantic: Option<&Semantic>, interpolation: u32, way: Way, stream: u32, packer: &mut Packer, parts: &mut Vec<Part>,
    ) -> Result<Vec<(u8, u8, u8)>> {
        let (mut leaves, mut at) = (Vec::new(), 0);
        self.leaves(ty, semantic, interpolation, &mut at, &mut leaves)?;
        let mut out = vec![(0, 0, 0); at];
        let stage = self.target.stage;
        for leaf in leaves {
            let mut name = leaf.semantic.name.clone();
            let first = leaf.semantic.index;
            let is_target = stage == Stage::Pixel && way == Way::Out;
            if self.target.is_compatible && !self.is_old() {
                // The names from before model 4
                let new = match (&*name.to_ascii_uppercase(), stage, way) {
                    ("COLOR", Stage::Pixel, Way::Out) => "SV_Target",
                    ("DEPTH", Stage::Pixel, Way::Out) => "SV_Depth",
                    ("VPOS" | "POSITION", Stage::Pixel, Way::In) => "SV_Position",
                    ("VFACE", Stage::Pixel, Way::In) => "SV_IsFrontFace",
                    ("POSITION" | "POSITIONT", Stage::Vertex | Stage::Geometry | Stage::Domain, Way::Out) => "SV_Position",
                    _ => "",
                };
                if !new.is_empty() {
                    name = new.into();
                }
            }
            if self.is_old() {
                // And the other way round
                let old = match &*name.to_ascii_uppercase() {
                    "SV_TARGET" => "COLOR",
                    "SV_DEPTH" => "DEPTH",
                    "SV_POSITION" if stage == Stage::Pixel => "VPOS",
                    "SV_POSITION" => "POSITION",
                    _ => "",
                };
                if !old.is_empty() {
                    name = old.into();
                }
            }
            let (system, _, special) = self.meaning(&name, first, way)?;
            let base = if system == system::IS_FRONT_FACE { Base::Uint } else { leaf.base };
            let is_sign = base != leaf.base && leaf.base == Base::Float;
            let count = leaf.rows[0].len() as u32;
            // Whole numbers cannot change inside of a triangle.
            let interpolation = match leaf.interpolation {
                _ if base != Base::Float => interpolation::FLAT,
                0 if system == system::POSITION && way == Way::In => interpolation::NO_PERSPECTIVE,
                0 => interpolation::LINEAR,
                other => other,
            };
            if special != 0 {
                for (i, n) in leaf.rows[0].iter().enumerate() {
                    out[*n] = (special, 0, i as u8);
                }
                if parts.iter().all(|p| p.special != special) {
                    let mask = (1 << count) - 1;
                    let register = u32::MAX;
                    parts.push(Part {
                        name, index: first, system, declared: 0, base: leaf.base, register, special, mask, interpolation, stream,
                    });
                }
                continue;
            }
            // Before model 4, and for vertices and targets, every value has a register of its own.
            let is_alone = self.is_old() || stage == Stage::Vertex && way == Way::In;
            let (register, component) = if is_target && is(&name, "SV_Target") {
                (first, 0)
            } else if is_alone {
                let at = packer.registers.len();
                packer.registers.resize(at + leaf.rows.len(), (4, 0, 0));
                (at as u32, 0)
            } else {
                // The position comes with its own kind of interpolation, which the stage before does not know about.
                packer.place(leaf.rows.len(), count, if system == system::POSITION { 0 } else { interpolation }, system)
            };
            for (r, row) in leaf.rows.iter().enumerate() {
                let register = register + r as u32;
                let index = first + r as u32;
                for (c, n) in row.iter().enumerate() {
                    out[*n] = (0, register as u8, component as u8 + c as u8);
                }
                let mask = ((1 << row.len()) - 1) << component;
                let declared = self.meaning(&name, index, way)?.1;
                if is_sign {
                    self.front = Some((register as u8, component as u8));
                }
                parts.push(Part { name: name.clone(), index, system, declared, base, register, special: 0, mask, interpolation, stream });
            }
        }
        Ok(out)
    }
    /// A value made of registers.
    fn arrive(&mut self, ty: &Type, places: &[(u8, u8, u8)], kind: u8, vertex: u8) -> Val {
        let mut bases = Vec::new();
        ty.bases(&mut bases);
        let v = self.all(places.len(), |l, i| {
            let (special, register, component) = places[i];
            let v = if special != 0 { V::In(special, NO_VERTEX, 0, component) } else { V::In(kind, vertex, register, component) };
            // A number that says which side is seen is 1 or -1.
            if special == 0 && kind == file::INPUT && l.front == Some((register, component)) {
                return l.code.one(MOVC, &[v.into(), float(1.0).into(), float(-1.0).into()]);
            }
            // Any bit means yes.
            if bases[i] == Some(Base::Bool) && !l.is_old() { l.code.one(INE, &[v.into(), ZERO.into()]) } else { v }
        });
        Val::new(ty.clone(), v)
    }
    fn leave(&mut self, v: &Val, places: &[(u8, u8, u8)]) {
        let mut bases = Vec::new();
        v.ty.bases(&mut bases);
        self.all(places.len(), |l, i| {
            let (special, register, component) = places[i];
            let to = if special != 0 { To::Special(special) } else { To::Out(register, component) };
            let value = if bases[i] == Some(Base::Bool) { l.convert(v.v[i], Base::Bool, Base::Uint) } else { v.v[i] };
            l.code.set(to, value);
            ZERO
        });
    }
    fn argument(&mut self, f: &Function, name: &str, i: usize) -> Result<u32> {
        let Some(e) = f.attributes.iter().find(|a| a.name == name).and_then(|a| a.arguments.get(i)) else {
            return self.fail(format!("the function '{}' needs the attribute [{name}]", f.name));
        };
        let v = self.expr(e)?;
        match self.cast(v, &Type::UINT)?.v[0] {
            V::Bits(n) => Ok(n),
            _ => self.fail(format!("[{name}] needs a constant number")),
        }
    }
    fn read_settings(&mut self, f: &Function) -> Result<()> {
        let stage = self.target.stage;
        let word = |name: &str| {
            let first = f.attributes.iter().find(|a| a.name == name)?.arguments.first()?;
            match &first.what {
                What::Text(t) => Some(t.to_ascii_lowercase()),
                _ => None,
            }
        };
        let has = |name: &str| f.attributes.iter().any(|a| a.name == name);
        let mut s = Settings { instances: 1, early_depth: has("earlydepthstencil"), ..Settings::default() };
        match stage {
            Stage::Compute => {
                for i in 0..3 {
                    s.group[i] = self.argument(f, "numthreads", i)?;
                }
            }
            Stage::Geometry => {
                s.most = self.argument(f, "maxvertexcount", 0)?;
                if has("instance") {
                    s.instances = self.argument(f, "instance", 0)?;
                }
            }
            Stage::Hull | Stage::Domain => {
                s.domain = match word("domain").as_deref() {
                    Some("isoline") => 1,
                    Some("tri") => 2,
                    Some("quad") => 3,
                    _ => return self.fail("the attribute [domain] has to be \"tri\", \"quad\" or \"isoline\""),
                };
                if stage == Stage::Hull {
                    s.partition = match word("partitioning").as_deref() {
                        Some("integer") => 1,
                        Some("pow2") => 2,
                        Some("fractional_odd") => 3,
                        Some("fractional_even") => 4,
                        _ => return self.fail("the attribute [partitioning] is missing or wrong"),
                    };
                    s.output_primitive = match word("outputtopology").as_deref() {
                        Some("point") => 1,
                        Some("line") => 2,
                        Some("triangle_cw") => 3,
                        Some("triangle_ccw") => 4,
                        _ => return self.fail("the attribute [outputtopology] is missing or wrong"),
                    };
                    s.output_points = self.argument(f, "outputcontrolpoints", 0)?;
                    if let Some(a) = f.attributes.iter().find(|a| a.name == "maxtessfactor") {
                        let v = self.expr(&a.arguments[0])?;
                        s.most_factor = self.cast(v, &Type::FLOAT)?.v[0].bits().map(f32::from_bits);
                    }
                }
            }
            _ => {}
        }
        self.settings = s;
        Ok(())
    }
    fn find(&self, name: &str) -> Result<Rc<Function>> {
        let found = self.program.functions.iter().rev().find(|f| *f.name == *name && f.body.is_some());
        found.cloned().map_or_else(|| self.fail(format!("'{name}': entrypoint not found")), Ok)
    }

    /// Compiles everything that begins with one function. `given` are the values of uniform parameters in effects.
    pub fn compile(mut self, name: &str, given: &'a [Expr]) -> Result<Compiled> {
        let f = self.find(name)?;
        self.spot = f.spot;
        self.read_settings(&f)?;
        let (mut inputs, mut outputs, mut patch) = (Vec::new(), Vec::new(), Vec::new());
        let mut phases = Vec::new();
        let begins = if self.target.stage == Stage::Hull { HS_CONTROL_POINT_PHASE } else { 0 };
        // The code for static variables, which every phase needs for itself
        let (start, env) = (self.code.nodes.clone(), self.env.clone());
        self.entry(&f, given, &mut inputs, &mut outputs, &mut patch)?;
        phases.push(Phase { begins, nodes: std::mem::take(&mut self.code.nodes) });
        if self.target.stage == Stage::Hull {
            let found = f.attributes.iter().find(|a| a.name == "patchconstantfunc").and_then(|a| a.arguments.first());
            let Some(What::Text(name)) = found.map(|e| &e.what) else {
                return self.fail("a hull shader needs the attribute [patchconstantfunc]");
            };
            let f = self.find(name)?;
            (self.code.nodes, self.env) = (start, env);
            self.fills.clear();
            self.patch_function(&f, &mut inputs, &outputs, &mut patch)?;
            phases.push(Phase { begins: HS_FORK_PHASE, nodes: std::mem::take(&mut self.code.nodes) });
        }
        for phase in &mut phases {
            clean(&mut phase.nodes, self.code.registers);
        }
        let shared = self.shared.iter().map(|(_, size)| *size).collect();
        Ok(Compiled {
            target: self.target, phases, code: self.code, inputs, outputs, patch, settings: self.settings, resources: self.resources, shared,
        })
    }
    fn entry(
        &mut self, f: &Rc<Function>, given: &'a [Expr], inputs: &mut Vec<Part>, outputs: &mut Vec<Part>, patch: &mut Vec<Part>,
    ) -> Result<()> {
        let stage = self.target.stage;
        let (mut packer_in, mut packer_out, mut packer_patch) = (Packer::default(), Packer::default(), Packer::default());
        let mut arguments = Vec::new();
        let mut results = Vec::new();
        let mut given = given.iter();
        for p in &f.parameters {
            self.spot = f.spot;
            if p.is_uniform || matches!(p.ty.innermost().0, Type::Object(Object::Texture { .. } | Object::Sampler | Object::Comparer)) {
                let place = match given.next() {
                    Some(e) => Place::value(self.expr(e)?),
                    // The caller has made a variable for it.
                    None => match self.uniform(&p.name)? {
                        Some(place) => place,
                        None => {
                            let name = Expr { spot: f.spot, what: What::Name(p.name.clone()) };
                            Place::value(self.initial(p.value.as_ref().unwrap_or(&name), &p.ty)?)
                        }
                    },
                };
                arguments.push(place);
                continue;
            }
            if let Type::Object(Object::Stream(topology, element)) = &p.ty {
                let stream = self.streams.len() as u32;
                // Each stream has registers of its own.
                let mut packer = Packer::default();
                let places = self.places(element, None, 0, Way::Out, stream, &mut packer, outputs)?;
                let to = places.iter().map(|(special, r, c)| if *special != 0 { To::Special(*special) } else { To::Out(*r, *c) }).collect();
                self.streams.push(to);
                self.settings.topology = *topology;
                arguments.push(Place::value(Val::new(p.ty.clone(), vec![V::Bits(stream)])));
                continue;
            }
            let is_list = p.primitive != 0 || p.patch != 0;
            if let (true, Type::Array(element, count)) = (is_list, &p.ty) {
                self.settings.primitive = p.primitive;
                let kind = if stage == Stage::Domain { file::POINTS } else { file::INPUT };
                let places = self.places(element, p.semantic.as_ref(), p.interpolation, Way::In, 0, &mut packer_in, inputs)?;
                if p.patch != 0 {
                    self.settings.input_points = *count;
                }
                let mut all = Vec::new();
                for vertex in 0..*count {
                    all.extend(self.arrive(element, &places, kind, vertex as u8).v);
                }
                arguments.push(Place::value(Val::new(p.ty.clone(), all)));
                continue;
            }
            let mut value = self.zero(&p.ty);
            if p.direction != Direction::Out {
                let (way, kind) = if stage == Stage::Domain { (Way::Patch, file::PATCH) } else { (Way::In, file::INPUT) };
                let (packer, parts) = if way == Way::Patch { (&mut packer_patch, &mut *patch) } else { (&mut packer_in, &mut *inputs) };
                // What belongs to the point and not to the patch has special registers anyway.
                let way = if way == Way::Patch && p.semantic.as_ref().is_some_and(|s| is(&s.name, "SV_PrimitiveID")) { Way::In } else { way };
                let places = self.places(&p.ty, p.semantic.as_ref(), p.interpolation, way, 0, packer, parts)?;
                value = self.arrive(&p.ty, &places, kind, NO_VERTEX);
            }
            if p.direction == Direction::In {
                arguments.push(Place::value(value));
                continue;
            }
            let places = self.places(&p.ty, p.semantic.as_ref(), p.interpolation, Way::Out, 0, &mut packer_out, outputs)?;
            let first = self.slots(&value.v);
            let at: Vec<u32> = (first as u32..).take(value.v.len()).collect();
            let place = Place { ty: p.ty.clone(), root: Root::Slots, at, chosen: Vec::new() };
            arguments.push(place.clone());
            results.push((place, places));
        }
        let of_result = match &f.returns {
            Type::Void => Vec::new(),
            ty => {
                self.places(ty, f.semantic.as_ref(), 0, Way::Out, 0, &mut packer_out, outputs)?
            }
        };
        let result = self.run(f, &arguments, None)?;
        for (place, places) in results {
            let v = self.load(&place)?;
            self.leave(&v, &places);
        }
        self.leave(&result, &of_result);
        Ok(())
    }
    /// The function that calculates what is the same for a whole patch.
    fn patch_function(&mut self, f: &Rc<Function>, inputs: &mut Vec<Part>, outputs: &[Part], patch: &mut Vec<Part>) -> Result<()> {
        let mut arguments = Vec::new();
        let mut results = Vec::new();
        let mut packer_out = Packer::default();
        for p in &f.parameters {
            self.spot = f.spot;
            let mut packer = Packer::default();
            if p.direction == Direction::Out {
                let places = self.places(&p.ty, p.semantic.as_ref(), 0, Way::Patch, 0, &mut packer_out, patch)?;
                let value = self.zero(&p.ty);
                let first = self.slots(&value.v);
                let at: Vec<u32> = (first as u32..).take(value.v.len()).collect();
                let place = Place { ty: p.ty.clone(), root: Root::Slots, at, chosen: Vec::new() };
                arguments.push(place.clone());
                results.push((place, places));
                continue;
            }
            let value = match &p.ty {
                Type::Array(element, count) if p.patch != 0 => {
                    let (kind, way) = if p.patch == 1 { (file::POINTS, Way::In) } else { (file::OUTPUT_POINTS, Way::Out) };
                    let mut parts = Vec::new();
                    let places = self.places(element, None, 0, way, 0, &mut packer, &mut parts)?;
                    if p.patch == 1 && inputs.iter().all(|p| p.special != 0) {
                        inputs.extend(parts);
                    } else if p.patch == 2 && parts.len() != outputs.iter().filter(|p| p.special == 0).count() {
                        return self.fail(format!("'{}' takes other points than the hull shader gives", f.name));
                    }
                    let mut all = Vec::new();
                    for vertex in 0..*count {
                        all.extend(self.arrive(element, &places, kind, vertex as u8).v);
                    }
                    Val::new(p.ty.clone(), all)
                }
                ty => {
                    let places = self.places(ty, p.semantic.as_ref(), 0, Way::In, 0, &mut packer, &mut Vec::new())?;
                    self.arrive(ty, &places, file::INPUT, NO_VERTEX)
                }
            };
            arguments.push(Place::value(value));
        }
        let places = match &f.returns {
            Type::Void => Vec::new(),
            ty => self.places(ty, f.semantic.as_ref(), 0, Way::Patch, 0, &mut packer_out, patch)?,
        };
        let result = self.run(f, &arguments, None)?;
        for (place, places) in results {
            let v = self.load(&place)?;
            self.leave(&v, &places);
        }
        self.leave(&result, &places);
        Ok(())
    }
}
