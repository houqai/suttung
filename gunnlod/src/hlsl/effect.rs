//! Compiles effects of Direct3D 10: variables, states, shaders and techniques in one file.
//!
//! `effects/file.rs` reads what is written here, and says how the file looks. What a pass calculates while the program
//! runs, such as `SetPixelShader(Shaders[Quality * 2])`, becomes a list of instructions for `effects/expression.rs`.
use super::code::*;
use super::lower::{Lower, Target, Val};
use super::text::{error, Spot};
use super::tree::*;
use super::{layout, Result};
use crate::dxbc::Stage;
use crate::op::*;
use crate::reflect::container;
use std::collections::HashMap;
use std::rc::Rc;

/// D3DCOMPILE_EFFECT_CHILD_EFFECT
const IS_CHILD: u32 = 1;
const NO_REGISTER: u32 = u32::MAX;

/// The numbers of objects in types.
mod kind {
    pub const TEXT: u32 = 1;
    pub const BLEND: u32 = 2;
    pub const DEPTH: u32 = 3;
    pub const RASTER: u32 = 4;
    pub const PIXEL_SHADER: u32 = 5;
    pub const VERTEX_SHADER: u32 = 6;
    pub const GEOMETRY_SHADER: u32 = 7;
    pub const STREAMS: u32 = 8;
    pub const TARGET: u32 = 19;
    pub const DEPTH_TARGET: u32 = 20;
    pub const SAMPLER: u32 = 21;
}
/// How the value of a setting is written.
mod form {
    pub const NUMBERS: u32 = 1;
    pub const VARIABLE: u32 = 2;
    pub const ELEMENT: u32 = 3;
    pub const CALCULATED_ELEMENT: u32 = 5;
    pub const CALCULATED: u32 = 6;
    pub const SHADER: u32 = 7;
}
/// What a pass sets.
mod setting {
    pub const RASTER: u32 = 0;
    pub const DEPTH: u32 = 1;
    pub const BLEND: u32 = 2;
    pub const TARGET: u32 = 3;
    pub const DEPTH_TARGET: u32 = 4;
    pub const VERTEX_SHADER: u32 = 6;
    pub const PIXEL_SHADER: u32 = 7;
    pub const GEOMETRY_SHADER: u32 = 8;
    pub const REFERENCE: u32 = 9;
    pub const FACTOR: u32 = 10;
    pub const MASK: u32 = 11;
}

// --- States ---

