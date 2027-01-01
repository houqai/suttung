//! Textures, samplers and buffers: their methods, and the functions of old shaders that read textures.
use super::code::*;
use super::lower::{Lower, Place, Root, Val};
use super::tree::*;
use super::Result;
use crate::op::*;

fn vector(v: &[V]) -> Arg {
    Arg::Vector(v.iter().map(|v| (*v).into()).collect())
}
fn one(v: V) -> Arg {
    Arg::One(v.into())
}
/// Asks RESINFO and its relatives for whole numbers.
const WHOLE_SIZES: u32 = 2 << 11;
const WHOLE_SIZE: u32 = 1 << 11;

/// What a texture is.
#[derive(Clone, Copy)]
struct Texture {
    id: u32,
    shape: Shape,
    element: Num,
    is_writable: bool,
}

impl Lower<'_> {
    /// The offset of something in memory.
    pub fn distance_of(&mut self, p: &Place) -> V {
        let mut sum = V::Bits(p.at[0]);
        for (index, stride, _) in &p.chosen {
            let part = self.code.one(IMUL, &[(*index).into(), V::Bits(*stride).into()]);
            sum = self.code.one(IADD, &[part.into(), sum.into()]);
        }
        sum
    }
    fn resource(&self, v: &Val) -> Result<u32> {
        match v.v[..] {
            [V::Bits(id)] => Ok(id),
            _ => self.needs_constant("textures and samplers have to be known when the shader is compiled"),
        }
    }
    fn texture(&self, v: &Val) -> Result<Texture> {
        match &v.ty {
            Type::Object(Object::Texture { shape, element, is_writable, .. }) => {
                Ok(Texture { id: self.resource(v)?, shape: *shape, element: *element, is_writable: *is_writable })
            }
            other => self.fail(format!("'{}' is not a texture", other.name())),
        }
    }
    /// The parts of a texel that the type of the texture has.
    fn element(&mut self, t: Texture, v: Vec<V>) -> Val {
        let n = t.element;
        let v = v[..n.count() as usize].to_vec();
        if n.base == Base::Bool {
            let v = self.op2(INE, &v, &[ZERO]);
            return Val::new(Type::Num(n), v);
        }
        Val::new(Type::Num(n), v)
    }

    /// `object[index]`
    pub fn indexed_object(&mut self, o: &Object, resource: Val, index: Val) -> Result<Place> {
        match o {
            Object::Texture { shape, is_writable: true, element, .. } => {
                let axes = shape.axes() + shape.is_array() as u32;
                let at = self.cast(index, &Type::vector(Base::Uint, axes))?;
                let id = self.resource(&resource)?;
                let count = element.count();
                Ok(Place { ty: Type::Num(*element), root: Root::Texel(id, at.v, *element), at: (0..count).collect(), chosen: Vec::new() })
            }
            Object::Texture { .. } => Ok(Place::value(self.texel(&resource, index, None, false)?)),
            Object::Structured { element, .. } => {
                let index = self.cast(index, &Type::UINT)?;
                let mut at = Vec::new();
                super::layout::tight(element, 0, &mut at);
                let id = self.resource(&resource)?;
                Ok(Place { ty: (**element).clone(), root: Root::Element(id, index.v[0]), at, chosen: Vec::new() })
            }
            other => self.fail(format!("'{}' cannot be indexed", Type::Object(other.clone()).name())),
        }
    }
    /// Reads one texel. `level` is also the number of a sample.
    pub fn texel(&mut self, texture: &Val, at: Val, level: Option<Val>, is_sample: bool) -> Result<Val> {
        let t = self.texture(texture)?;
        let axes = (t.shape.axes() + t.shape.is_array() as u32) as usize;
        let at = self.cast(at, &Type::vector(Base::Int, axes as u32))?.v;
        let level = match level {
            Some(l) => self.cast(l, &Type::INT)?.v[0],
            None => ZERO,
        };
        self.read_texel(t, &at, level, is_sample, &[])
    }
    fn read_texel(&mut self, t: Texture, at: &[V], level: V, is_sample: bool, offset: &[V]) -> Result<Val> {
        let args = |place: Vec<V>| vec![vector(&place), Arg::Resource(t.id)];
        let offset = self.fixed_offset(offset)?;
        let (v, i) = if t.is_writable {
            self.code.push_many(LD_UAV_TYPED, 4, args(at.to_vec()))
        } else if t.shape.has_samples() || is_sample {
            let mut args = args(at.to_vec());
            args.push(one(level));
            self.code.push_many(LD_MS, 4, args)
        } else if t.shape == Shape::Buffer {
            self.code.push_many(LD, 4, args(at.to_vec()))
        } else {
            // The level is always the fourth number.
            let mut place = at.to_vec();
            place.resize(3, level);
            place.push(level);
            self.code.push_many(LD, 4, args(place))
        };
        i.offset = offset;
        Ok(self.element(t, v))
    }
    fn fixed_offset(&self, v: &[V]) -> Result<[i32; 3]> {
        let mut out = [0; 3];
        for (to, v) in out.iter_mut().zip(v) {
            let Some(bits) = v.bits() else {
                return self.needs_constant("the offset of a texture has to be known when the shader is compiled");
            };
            *to = bits as i32;
            if !(-8..=7).contains(to) {
                return self.fail("the offset of a texture has to be from -8 to 7");
            }
        }
        Ok(out)
    }

    pub fn method(&mut self, p: Place, name: &str, arguments: &[Expr]) -> Result<Val> {
        let spot = self.spot;
        match &p.ty {
            Type::Object(Object::Texture { .. }) => {
                let v = self.load(&p)?;
                let t = self.texture(&v)?;
                if name == "GetDimensions" {
                    return self.sizes(t, arguments);
                }
                let mut all = Vec::new();
                for a in arguments {
                    all.push(self.expr(a)?);
                }
                self.spot = spot;
                self.texture_method(t, name, all)
            }
            Type::Object(Object::Structured { element, access, .. }) => {
                let (element, access) = ((**element).clone(), *access);
                let v = self.load(&p)?;
                let id = self.resource(&v)?;
                self.structured_method(id, &element, access, name, arguments)
            }
            Type::Object(Object::Bytes { .. }) => {
                let v = self.load(&p)?;
                let id = self.resource(&v)?;
                self.bytes_method(id, name, arguments)
            }
            Type::Object(Object::Stream(_, element)) => {
                let element = element.clone();
                let v = self.load(&p)?;
                let stream = self.resource(&v)?;
                let is_first = self.target.major < 5;
                match name {
                    "Append" if arguments.len() == 1 => {
                        let v = self.expr(&arguments[0])?;
                        let v = self.cast(v, &element)?;
                        self.emit(stream as usize, &v)?;
                        let args = if is_first { Vec::new() } else { vec![Arg::Stream(stream)] };
                        self.code.push(if is_first { EMIT } else { EMIT_STREAM }, Vec::new(), args);
                    }
                    "RestartStrip" => {
                        let args = if is_first { Vec::new() } else { vec![Arg::Stream(stream)] };
                        self.code.push(if is_first { CUT } else { CUT_STREAM }, Vec::new(), args);
                    }
                    _ => return self.fail(format!("invalid method '{name}'")),
                }
                Ok(Val::new(Type::Void, Vec::new()))
            }
            other => self.fail(format!("'{}' has no method '{name}'", other.name())),
        }
    }
    fn emit(&mut self, stream: usize, v: &Val) -> Result<()> {
        let Some(places) = self.streams.get(stream).cloned() else { return self.fail("an unknown stream") };
        let mut bases = Vec::new();
        v.ty.bases(&mut bases);
        self.all(places.len(), |l, i| {
            let value = if bases[i] == Some(Base::Bool) { l.convert(v.v[i], Base::Bool, Base::Uint) } else { v.v[i] };
            l.code.set(places[i], value);
            ZERO
        });
        Ok(())
    }

    // --- Textures ---

    fn sizes(&mut self, t: Texture, arguments: &[Expr]) -> Result<Val> {
        let axes = match t.shape {
            Shape::Cube | Shape::CubeArray => 2,
            other => other.axes() as usize,
        } + t.shape.is_array() as usize;
        let has_level = arguments.len() == axes + 2 && !t.shape.has_samples();
        let level = if has_level {
            let level = self.expr(&arguments[0])?;
            self.cast(level, &Type::UINT)?.v[0]
        } else {
            ZERO
        };
        let outputs = &arguments[has_level as usize..];
        if outputs.len() < axes || outputs.len() > axes + 1 {
            return self.fail("'GetDimensions': wrong number of arguments");
        }
        let mut v = if t.shape == Shape::Buffer {
            self.code.push_many(BUFINFO, 1, vec![Arg::Resource(t.id)]).0
        } else {
            let (v, i) = self.code.push_many(RESINFO, 4, vec![one(level), Arg::Resource(t.id)]);
            i.flags = WHOLE_SIZES;
            v
        };
        if outputs.len() > axes {
            let last = if t.shape.has_samples() {
                let (v, i) = self.code.push_many(SAMPLE_INFO, 1, vec![Arg::Resource(t.id)]);
                i.flags = WHOLE_SIZE;
                v[0]
            } else {
                v[3] // the number of levels
            };
            v.truncate(axes);
            v.push(last);
        }
        for (to, v) in outputs.iter().zip(v) {
            let p = self.place_of(to)?;
            let v = self.cast(Val::of(Base::Uint, vec![v]), &p.ty)?;
            self.store(&p, &v.v)?;
        }
        Ok(Val::new(Type::Void, Vec::new()))
    }
    fn texture_method(&mut self, t: Texture, name: &str, mut all: Vec<Val>) -> Result<Val> {
        if name == "Load" {
            if all.is_empty() {
                return self.fail("'Load' needs a place");
            }
            let axes = (t.shape.axes() + t.shape.is_array() as u32) as usize;
            let has_level = !t.is_writable && !t.shape.has_samples() && t.shape != Shape::Buffer;
            let at = self.cast(all.remove(0), &Type::vector(Base::Int, (axes + has_level as usize) as u32))?.v;
            let mut level = if has_level { at[axes] } else { ZERO };
            if t.shape.has_samples() && !all.is_empty() {
                level = self.cast(all.remove(0), &Type::INT)?.v[0];
            }
            let offset = match all.into_iter().next() {
                Some(o) => self.cast(o, &Type::vector(Base::Int, t.shape.axes()))?.v,
                None => Vec::new(),
            };
            return self.read_texel(t, &at[..axes], level, false, &offset);
        }
        if name == "GetSamplePosition" {
            return self.fail("'GetSamplePosition' is not supported by this compiler");
        }
        if all.len() < 2 {
            return self.fail(format!("'{name}': wrong number of arguments"));
        }
        let sampler = all.remove(0);
        if !matches!(sampler.ty, Type::Object(Object::Sampler | Object::Comparer)) {
            return self.fail(format!("'{name}' needs a sampler"));
        }
        let sampler = Arg::Resource(self.resource(&sampler)?);
        let has_element = t.shape.is_array() && !name.starts_with("CalculateLevelOfDetail");
        let count = t.shape.axes() + has_element as u32;
        let at = self.cast(all.remove(0), &Type::vector(Base::Float, count))?.v;
        let mut rest = all.into_iter();
        let mut args = vec![vector(&at), Arg::Resource(t.id), sampler];
        let single = |l: &mut Self, v: Option<Val>| match v {
            Some(v) => Ok(one(l.cast(v, &Type::FLOAT)?.v[0])),
            None => l.fail(format!("'{name}': wrong number of arguments")),
        };
        let op = match name {
            "Sample" => SAMPLE,
            "SampleBias" | "SampleLevel" => {
                args.push(single(self, rest.next())?);
                if name == "SampleBias" { SAMPLE_B } else { SAMPLE_L }
            }
            "SampleGrad" => {
                for _ in 0..2 {
                    let Some(v) = rest.next() else { return self.fail("'SampleGrad' needs two gradients") };
                    args.push(vector(&self.cast(v, &Type::vector(Base::Float, t.shape.axes()))?.v));
                }
                SAMPLE_D
            }
            "SampleCmp" | "SampleCmpLevelZero" => {
                args.push(single(self, rest.next())?);
                if name == "SampleCmp" { SAMPLE_C } else { SAMPLE_C_LZ }
            }
            "CalculateLevelOfDetail" | "CalculateLevelOfDetailUnclamped" => {
                let (v, _) = self.code.push_many(LOD, 2, args);
                return Ok(Val::of(Base::Float, vec![v[(name.len() > 22) as usize]]));
            }
            _ if name.starts_with("Gather") => return self.gather(t, &name[6..], args, rest.collect()),
            _ => return self.fail(format!("invalid method '{name}'")),
        };
        let offset = match rest.next() {
            Some(o) if t.shape != Shape::Cube && t.shape != Shape::CubeArray => {
                let o = self.cast(o, &Type::vector(Base::Int, t.shape.axes()))?.v;
                self.fixed_offset(&o)?
            }
            _ => [0; 3],
        };
        let is_comparison = matches!(op, SAMPLE_C | SAMPLE_C_LZ);
        let (v, i) = self.code.push_many(op, if is_comparison { 1 } else { 4 }, args);
        i.offset = offset;
        Ok(if is_comparison { Val::of(Base::Float, v) } else { self.element(t, v) })
    }
    /// One component of the four texels around a place.
    fn gather(&mut self, t: Texture, kind: &str, mut args: Vec<Arg>, rest: Vec<Val>) -> Result<Val> {
        let (is_comparison, color) = match kind.strip_prefix("Cmp") {
            Some(color) => (true, color),
            None => (false, kind),
        };
        let component = match color {
            "" | "Red" => 0,
            "Green" => 1,
            "Blue" => 2,
            "Alpha" => 3,
            _ => return self.fail(format!("invalid method 'Gather{kind}'")),
        };
        let mut rest = rest.into_iter();
        if is_comparison {
            let Some(v) = rest.next() else { return self.fail(format!("'Gather{kind}' needs a value to compare with")) };
            args.push(one(self.cast(v, &Type::FLOAT)?.v[0]));
        }
        let mut offsets = Vec::new();
        for o in rest {
            offsets.push(self.cast(o, &Type::vector(Base::Int, 2))?.v);
        }
        let base = t.element.with(t.element.base);
        let result = |v| Ok(Val::of(base.base, v));
        // The component travels in the flags, and the writer puts it where it belongs.
        let run = |l: &mut Self, offset: Option<&[V]>| {
            let mut args = args.clone();
            let fixed = offset.and_then(|o| l.fixed_offset(o).ok());
            let op = match (offset, fixed, is_comparison) {
                (None, ..) | (_, Some(_), _) => if is_comparison { GATHER4_C } else { GATHER4 },
                (Some(o), None, _) => {
                    args.insert(1, vector(o));
                    if is_comparison { GATHER4_PO_C } else { GATHER4_PO }
                }
            };
            let (v, i) = l.code.push_many(op, 4, args);
            i.offset = fixed.unwrap_or([0; 3]);
            i.flags = component << 24;
            v
        };
        match offsets.len() {
            0 => result(run(self, None)),
            1 => result(run(self, Some(&offsets[0]))),
            4 => {
                // Each offset is for one of the four results.
                let v = (0..4).map(|i| run(self, Some(&offsets[i]))[i]).collect();
                result(v)
            }
            _ => self.fail(format!("'Gather{kind}': wrong number of arguments")),
        }
    }

    // --- Buffers ---

    fn structured_method(&mut self, id: u32, element: &Type, access: Access, name: &str, arguments: &[Expr]) -> Result<Val> {
        let nothing = Ok(Val::new(Type::Void, Vec::new()));
        let mut at = Vec::new();
        super::layout::tight(element, 0, &mut at);
        match (name, access) {
            ("GetDimensions", _) if arguments.len() == 2 => {
                let (v, _) = self.code.push_many(BUFINFO, 1, vec![Arg::Resource(id)]);
                for (to, v) in arguments.iter().zip([v[0], V::Bits(at.len() as u32 * 4)]) {
                    let p = self.place_of(to)?;
                    let v = self.cast(Val::of(Base::Uint, vec![v]), &p.ty)?;
                    self.store(&p, &v.v)?;
                }
                nothing
            }
            ("Load", _) if arguments.len() == 1 => {
                let index = self.expr(&arguments[0])?;
                let object = match access {
                    Access::Read | Access::Write => Object::Structured { element: element.clone().into(), access, is_coherent: false },
                    _ => return self.fail("this buffer has no 'Load'"),
                };
                let p = self.indexed_object(&object, Val::new(Type::Object(object.clone()), vec![V::Bits(id)]), index)?;
                self.load(&p)
            }
            ("IncrementCounter" | "DecrementCounter", Access::Write) => {
                let op = if name.starts_with('I') { IMM_ATOMIC_ALLOC } else { IMM_ATOMIC_CONSUME };
                Ok(Val::of(Base::Uint, self.code.push_many(op, 1, vec![Arg::Resource(id)]).0))
            }
            ("Append", Access::Append) if arguments.len() == 1 => {
                let v = self.expr(&arguments[0])?;
                let v = self.cast(v, element)?;
                let (index, _) = self.code.push_many(IMM_ATOMIC_ALLOC, 1, vec![Arg::Resource(id)]);
                let p = Place { ty: element.clone(), root: Root::Element(id, index[0]), at, chosen: Vec::new() };
                self.store(&p, &v.v)?;
                nothing
            }
            ("Consume", Access::Consume) => {
                let (index, _) = self.code.push_many(IMM_ATOMIC_CONSUME, 1, vec![Arg::Resource(id)]);
                let p = Place { ty: element.clone(), root: Root::Element(id, index[0]), at, chosen: Vec::new() };
                self.load(&p)
            }
            _ => self.fail(format!("invalid method '{name}'")),
        }
    }
    fn bytes_method(&mut self, id: u32, name: &str, arguments: &[Expr]) -> Result<Val> {
        let nothing = Ok(Val::new(Type::Void, Vec::new()));
        if name == "GetDimensions" && arguments.len() == 1 {
            let (v, _) = self.code.push_many(BUFINFO, 1, vec![Arg::Resource(id)]);
            let p = self.place_of(&arguments[0])?;
            let v = self.cast(Val::of(Base::Uint, v), &p.ty)?;
            self.store(&p, &v.v)?;
            return nothing;
        }
        let Some(first) = arguments.first() else { return self.fail(format!("'{name}' needs an address")) };
        let address = self.expr(first)?;
        let address = self.cast(address, &Type::UINT)?.v[0];
        if let Some(what) = name.strip_prefix("Interlocked") {
            return self.atomic_at(Arg::Resource(id), vec![address], Base::Uint, what, &arguments[1..]);
        }
        let count = |rest: &str| match rest {
            "" => Some(1),
            "2" => Some(2),
            "3" => Some(3),
            "4" => Some(4),
            _ => None,
        };
        let at = [0, 4, 8, 12];
        if let Some(n) = name.strip_prefix("Load").and_then(count) {
            return Ok(Val::of(Base::Uint, self.read_bytes(Arg::Resource(id), None, address, &at[..n])));
        }
        if let (Some(n), Some(value)) = (name.strip_prefix("Store").and_then(count), arguments.get(1)) {
            let v = self.expr(value)?;
            let v = self.cast(v, &if n == 1 { Type::UINT } else { Type::vector(Base::Uint, n as u32) })?;
            self.write_bytes(Arg::Resource(id), None, address, &at[..n], &v.v);
            return nothing;
        }
        self.fail(format!("invalid method '{name}'"))
    }

    // --- The functions of Direct3D 9 ---

    /// `what` is the name behind `tex`, such as `2Dlod`.
    pub fn old_sample(&mut self, what: &str, mut all: Vec<Val>) -> Result<Val> {
        let (shape, kind) = match what.split_at(if what.starts_with("CUBE") { 4 } else { 2 }) {
            ("1D", kind) => (Shape::D1, kind),
            ("2D", kind) => (Shape::D2, kind),
            ("3D", kind) => (Shape::D3, kind),
            (_, kind) => (Shape::Cube, kind),
        };
        if !self.is_old() && !self.target.is_compatible {
            return self.fail("DX9-style intrinsics are disabled when not in dx9 compatibility mode.");
        }
        let sampler = all.remove(0);
        if !matches!(sampler.ty, Type::Object(Object::Sampler)) {
            return self.fail(format!("'tex{what}' needs a sampler"));
        }
        let sampler = self.resource(&sampler)?;
        let texture = self.texture_of(sampler, shape);
        let axes = shape.axes();
        // Most forms have more in the fourth number.
        let count = if matches!(kind, "lod" | "bias" | "proj") { 4 } else { axes };
        let at = self.cast(all.remove(0), &if count == 1 { Type::FLOAT } else { Type::vector(Base::Float, count) })?.v;
        let mut place = at[..axes as usize].to_vec();
        if kind == "proj" {
            place = self.op2(DIV, &place, &[at[3]]);
        }
        let mut args = vec![vector(&place), Arg::Resource(texture), Arg::Resource(sampler)];
        let op = match kind {
            "lod" => {
                args.push(one(at[3]));
                SAMPLE_L
            }
            "bias" => {
                args.push(one(at[3]));
                SAMPLE_B
            }
            _ if all.len() == 2 => {
                for v in all {
                    args.push(vector(&self.cast(v, &Type::vector(Base::Float, axes))?.v));
                }
                SAMPLE_D
            }
            _ => SAMPLE,
        };
        Ok(Val::of(Base::Float, self.code.push_many(op, 4, args).0))
    }
    /// The texture that belongs to an old sampler. From model 4 on it has a register of its own.
    fn texture_of(&mut self, sampler: u32, shape: Shape) -> u32 {
        let element = Num::vector(Base::Float, 4);
        let ty = Object::Texture { shape, is_writable: false, is_coherent: false, element, samples: 0 };
        let s = self.resources[(sampler >> 16) as usize].clone();
        if let Some(n) = self.resources.iter().position(|r| r.global == s.global && r.ty == ty) {
            return (n as u32) << 16 | sampler & 0xffff;
        }
        self.resources.push(super::lower::Resource { ty, register: Register::default(), is_implied: true, ..s });
        (self.resources.len() as u32 - 1) << 16 | sampler & 0xffff
    }
}