type Names = &'static [(&'static str, u32)];
const YES_OR_NO: Names = &[("TRUE", 1), ("FALSE", 0)];
const FILL: Names = &[("WIREFRAME", 2), ("SOLID", 3)];
const CULL: Names = &[("NONE", 1), ("FRONT", 2), ("BACK", 3)];
const WRITES: Names = &[("ZERO", 0), ("ALL", 1)];
const COMPARE: Names = &[
    ("NEVER", 1), ("LESS", 2), ("EQUAL", 3), ("LESS_EQUAL", 4), ("GREATER", 5), ("NOT_EQUAL", 6), ("GREATER_EQUAL", 7), ("ALWAYS", 8),
];
const STENCIL: Names = &[
    ("KEEP", 1), ("ZERO", 2), ("REPLACE", 3), ("INCR_SAT", 4), ("DECR_SAT", 5), ("INVERT", 6), ("INCR", 7), ("DECR", 8),
];
const FACTORS: Names = &[
    ("ZERO", 1), ("ONE", 2), ("SRC_COLOR", 3), ("INV_SRC_COLOR", 4), ("SRC_ALPHA", 5), ("INV_SRC_ALPHA", 6), ("DEST_ALPHA", 7),
    ("INV_DEST_ALPHA", 8), ("DEST_COLOR", 9), ("INV_DEST_COLOR", 10), ("SRC_ALPHA_SAT", 11), ("BLEND_FACTOR", 14),
    ("INV_BLEND_FACTOR", 15), ("SRC1_COLOR", 16), ("INV_SRC1_COLOR", 17), ("SRC1_ALPHA", 18), ("INV_SRC1_ALPHA", 19),
];
const OPERATIONS: Names = &[("ADD", 1), ("SUBTRACT", 2), ("REV_SUBTRACT", 3), ("MIN", 4), ("MAX", 5)];
const ADDRESS: Names = &[("WRAP", 1), ("MIRROR", 2), ("CLAMP", 3), ("BORDER", 4), ("MIRROR_ONCE", 5)];
const FILTERS: Names = &[
    ("MIN_MAG_MIP_POINT", 0), ("MIN_MAG_POINT_MIP_LINEAR", 1), ("MIN_POINT_MAG_LINEAR_MIP_POINT", 4), ("MIN_POINT_MAG_MIP_LINEAR", 5),
    ("MIN_LINEAR_MAG_MIP_POINT", 0x10), ("MIN_LINEAR_MAG_POINT_MIP_LINEAR", 0x11), ("MIN_MAG_LINEAR_MIP_POINT", 0x14),
    ("MIN_MAG_MIP_LINEAR", 0x15), ("ANISOTROPIC", 0x55), ("COMPARISON_MIN_MAG_MIP_POINT", 0x80),
    ("COMPARISON_MIN_MAG_POINT_MIP_LINEAR", 0x81), ("COMPARISON_MIN_POINT_MAG_LINEAR_MIP_POINT", 0x84),
    ("COMPARISON_MIN_POINT_MAG_MIP_LINEAR", 0x85), ("COMPARISON_MIN_LINEAR_MAG_MIP_POINT", 0x90),
    ("COMPARISON_MIN_LINEAR_MAG_POINT_MIP_LINEAR", 0x91), ("COMPARISON_MIN_MAG_LINEAR_MIP_POINT", 0x94),
    ("COMPARISON_MIN_MAG_MIP_LINEAR", 0x95), ("COMPARISON_ANISOTROPIC", 0xd5), ("TEXT_1BIT", 0x8000_0000),
];
/// Names, numbers, the kind of object, how many numbers a value has, and the words that can stand for a value.
const STATES: [(&str, u32, u32, u32, Names); 44] = [
    ("FillMode", 12, kind::RASTER, 1, FILL),
    ("CullMode", 13, kind::RASTER, 1, CULL),
    ("FrontCounterClockwise", 14, kind::RASTER, 1, YES_OR_NO),
    ("DepthBias", 15, kind::RASTER, 1, &[]),
    ("DepthBiasClamp", 16, kind::RASTER, 1, &[]),
    ("SlopeScaledDepthBias", 17, kind::RASTER, 1, &[]),
    ("DepthClipEnable", 18, kind::RASTER, 1, YES_OR_NO),
    ("ScissorEnable", 19, kind::RASTER, 1, YES_OR_NO),
    ("MultisampleEnable", 20, kind::RASTER, 1, YES_OR_NO),
    ("AntialiasedLineEnable", 21, kind::RASTER, 1, YES_OR_NO),
    ("DepthEnable", 22, kind::DEPTH, 1, YES_OR_NO),
    ("DepthWriteMask", 23, kind::DEPTH, 1, WRITES),
    ("DepthFunc", 24, kind::DEPTH, 1, COMPARE),
    ("StencilEnable", 25, kind::DEPTH, 1, YES_OR_NO),
    ("StencilReadMask", 26, kind::DEPTH, 1, &[]),
    ("StencilWriteMask", 27, kind::DEPTH, 1, &[]),
    ("FrontFaceStencilFail", 28, kind::DEPTH, 1, STENCIL),
    ("FrontFaceStencilDepthFail", 29, kind::DEPTH, 1, STENCIL),
    ("FrontFaceStencilPass", 30, kind::DEPTH, 1, STENCIL),
    ("FrontFaceStencilFunc", 31, kind::DEPTH, 1, COMPARE),
    ("BackFaceStencilFail", 32, kind::DEPTH, 1, STENCIL),
    ("BackFaceStencilDepthFail", 33, kind::DEPTH, 1, STENCIL),
    ("BackFaceStencilPass", 34, kind::DEPTH, 1, STENCIL),
    ("BackFaceStencilFunc", 35, kind::DEPTH, 1, COMPARE),
    ("AlphaToCoverageEnable", 36, kind::BLEND, 1, YES_OR_NO),
    ("BlendEnable", 37, kind::BLEND, 1, YES_OR_NO),
    ("SrcBlend", 38, kind::BLEND, 1, FACTORS),
    ("DestBlend", 39, kind::BLEND, 1, FACTORS),
    ("BlendOp", 40, kind::BLEND, 1, OPERATIONS),
    ("SrcBlendAlpha", 41, kind::BLEND, 1, FACTORS),
    ("DestBlendAlpha", 42, kind::BLEND, 1, FACTORS),
    ("BlendOpAlpha", 43, kind::BLEND, 1, OPERATIONS),
    ("RenderTargetWriteMask", 44, kind::BLEND, 1, &[]),
    ("Filter", 45, kind::SAMPLER, 1, FILTERS),
    ("AddressU", 46, kind::SAMPLER, 1, ADDRESS),
    ("AddressV", 47, kind::SAMPLER, 1, ADDRESS),
    ("AddressW", 48, kind::SAMPLER, 1, ADDRESS),
    ("MipLODBias", 49, kind::SAMPLER, 1, &[]),
    ("MaxAnisotropy", 50, kind::SAMPLER, 1, &[]),
    ("ComparisonFunc", 51, kind::SAMPLER, 1, COMPARE),
    ("BorderColor", 52, kind::SAMPLER, 4, &[]),
    ("MinLOD", 53, kind::SAMPLER, 1, &[]),
    ("MaxLOD", 54, kind::SAMPLER, 1, &[]),
    // Only old shaders have a texture in their samplers.
    ("Texture", 55, kind::SAMPLER, 0, &[]),
];
/// What can be set in a pass without a function.
const DIRECT: [(&str, u32); 11] = [
    ("VertexShader", setting::VERTEX_SHADER), ("PixelShader", setting::PIXEL_SHADER), ("GeometryShader", setting::GEOMETRY_SHADER),
    ("RasterizerState", setting::RASTER), ("DepthStencilState", setting::DEPTH), ("BlendState", setting::BLEND),
    ("RenderTargetView", setting::TARGET), ("DepthStencilView", setting::DEPTH_TARGET), ("DS_StencilRef", setting::REFERENCE),
    ("AB_BlendFactor", setting::FACTOR), ("AB_SampleMask", setting::MASK),
];

fn kind_of(object: &Object) -> Option<u32> {
    Some(match object {
        Object::Of(name) => match *name {
            "BlendState" => kind::BLEND,
            "DepthStencilState" => kind::DEPTH,
            "RasterizerState" => kind::RASTER,
            "PixelShader" => kind::PIXEL_SHADER,
            "VertexShader" => kind::VERTEX_SHADER,
            "GeometryShader" => kind::GEOMETRY_SHADER,
            "RenderTargetView" => kind::TARGET,
            "DepthStencilView" => kind::DEPTH_TARGET,
            "texture" => 9,
            "texture1D" => 10,
            "texture2D" => 12,
            "texture3D" => 16,
            "textureCUBE" => 17,
            _ => return None,
        },
        Object::Sampler | Object::Comparer => kind::SAMPLER,
        Object::Texture { shape, is_writable: false, .. } => match shape {
            Shape::D1 => 10,
            Shape::D1Array => 11,
            Shape::D2 => 12,
            Shape::D2Array => 13,
            Shape::D2Samples => 14,
            Shape::D2SamplesArray => 15,
            Shape::D3 => 16,
            Shape::Cube => 17,
            Shape::Buffer => 22,
            Shape::CubeArray => 23,
        },
        _ => return None,
    })
}
/// The numbers of kinds of values.
fn scalar(base: Base) -> u32 {
    match base {
        Base::Float => 1,
        Base::Int => 2,
        Base::Uint => 3,
        Base::Bool => 4,
    }
}
fn is_nothing(e: &Expr) -> bool {
    match &e.what {
        What::Name(n) => &**n == "NULL",
        What::Number(_, bits) => *bits == 0,
        _ => false,
    }
}

struct Writer<'a> {
    program: &'a Program,
    target: Target,
    flags: u32,
    /// Names, types, shaders and values. A place of 0 stands for nothing.
    data: Vec<u8>,
    tables: Vec<u32>,
    texts: HashMap<String, u32>,
    /// By what the type looks like.
    types: HashMap<Vec<u32>, u32>,
    /// How many shaders there are, and how many of them only in passes.
    shaders: [u32; 2],
}

pub(super) fn write(program: &Program, is_4_1: bool, flags: u32, effect_flags: u32) -> Result<Vec<u8>> {
    let target = Target { stage: Stage::Pixel, major: 4, minor: is_4_1 as u32, is_compatible: flags & super::COMPATIBLE != 0 };
    let mut w = Writer {
        program, target, flags, data: vec![0; 4], tables: Vec::new(), texts: HashMap::new(), types: HashMap::new(), shaders: [0; 2],
    };
    let is_child = effect_flags & IS_CHILD != 0;
    let buffers: Vec<&Buffer> = program.buffers.iter().filter(|b| !b.variables.is_empty()).collect();
    let objects: Vec<&Rc<Variable>> = program.globals.iter().filter(|g| g.buffer.is_none()).map(|g| &g.variable)
        .filter(|v| !v.is_static && !v.is_shared_memory).collect();
    // What is shared belongs to the pool of a child, so only the names are written here.
    let mut counts = [0; 6];
    for is_shared in [false, true] {
        let first = if is_shared { 3 } else { 0 };
        for b in buffers.iter().filter(|b| (b.is_shared && is_child) == is_shared) {
            w.buffer(b, is_shared)?;
            counts[first] += 1;
            counts[first + 1] += b.variables.len() as u32;
        }
        for v in objects.iter().filter(|v| (v.is_shared && is_child) == is_shared) {
            w.object(v, is_shared)?;
            counts[first + 2] += 1;
        }
    }
    let mut techniques = 0;
    for t in &program.techniques {
        match t.version {
            // Those of Direct3D 9 are left out, so that one file can serve both.
            9 => continue,
            10 => w.technique(t)?,
            _ => return error(Spot::default(), "technique11 is only possible in effects of Direct3D 11"),
        }
        techniques += 1;
    }
    let count = |fits: fn(u32) -> bool| {
        let all = objects.iter().filter(|v| !(v.is_shared && is_child));
        all.filter_map(|v| {
            let (inner, count) = v.ty.innermost();
            let kind = match inner {
                Type::Object(o) => kind_of(o)?,
                _ => kind::TEXT,
            };
            fits(kind).then_some(count)
        }).sum::<u32>()
    };
    w.data.resize(w.data.len().next_multiple_of(4), 0);
    let mut head = vec![if is_4_1 { 0xfeff_1011 } else { 0xfeff_1001 }];
    head.extend(counts);
    head.extend([techniques, w.data.len() as u32]);
    head.extend([
        count(|k| k == kind::TEXT), count(|k| matches!(k, 9..=17 | 22 | 23)), count(|k| k == kind::DEPTH), count(|k| k == kind::BLEND),
        count(|k| k == kind::RASTER), count(|k| k == kind::SAMPLER), count(|k| k == kind::TARGET), count(|k| k == kind::DEPTH_TARGET),
    ]);
    head.extend(w.shaders);
    let mut all = bytes_of(&head);
    all.extend(&w.data);
    all.extend(bytes_of(&w.tables));
    Ok(container(&[(b"FX10", &all)]))
}
fn bytes_of(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

impl<'a> Writer<'a> {
    fn put(&mut self, words: &[u32]) -> u32 {
        let at = self.data.len() as u32;
        self.data.extend(bytes_of(words));
        at
    }
    /// Something with its size in front of it.
    fn block(&mut self, bytes: &[u8]) -> u32 {
        let at = self.put(&[bytes.len() as u32]);
        self.data.extend(bytes);
        at
    }
    fn text(&mut self, text: &str) -> u32 {
        if let Some(at) = self.texts.get(text) {
            return *at;
        }
        let at = self.data.len() as u32;
        self.data.extend(text.bytes().filter(|b| *b != 0));
        self.data.push(0);
        self.texts.insert(text.into(), at);
        at
    }
    fn maybe_text(&mut self, text: Option<&str>) -> u32 {
        text.map_or(0, |t| self.text(t))
    }
    fn semantic(&mut self, s: &Option<Semantic>) -> u32 {
        self.maybe_text(s.as_ref().map(|s| &*s.whole))
    }
    fn lower(&self, spot: Spot) -> Result<Lower<'a>> {
        let mut l = Lower::new(self.program, self.target, &Rc::default())?;
        l.code.nodes.clear();
        l.spot = spot;
        Ok(l)
    }

    // --- Types ---

    fn ty(&mut self, ty: &Type, spot: Spot) -> Result<u32> {
        const NUMBER: u32 = 1;
        const OBJECT: u32 = 2;
        const STRUCTURE: u32 = 3;
        const BY_COLUMNS: u32 = 1 << 14;
        let (inner, count) = ty.innermost();
        let elements = if matches!(ty, Type::Array(..)) { count } else { 0 };
        let size = layout::size(ty, false);
        let stride = layout::size(inner, false).next_multiple_of(16);
        let packed = ty.count() as u32 * 4;
        let record = match inner {
            Type::Num(n) => {
                let class = match n.form {
                    Form::Scalar => 1,
                    Form::Vector => 2,
                    Form::Matrix => 3,
                };
                let order = if n.form == Form::Matrix && !n.by_rows { BY_COLUMNS } else { 0 };
                let more = class | scalar(n.base) << 3 | n.rows << 8 | n.columns << 11 | order;
                vec![self.text(&inner.name()), NUMBER, elements, size, stride, packed, more]
            }
            Type::Text => vec![self.text("String"), OBJECT, elements, 0, 0, 0, kind::TEXT],
            Type::Object(o) => {
                let Some(kind) = kind_of(o) else { return error(spot, format!("'{}' is not possible in effects", inner.name())) };
                let name = inner.name();
                // What the elements of a texture are is not said.
                vec![self.text(name.split('<').next().unwrap()), OBJECT, elements, 0, 0, 0, kind]
            }
            Type::Struct(s) => {
                let mut record = vec![self.text(&s.name), STRUCTURE, elements, size, stride, packed, s.members.len() as u32];
                let mut end = 0;
                for m in &s.members {
                    let at = layout::fit(&m.ty, end, false);
                    end = at + layout::size(&m.ty, false);
                    record.extend([self.text(&m.name), self.semantic(&m.semantic), at, self.ty(&m.ty, spot)?]);
                }
                record
            }
            Type::Void | Type::Array(..) => return error(spot, "a variable needs a type"),
        };
        if let Some(at) = self.types.get(&record) {
            return Ok(*at);
        }
        let at = self.put(&record);
        self.types.insert(record, at);
        Ok(at)
    }
    /// The same type for shaders with outputs to buffers.
    fn streams_type(&mut self, ty: &Type) -> u32 {
        let (inner, count) = ty.innermost();
        let elements = if matches!(ty, Type::Array(..)) { count } else { 0 };
        let record = [self.text(&inner.name()), 2, elements, 0, 0, 0, kind::STREAMS];
        self.put(&record)
    }

    // --- Variables ---

    /// The numbers that a variable begins with, without gaps.
    fn first_value(&mut self, e: &Expr, ty: &Type) -> Result<u32> {
        let v = self.lower(e.spot)?.initial(e, ty)?;
        let mut bases = Vec::new();
        ty.bases(&mut bases);
        let mut words = Vec::new();
        for (v, base) in v.v.iter().zip(bases) {
            let Some(bits) = v.bits() else { return error(e.spot, "the first value of a variable has to be constant") };
            words.push(if base == Some(Base::Bool) { (bits != 0) as u32 } else { bits });
        }
        Ok(self.put(&words))
    }
    fn strings(&mut self, v: &Variable) -> Result<()> {
        let all = parts(v);
        for i in 0..v.ty.innermost().1 as usize {
            let at = match all.get(i).map(|e| &e.what) {
                Some(What::Text(t)) => self.text(&t.clone()),
                None => 0,
                Some(_) => return error(v.spot, format!("'{}' needs a text", v.name)),
            };
            self.tables.push(at);
        }
        Ok(())
    }
    fn annotations(&mut self, all: &[Rc<Variable>]) -> Result<()> {
        self.tables.push(all.len() as u32);
        for a in all {
            let record = [self.text(&a.name), self.ty(&a.ty, a.spot)?];
            self.tables.extend(record);
            if matches!(a.ty.innermost().0, Type::Text) {
                self.strings(a)?;
                continue;
            }
            let Some(value) = &a.value else { return error(a.spot, format!("the annotation '{}' has no value", a.name)) };
            let at = self.first_value(value, &a.ty)?;
            self.tables.push(at);
        }
        Ok(())
    }
    fn buffer(&mut self, b: &Buffer, is_shared: bool) -> Result<()> {
        const HAS_PLACE: u32 = 4;
        let places = layout::places(self.program, b, false);
        let variable = |i: usize| self.program.globals[i].variable.clone();
        let size = places.iter().map(|(v, at)| at + layout::size(&variable(*v).ty, false)).max().unwrap_or(0);
        let register = b.register.place.map_or(NO_REGISTER, |(_, n)| n);
        let name = self.text(&b.name);
        self.tables.extend([name, size.next_multiple_of(16), b.is_texture as u32, places.len() as u32, register]);
        if !is_shared {
            self.tables.push(0);
        }
        for (v, at) in places {
            let v = self.program.globals[v].variable.clone();
            let value = match &v.value {
                Some(e) => self.first_value(e, &v.ty)?,
                None => 0,
            };
            let has_place = v.pack_offset.is_some() || matches!(v.register.place, Some(('c', _)));
            let flags = if has_place { HAS_PLACE } else { 0 };
            let record = [self.text(&v.name), self.ty(&v.ty, v.spot)?, self.semantic(&v.semantic), at, value, flags];
            self.tables.extend(record);
            if !is_shared {
                self.annotations(&v.annotations)?;
            }
        }
        Ok(())
    }
    fn object(&mut self, v: &Variable, is_shared: bool) -> Result<()> {
        let (inner, count) = v.ty.innermost();
        let mut kind = match inner {
            Type::Text => kind::TEXT,
            Type::Object(o) => kind_of(o).unwrap_or(0),
            _ => return error(v.spot, format!("'{}' has numbers and objects, which effects cannot have together", v.name)),
        };
        let values = parts(v);
        let is_call = |e: &&Expr| matches!(&e.what, What::Call(name, _) if &**name == "ConstructGSWithSO");
        let ty = if kind == kind::GEOMETRY_SHADER && values.iter().any(is_call) {
            kind = kind::STREAMS;
            self.streams_type(&v.ty)
        } else {
            self.ty(&v.ty, v.spot)?
        };
        let register = v.register.place.map_or(NO_REGISTER, |(_, n)| n);
        let record = [self.text(&v.name), ty, self.semantic(&v.semantic), register];
        self.tables.extend(record);
        if is_shared {
            return Ok(());
        }
        if kind == kind::TEXT {
            self.strings(v)?;
            return self.annotations(&v.annotations);
        }
        if values.len() > count as usize {
            return error(v.spot, format!("'{}' has too many values", v.name));
        }
        for i in 0..count as usize {
            let value = values.get(i).copied();
            match kind {
                kind::BLEND | kind::DEPTH | kind::RASTER | kind::SAMPLER => self.state(kind, value)?,
                kind::PIXEL_SHADER | kind::VERTEX_SHADER | kind::GEOMETRY_SHADER | kind::STREAMS => {
                    let (code, streams) = match value {
                        Some(e) if !is_nothing(e) => self.shader(e)?,
                        _ => (0, 0),
                    };
                    self.tables.push(code);
                    if kind == kind::STREAMS {
                        self.tables.push(streams);
                    }
                    self.shaders[0] += 1;
                }
                _ => {}
            }
        }
        self.annotations(&v.annotations)
    }
    fn state(&mut self, kind: u32, value: Option<&Expr>) -> Result<()> {
        let settings = match value.map(|e| (&e.what, e.spot)) {
            None => &[][..],
            Some((What::State(all), _)) => &all[..],
            Some((What::List(all), _)) if all.is_empty() => &[],
            Some((_, spot)) => return error(spot, "a state consists of settings in braces"),
        };
        // From Direct3D 10.1 on, every render target has factors of its own. Without an index, a setting is for all of them.
        const TARGETS: u32 = 8;
        const OF_TARGETS: std::ops::RangeInclusive<u32> = 38..=43;
        let (count_at, has_factors_each) = (self.tables.len(), self.target.minor > 0);
        self.tables.push(0);
        for s in settings {
            let found = STATES.iter().find(|(name, _, of, ..)| *of == kind && name.eq_ignore_ascii_case(&s.name));
            let Some((_, number, _, count, names)) = found else { return error(s.spot, format!("unknown state '{}'", s.name)) };
            let index = s.index.unwrap_or(0);
            if *count == 0 {
                let (name, element) = match s.value.first().map(|e| &e.what) {
                    Some(What::Name(name)) => (name, None),
                    Some(What::Index(list, i)) => match (&list.what, &i.what) {
                        (What::Name(name), What::Number(_, i)) => (name, Some(*i)),
                        _ => return error(s.spot, "a texture is needed here"),
                    },
                    _ => return error(s.spot, "a texture is needed here"),
                };
                let name = self.text(&name.clone());
                let (form, at) = match element {
                    Some(i) => (form::ELEMENT, self.put(&[name, i])),
                    None => (form::VARIABLE, name),
                };
                self.tables.extend([*number, index, form, at]);
                self.tables[count_at] += 1;
                continue;
            }
            let word = match s.value.first().map(|e| &e.what) {
                Some(What::Name(word)) => names.iter().find(|(name, _)| name.eq_ignore_ascii_case(word)).map(|(_, n)| *n),
                _ => None,
            };
            let numbers = match word {
                Some(n) => vec![(scalar(Base::Int), n)],
                None => self.constants(s, *count)?,
            };
            let at = self.numbers(&numbers);
            let is_for_all = has_factors_each && s.index.is_none() && OF_TARGETS.contains(number);
            for index in if is_for_all { 0..TARGETS } else { index..index.saturating_add(1) } {
                self.tables.extend([*number, index, form::NUMBERS, at]);
                self.tables[count_at] += 1;
            }
        }
        Ok(())
    }
    fn numbers(&mut self, all: &[(u32, u32)]) -> u32 {
        let mut words = vec![all.len() as u32];
        words.extend(all.iter().flat_map(|(kind, bits)| [*kind, *bits]));
        self.put(&words)
    }
    fn constants(&mut self, s: &Setting, count: u32) -> Result<Vec<(u32, u32)>> {
        let mut l = self.lower(s.spot)?;
        let mut all = Vec::new();
        for e in &s.value {
            let v = l.expr(e)?;
            let mut bases = Vec::new();
            v.ty.bases(&mut bases);
            for (v, base) in v.v.iter().zip(bases) {
                let (Some(bits), Some(base)) = (v.bits(), base) else {
                    return error(e.spot, format!("the state '{}' needs a constant value", s.name));
                };
                all.push(known(bits, base));
            }
        }
        if all.len() == 1 {
            all.resize(count as usize, all[0]);
        }
        if all.len() != count as usize {
            return error(s.spot, format!("the state '{}' needs {count} numbers", s.name));
        }
        Ok(all)
    }

    // --- Shaders ---

    /// The places of the code and of the list of outputs to buffers.
    fn shader(&mut self, e: &Expr) -> Result<(u32, u32)> {
        match &e.what {
            What::Compile(target, call) => {
                let (name, given): (_, &[Expr]) = match &call.what {
                    What::Call(name, given) => (name, given),
                    What::Name(name) => (name, &[]),
                    _ => return error(e.spot, "a call of a function is needed here"),
                };
                let Some(target) = super::target(target, self.flags) else {
                    return error(e.spot, format!("unrecognized compiler target '{target}'"));
                };
                if target.major != 4 || target.minor > self.target.minor {
                    return error(e.spot, "effects of Direct3D 10 need shaders of model 4");
                }
                let f = self.program.functions.iter().rev().find(|f| f.name == *name && f.body.is_some());
                let uniform = f.iter().flat_map(|f| &f.parameters).filter(|p| p.is_uniform);
                let (most, least) = (uniform.clone().count(), uniform.filter(|p| p.value.is_none()).count());
                if given.len() < least {
                    return error(e.spot, format!("'{name}' needs values for all of its uniform parameters"));
                }
                if f.is_some() && given.len() > most {
                    return error(e.spot, format!("'{name}' gets more values than it has uniform parameters"));
                }
                let code = super::shader(self.program.clone(), name, target, Some(given), self.flags)?;
                Ok((self.block(&code), 0))
            }
            What::Call(name, all) if &**name == "ConstructGSWithSO" => {
                let [shader, Expr { what: What::Text(streams), .. }] = &all[..] else {
                    return error(e.spot, "ConstructGSWithSO needs a shader and a text");
                };
                let code = self.shader(shader)?.0;
                Ok((code, self.text(&streams.clone())))
            }
            // The same shader as in a variable
            What::Name(name) => match self.find(name).map(|v| parts(v)).as_deref() {
                Some([value]) if !matches!(value.what, What::Name(_)) => self.shader(value),
                _ => error(e.spot, format!("'{name}' is not a compiled shader")),
            },
            What::Index(list, i) => {
                let (What::Name(name), What::Number(_, i)) = (&list.what, &i.what) else {
                    return error(e.spot, "a compiled shader is needed here");
                };
                match self.find(name).and_then(|v| parts(v).get(*i as usize).copied()) {
                    Some(value) if !matches!(value.what, What::Name(_) | What::Index(..)) => self.shader(value),
                    _ => error(e.spot, format!("'{name}' does not have this shader")),
                }
            }
            _ => error(e.spot, "a compiled shader is needed here"),
        }
    }
    fn find(&self, name: &str) -> Option<&'a Variable> {
        self.program.globals.iter().rev().map(|g| &*g.variable).find(|v| *v.name == *name)
    }

    // --- Techniques ---

    fn technique(&mut self, t: &Technique) -> Result<()> {
        let name = self.maybe_text(t.name.as_deref());
        self.tables.extend([name, t.passes.len() as u32]);
        self.annotations(&t.annotations)?;
        for p in &t.passes {
            let all = assignments(p)?;
            let name = self.maybe_text(p.name.as_deref());
            self.tables.extend([name, all.len() as u32]);
            self.annotations(&p.annotations)?;
            for (setting, index, value) in all {
                let (form, at) = self.assignment(setting, value)?;
                self.tables.extend([setting, index, form, at]);
            }
        }
        Ok(())
    }
    fn assignment(&mut self, setting: u32, e: &Expr) -> Result<(u32, u32)> {
        let number = match setting {
            setting::REFERENCE | setting::MASK => Some(Type::UINT),
            setting::FACTOR => Some(Type::vector(Base::Float, 4)),
            _ => None,
        };
        if let Some(ty) = number {
            return self.number(e, &ty);
        }
        if is_nothing(e) {
            return Ok((form::NUMBERS, self.numbers(&[(scalar(Base::Int), 0)])));
        }
        let wanted = match setting {
            setting::RASTER => kind::RASTER,
            setting::DEPTH => kind::DEPTH,
            setting::BLEND => kind::BLEND,
            setting::TARGET => kind::TARGET,
            setting::DEPTH_TARGET => kind::DEPTH_TARGET,
            setting::VERTEX_SHADER => kind::VERTEX_SHADER,
            setting::PIXEL_SHADER => kind::PIXEL_SHADER,
            _ => kind::GEOMETRY_SHADER,
        };
        let is_shader = matches!(wanted, kind::VERTEX_SHADER | kind::PIXEL_SHADER | kind::GEOMETRY_SHADER);
        let (name, index) = match &e.what {
            What::Name(name) => (name, None),
            What::Index(list, index) => match &list.what {
                What::Name(name) => (name, Some(&**index)),
                _ => return error(e.spot, "a variable is needed here"),
            },
            _ if is_shader => {
                let (code, streams) = self.shader(e)?;
                self.shaders[0] += 1;
                self.shaders[1] += 1;
                return Ok((form::SHADER, self.put(&[code, streams])));
            }
            _ => return error(e.spot, "a variable is needed here"),
        };
        let Some(v) = self.find(name) else { return error(e.spot, format!("undeclared identifier '{name}'")) };
        let fits = matches!(v.ty.innermost().0, Type::Object(o) if kind_of(o) == Some(wanted));
        if !fits || index.is_some() != matches!(v.ty, Type::Array(..)) {
            return error(e.spot, format!("'{name}' does not fit here"));
        }
        let name = self.text(&name.clone());
        let Some(index) = index else { return Ok((form::VARIABLE, name)) };
        let (l, i) = self.calculated(index, &Type::UINT)?;
        if let Some(i) = i.v[0].bits() {
            if i >= v.ty.innermost().1 {
                return error(e.spot, "the index is outside of the array");
            }
            return Ok((form::ELEMENT, self.put(&[name, i])));
        }
        let code = self.expression(l, &i)?;
        Ok((form::CALCULATED_ELEMENT, self.put(&[name, code])))
    }
    fn calculated(&self, e: &Expr, ty: &Type) -> Result<(Lower<'a>, Val)> {
        let mut l = self.lower(e.spot)?;
        let v = l.expr(e)?;
        l.spot = e.spot;
        let v = l.cast(v, ty)?;
        Ok((l, v))
    }
    fn number(&mut self, e: &Expr, ty: &Type) -> Result<(u32, u32)> {
        if let What::Name(name) = &e.what {
            // The reader converts it.
            if self.find(name).is_some_and(|v| !v.is_static && v.ty.count() == ty.count() && v.ty.num().is_some()) {
                return Ok((form::VARIABLE, self.text(&name.clone())));
            }
        }
        let (l, v) = self.calculated(e, ty)?;
        let base = ty.num().map_or(Base::Float, |n| n.base);
        if let Some(bits) = v.v.iter().map(|v| v.bits()).collect::<Option<Vec<u32>>>() {
            let all: Vec<_> = bits.iter().map(|b| known(*b, base)).collect();
            return Ok((form::NUMBERS, self.numbers(&all)));
        }
        Ok((form::CALCULATED, self.expression(l, &v)?))
    }

    // --- Calculations ---

    fn expression(&mut self, l: Lower<'a>, result: &Val) -> Result<u32> {
        let spot = l.spot;
        let mut c = Calculation { program: self.program, variables: Vec::new(), registers: 0, next: l.code.registers, count: 0, code: Vec::new() };
        for node in &l.code.nodes {
            let Node::Inst(i) = node else { return error(spot, "a pass cannot have conditions like this") };
            if c.instruction(i).is_none() {
                return error(spot, "there was an error compiling the expression: a pass cannot calculate this");
            }
        }
        for (i, v) in result.v.iter().enumerate() {
            let Some(from) = c.place(*v) else { return error(spot, "a pass cannot calculate this") };
            c.push(same::MOV, &[from], [OUTPUT, i as u32]);
        }
        let literals: Vec<u32> = l.code.constants.iter().flatten().copied().collect();
        let bytes = c.finish(&literals);
        Ok(self.block(&bytes))
    }
}
/// A number with its kind. Shaders use all bits for yes, and everything else 1.
fn known(bits: u32, base: Base) -> (u32, u32) {
    (scalar(base), if base == Base::Bool { (bits != 0) as u32 } else { bits })
}
/// What a variable begins with, for each of its elements.
fn parts(v: &Variable) -> Vec<&Expr> {
    match &v.value {
        Some(Expr { what: What::List(all), .. }) => all.iter().collect(),
        Some(one) => vec![one],
        None => Vec::new(),
    }
}
/// What a pass sets, with the numbers of render targets. Of the functions, the last arguments come first, as in the original.
fn assignments(p: &Pass) -> Result<Vec<(u32, u32, &Expr)>> {
    let mut all = Vec::new();
    for s in &p.settings {
        let v: Vec<&Expr> = s.value.iter().collect();
        if !s.is_call {
            let found = DIRECT.iter().find(|(name, _)| name.eq_ignore_ascii_case(&s.name));
            let (Some((_, number)), [value]) = (found, &v[..]) else {
                return error(s.spot, format!("'{}' cannot be set in a pass", s.name));
            };
            all.push((*number, s.index.unwrap_or(0), *value));
            continue;
        }
        match (&*s.name, &v[..]) {
            ("SetVertexShader", [shader]) => all.push((setting::VERTEX_SHADER, 0, *shader)),
            ("SetPixelShader", [shader]) => all.push((setting::PIXEL_SHADER, 0, *shader)),
            ("SetGeometryShader", [shader]) => all.push((setting::GEOMETRY_SHADER, 0, *shader)),
            ("SetRasterizerState", [state]) => all.push((setting::RASTER, 0, *state)),
            ("SetDepthStencilState", [state, reference]) => {
                all.extend([(setting::REFERENCE, 0, *reference), (setting::DEPTH, 0, *state)]);
            }
            ("SetBlendState", [state, factor, mask]) => {
                all.extend([(setting::FACTOR, 0, *factor), (setting::MASK, 0, *mask), (setting::BLEND, 0, *state)]);
            }
            ("SetRenderTargets", [first, rest @ .., depth]) if rest.len() < 8 => {
                all.extend(rest.iter().enumerate().map(|(i, target)| (setting::TARGET, i as u32 + 1, *target)));
                all.extend([(setting::DEPTH_TARGET, 0, *depth), (setting::TARGET, 0, *first)]);
            }
            _ => return error(s.spot, format!("'{}' with {} arguments is not known in a pass", s.name, v.len())),
        }
    }
    Ok(all)
}

const LITERALS: u32 = 1;
const CONSTANTS: u32 = 2;
const OUTPUT: u32 = 4;
const TEMPORARIES: u32 = 7;
/// The codes of calculations that have the same meaning as instructions of shaders. See `effects/expression.rs`.
mod same {
    pub const MOV: u32 = 0x100;
    pub const NEG: u32 = 0x101;
    pub const MIN: u32 = 0x200;
    pub const MAX: u32 = 0x201;
    pub const GE: u32 = 0x203;
    pub const ADD: u32 = 0x204;
    pub const MUL: u32 = 0x205;
    pub const ITOF: u32 = 0x130;
    pub const FTOI: u32 = 0x132;
    /// All bits for a float that is not zero.
    pub const IS: u32 = 0x137;
    pub const NOT: u32 = 0x121;
    pub const AND: u32 = 0x230;
    pub const INEG: u32 = 0x120;
}
/// A place of a single number.
#[derive(Clone, Copy)]
struct From {
    table: u32,
    at: u32,
    further: Option<[u32; 2]>,
}
struct Calculation<'a> {
    program: &'a Program,
    /// The numbers of the variables, and where their registers begin.
    variables: Vec<(usize, u32)>,
    registers: u32,
    /// The next free place for a number in between.
    next: u32,
    count: u32,
    code: Vec<u32>,
}
impl Calculation<'_> {
    fn push(&mut self, op: u32, from: &[From], to: [u32; 2]) {
        self.count += 1;
        self.code.extend([op << 20 | 1, from.len() as u32]);
        for f in from {
            match f.further {
                Some(more) => self.code.extend([1, more[0], more[1]]),
                None => self.code.push(0),
            }
            self.code.extend([f.table, f.at]);
        }
        self.code.extend([0, to[0], to[1]]);
    }
    /// Calculates something in between.
    fn step(&mut self, op: u32, from: &[From]) -> From {
        let at = self.next;
        self.next += 1;
        self.push(op, from, [TEMPORARIES, at]);
        From { table: TEMPORARIES, at, further: None }
    }
    /// Registers count from the beginning of each variable, and not of its buffer.
    fn of_buffer(&mut self, buffer: u16, at: u32) -> Option<From> {
        let b = &self.program.buffers[buffer as usize];
        let is_it = |(v, start): &(usize, u32)| {
            (*start..start + layout::size(&self.program.globals[*v].variable.ty, false)).contains(&at)
        };
        let (v, start) = layout::places(self.program, b, false).into_iter().find(is_it)?;
        let first = match self.variables.iter().find(|(known, _)| *known == v) {
            Some((_, first)) => *first,
            None => {
                let first = self.registers;
                self.variables.push((v, first));
                self.registers += layout::size(&self.program.globals[v].variable.ty, false).div_ceil(16);
                first
            }
        };
        Some(From { table: CONSTANTS, at: first * 4 + (at - start) / 4, further: None })
    }
    fn place(&mut self, v: V) -> Option<From> {
        Some(match v {
            // Literals get their places at the end.
            V::Bits(bits) => From { table: LITERALS, at: bits, further: None },
            V::Reg(at) => From { table: TEMPORARIES, at, further: None },
            V::Buffer(b, vector, component) => self.of_buffer(b, u32::from(vector) * 16 + u32::from(component) * 4)?,
            V::In(..) => return None,
        })
    }
    fn input(&mut self, a: &Arg, op: u32) -> Option<From> {
        match a {
            Arg::One(s) => {
                let mut from = self.place(s.v)?;
                if s.absolute {
                    let other = self.step(same::NEG, &[from]);
                    from = self.step(same::MAX, &[from, other]);
                }
                if s.negate {
                    let is_whole = matches!(op, IADD | IMUL | IMAD | IMAX | IMIN | INEG);
                    from = self.step(if is_whole { same::INEG } else { same::NEG }, &[from]);
                }
                Some(from)
            }
            Arg::Chosen(many, vector, component, index) => {
                let index = self.input(&Arg::One(*index), IADD)?;
                // Only a place of its own can be added to another one.
                let index = self.step(same::MOV, &[index]);
                let further = Some([index.table, index.at]);
                let at = vector * 4 + u32::from(*component);
                match many {
                    Many::Buffer(b) => Some(From { further, ..self.of_buffer(*b, at * 4)? }),
                    // They come before all other literals.
                    Many::Constants => Some(From { table: LITERALS, at, further }),
                    _ => None,
                }
            }
            _ => None,
        }
    }
    fn instruction(&mut self, i: &Inst) -> Option<()> {
        let to = i.to.iter().find_map(|t| match t {
            To::Reg(r) => Some([TEMPORARIES, *r]),
            _ => None,
        })?;
        let mut from = Vec::new();
        for a in &i.args {
            match a {
                Arg::Vector(all) => {
                    let all = all.iter().map(|s| self.input(&Arg::One(*s), i.op)).collect::<Option<Vec<_>>>()?;
                    from.extend(all);
                }
                other => from.push(self.input(other, i.op)?),
            }
        }
        let from = &from[..];
        let is = |c: &mut Self, yes: From, is_not: bool| {
            let yes = c.step(same::IS, &[yes]);
            if is_not { c.step(same::NOT, &[yes]) } else { yes }
        };
        let simple = match i.op {
            MOV => same::MOV,
            ADD => same::ADD,
            MUL => same::MUL,
            DIV => 0x208,
            MIN => same::MIN,
            MAX => same::MAX,
            RCP => 0x103,
            FRC => 0x104,
            EXP => 0x105,
            LOG => 0x106,
            RSQ => 0x107,
            SQRT => 0x112,
            SINCOS => if matches!(i.to[0], To::Reg(_)) { 0x108 } else { 0x109 },
            ITOF => same::ITOF,
            UTOF => 0x131,
            FTOI => same::FTOI,
            FTOU => 0x133,
            ROUND_NE => 0x138,
            ROUND_NI => 0x139,
            ROUND_PI => 0x13a,
            IADD => 0x216,
            IMUL => 0x219,
            INEG => same::INEG,
            UDIV => if matches!(i.to[0], To::Reg(_)) { 0x21a } else { 0x21b },
            IMIN => 0x21d,
            IMAX => 0x21e,
            UMIN => 0x21f,
            UMAX => 0x220,
            ILT => 0x210,
            IGE => 0x211,
            IEQ => 0x212,
            INE => 0x213,
            UGE => 0x214,
            ULT => 0x215,
            AND => same::AND,
            OR => 0x231,
            XOR => 0x233,
            NOT => same::NOT,
            ISHL => 0x234,
            ISHR => 0x235,
            USHR => 0x236,
            MOVC => 0x301,
            _ => 0,
        };
        let result = match i.op {
            _ if simple != 0 && !i.saturate => {
                self.push(simple, from, to);
                return Some(());
            }
            _ if simple != 0 => self.step(simple, from),
            MAD => {
                let product = self.step(same::MUL, &from[..2]);
                self.step(same::ADD, &[product, from[2]])
            }
            DP2 | DP3 | DP4 => {
                let half = from.len() / 2;
                let mut sum = self.step(same::MUL, &[from[0], from[half]]);
                for n in 1..half {
                    let product = self.step(same::MUL, &[from[n], from[half + n]]);
                    sum = self.step(same::ADD, &[sum, product]);
                }
                sum
            }
            // A comparison gives 1.0 here, where shaders need all bits.
            LT => {
                let yes = self.step(0x202, from);
                is(self, yes, false)
            }
            GE => {
                let yes = self.step(same::GE, from);
                is(self, yes, false)
            }
            EQ | NE => {
                let one = self.step(same::GE, from);
                let other = self.step(same::GE, &[from[1], from[0]]);
                let both = self.step(same::MUL, &[one, other]);
                is(self, both, i.op == NE)
            }
            ROUND_Z => {
                let whole = self.step(same::FTOI, from);
                self.step(same::ITOF, &[whole])
            }
            _ => return None,
        };
        let result = if i.saturate {
            let (zero, one) = (self.place(ZERO)?, self.place(float(1.0))?);
            let low = self.step(same::MAX, &[result, zero]);
            self.step(same::MIN, &[low, one])
        } else {
            result
        };
        self.push(same::MOV, &[result], to);
        Some(())
    }
    /// The container with the three parts of an expression.
    fn finish(mut self, tables: &[u32]) -> Vec<u8> {
        let mut literals = tables.to_vec();
        let mut at = 0;
        for _ in 0..self.count {
            let inputs = self.code[at + 1];
            at += 2;
            for _ in 0..=inputs {
                let is_chosen = self.code[at] != 0;
                at += if is_chosen { 3 } else { 1 };
                if self.code[at] == LITERALS && !is_chosen {
                    let bits = self.code[at + 1];
                    let found = literals.iter().position(|l| *l == bits);
                    self.code[at + 1] = found.unwrap_or(literals.len()) as u32;
                    if found.is_none() {
                        literals.push(bits);
                    }
                }
                at += 2;
            }
        }
        literals.resize(literals.len().next_multiple_of(4), 0);

        const HEAD: usize = 28;
        const ROW: usize = 20;
        let mut names = Vec::new();
        let first_name = HEAD + self.variables.len() * ROW;
        let mut rows = Vec::new();
        for (v, first) in &self.variables {
            const FLOATS: u32 = 2;
            let variable = &self.program.globals[*v].variable;
            let count = layout::size(&variable.ty, false).div_ceil(16);
            rows.extend([(first_name + names.len()) as u32, FLOATS | first << 16, count, 0, 0]);
            names.extend(variable.name.bytes().chain([0]));
        }
        let creator = (first_name + names.len()) as u32;
        names.extend(b"Gunnlod\0");
        names.resize(names.len().next_multiple_of(4), 0);
        const VERSION: u32 = 0x4658_0000;
        let mut table = bytes_of(&[HEAD as u32, creator, VERSION, self.variables.len() as u32, HEAD as u32, 0, creator]);
        table.extend(bytes_of(&rows));
        table.extend(names);

        let mut numbers = vec![literals.len() as u32];
        numbers.extend(literals);
        let mut code = vec![self.count];
        code.extend(self.code);
        // The original ends with these.
        code.extend([0xf0f0_f0f0, 0x0f0f_0f0f, 0xffff]);
        container(&[(b"CTAB", &table), (b"CLI4", &bytes_of(&numbers)), (b"FXLC", &bytes_of(&code))])
    }
}
