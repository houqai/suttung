//! Translates shaders of model 6 to the Metal Shading Language.
//!
//! Their code is that of LLVM: every value is calculated once and has a type, and blocks jump to
//! each other. Metal has no jumps, so loops and nested blocks are made from them, as described in
//! "Beyond Relooper" by Norman Ramsey: what a block dominates is written inside of it, and a
//! block with several ways to it comes after a `do { } while (false)` which these ways leave.
//!
//! Whole numbers are unsigned everywhere, and converted where the sign matters.
use crate::bitcode::*;
use crate::dxbc::{self, Element, Stage};
use crate::msl::{link_text, Binding, Kind, Memory, Role, Shape, Translated, ENTRY, HELPERS};
use crate::once;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write;
use std::sync::Arc;

type Result<T = ()> = std::result::Result<T, String>;

// --- What the metadata says ---

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Class {
    Resource,
    Access,
    Constants,
    Sampler,
}
impl Class {
    fn from_number(n: i64) -> Result<Class> {
        [Class::Resource, Class::Access, Class::Constants, Class::Sampler]
            .get(n as usize).copied().ok_or_else(|| format!("unknown class of resources {n}"))
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Base {
    F,
    I,
    U,
    /// Two halves of a number with 64 bits, which atomic functions need as a whole.
    Long,
}
impl Base {
    fn name(self) -> &'static str {
        match self {
            Base::F => "float",
            Base::I => "int",
            Base::U => "uint",
            Base::Long => "ulong",
        }
    }
    /// From DXIL::ComponentType.
    fn from_number(n: i64) -> Base {
        match n {
            2 | 4 | 6 => Base::I,
            1 | 3 | 5 | 7 => Base::U,
            _ => Base::F,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum What {
    Texture(Shape, Base),
    Raw,
    Structured(u32),
    Constants,
    Sampler,
    /// What rays are tested against.
    Scene,
}
fn what(kind: i64, component: i64, stride: i64) -> Result<What> {
    let shape = match kind {
        1 => Shape::D1,
        2 => Shape::D2,
        3 => Shape::Multi,
        4 => Shape::D3,
        5 => Shape::Cube,
        6 => Shape::D1Array,
        7 => Shape::D2Array,
        8 => Shape::MultiArray,
        9 => Shape::CubeArray,
        10 => Shape::Buffer,
        11 => return Ok(What::Raw),
        12 => return Ok(What::Structured(stride.max(1) as u32)),
        13 | 15 => return Ok(What::Constants),
        14 => return Ok(What::Sampler),
        16 => return Ok(What::Scene),
        other => return Err(format!("unknown kind of resource {other}")),
    };
    Ok(What::Texture(shape, Base::from_number(component)))
}
/// A range of registers.
struct Range {
    /// In `Module::variables`: what stands for it in the code of a library.
    variable: Option<usize>,
    class: Class,
    /// Its number in the class.
    id: i64,
    space: u32,
    lower: u32,
    count: u32,
    what: What,
}
#[derive(Clone)]
struct Parameter {
    id: i64,
    name: String,
    /// One for each row.
    indices: Vec<u32>,
    /// DXIL::SemanticKind
    system: i64,
    base: Base,
    interpolation: i64,
    columns: usize,
    register: u32,
    first_column: u32,
}
mod semantic {
    pub const VERTEX_ID: i64 = 1;
    pub const INSTANCE_ID: i64 = 2;
    pub const POSITION: i64 = 3;
    pub const TARGET_ARRAY_INDEX: i64 = 4;
    pub const VIEWPORT_INDEX: i64 = 5;
    pub const CLIP_DISTANCE: i64 = 6;
    pub const CULL_DISTANCE: i64 = 7;
    pub const PRIMITIVE_ID: i64 = 10;
    pub const SAMPLE_INDEX: i64 = 12;
    pub const IS_FRONT_FACE: i64 = 13;
    pub const COVERAGE: i64 = 14;
    pub const TARGET: i64 = 16;
    pub const DEPTH: i64 = 17;
    pub const DEPTH_LESS_EQUAL: i64 = 18;
    pub const DEPTH_GREATER_EQUAL: i64 = 19;
    pub const STENCIL: i64 = 20;
    pub const EDGE_FACTOR: i64 = 25;
    pub const INSIDE_FACTOR: i64 = 26;
    pub const SHADING_RATE: i64 = 29;
    pub const CULL_PRIMITIVE: i64 = 30;
}

pub struct Shader {
    pub stage: Stage,
    pub inputs: Vec<Element>,
    /// The shaders of a library share it.
    module: Arc<Module>,
    /// In `Module::functions`.
    main: usize,
    ranges: Arc<Vec<Range>>,
    /// Inputs, outputs, and what is the same for a whole patch or for a primitive of a mesh.
    signature: [Vec<Parameter>; 3],
    threads: [u32; 3],
    early_tests: bool,
    pub patch: Option<Patch>,
    mesh: Option<Mesh>,
    /// What it does for ray tracing.
    ray: Option<Ray>,
    /// What a geometry shader takes and makes.
    pub gs: Option<dxbc::Gs>,
}
/// The kinds of shaders for ray tracing, in the order of DXIL::ShaderKind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ray {
    Generation,
    Intersection,
    AnyHit,
    ClosestHit,
    Miss,
    Callable,
}
/// What a mesh shader makes at most.
#[derive(Clone, Copy, Debug)]
struct Mesh {
    vertices: u32,
    primitives: u32,
    /// 2 for lines, 3 for triangles.
    corners: u32,
}
/// How a hull or a domain shader divides surfaces.
#[derive(Clone, Copy, Debug)]
pub struct Patch {
    /// In `Module::functions`: calculates what is the same for a whole patch. Only in a hull shader.
    function: Option<usize>,
    pub inputs: u32,
    pub outputs: u32,
    /// 1 for lines, 2 for triangles, 3 for quads.
    pub domain: u32,
    /// Whole numbers, powers of 2, odd and even with fractions, from 1 on.
    pub partition: u32,
    /// Points, lines, clockwise and counter-clockwise triangles, from 1 on.
    pub primitive: u32,
    pub most: f32,
}
impl Patch {
    /// The description of a patch for a hull shader of Direct3D 11.
    pub fn new(inputs: u32, outputs: u32, domain: u32, partition: u32, primitive: u32, most: f32) -> Patch {
        Patch { function: None, inputs, outputs, domain, partition, primitive, most }
    }
}

/// The function that metadata names.
fn function_of(module: &Module, node: Option<usize>) -> Option<usize> {
    match module.metadata.get(node?)? {
        Metadata::Value(v) => match module.values.get(*v)? {
            Value::Function(_, f) => Some(*f),
            _ => None,
        },
        _ => None,
    }
}
fn read_ranges(module: &Module, resources: Option<usize>) -> Result<Vec<Range>> {
    let mut ranges = Vec::new();
    for (class, all) in module.node(resources).iter().enumerate() {
        let class = Class::from_number(class as i64)?;
        for range in module.node(*all) {
            let fields = module.node(*range);
            let int = |n: usize| fields.get(n).and_then(|i| module.int(*i)).ok_or("a resource is described badly");
            // Pairs of a tag and a value: 0 is the type of an element, 1 is its size.
            let extra = module.node(*fields.last().ok_or("a resource is described badly")?);
            let tagged = |tag: i64| extra.chunks_exact(2).find(|c| module.int(c[0]) == Some(tag)).and_then(|c| module.int(c[1]));
            let what = match class {
                Class::Resource | Class::Access => what(int(6)?, tagged(0).unwrap_or(9), tagged(1).unwrap_or(4))?,
                Class::Constants => What::Constants,
                Class::Sampler => What::Sampler,
            };
            let mut variable = None;
            if let Some(Metadata::Value(v)) = fields.get(1).and_then(|i| module.metadata.get((*i)?)) {
                let mut value = module.values.get(*v);
                while let Some(Value::Constant(_, Constant::Cast(_, from))) = value {
                    value = module.values.get(*from);
                }
                if let Some(Value::Variable(_, i)) = value {
                    variable = Some(*i);
                }
            }
            ranges.push(Range {
                variable, class, id: int(0)?, space: int(3)? as u32, lower: int(4)? as u32, count: int(5)? as u32, what,
            });
        }
    }
    Ok(ranges)
}
/// A description that a library of ray tracing shaders carries.
pub enum Subobject {
    State { name: Option<String>, _flags: u32 },
    GlobalRoot { name: Option<String>, bytes: Vec<u8> },
    LocalRoot { name: Option<String>, bytes: Vec<u8> },
    Association { name: Option<String>, subobject: Option<String>, exports: Vec<String> },
    ShaderConfig { name: Option<String>, _payload: u32, _attribute: u32 },
    PipelineConfig { name: Option<String>, depth: u32, flags: u32 },
    HitGroup {
        name: Option<String>,
        _kind: u32,
        any: Option<String>,
        closest: Option<String>,
        intersection: Option<String>,
    },
}
impl Subobject {
    pub fn name(&self) -> Option<&str> {
        match self {
            Subobject::State { name, .. } | Subobject::GlobalRoot { name, .. }
            | Subobject::LocalRoot { name, .. } | Subobject::Association { name, .. }
            | Subobject::ShaderConfig { name, .. } | Subobject::PipelineConfig { name, .. }
            | Subobject::HitGroup { name, .. } => name.as_deref(),
        }
    }
}
fn rdat_word(data: &[u8], at: usize) -> Result<u32> {
    data.get(at..at + 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes)
        .ok_or("a description in the library is cut off".into())
}
fn rdat_part<'a>(rdat: &'a [u8], wanted: u32) -> Result<Option<&'a [u8]>> {
    if rdat.is_empty() {
        return Ok(None);
    }
    if rdat_word(rdat, 0)? != 0x10 {
        return Err("the descriptions in the library have another form".into());
    }
    for k in 0..rdat_word(rdat, 4)? {
        let at = 8 + k as usize * 4;
        let offset = rdat_word(rdat, at)? as usize;
        if rdat_word(rdat, offset)? != wanted {
            continue;
        }
        let size = rdat_word(rdat, offset + 4)? as usize;
        let start = offset + 8;
        return rdat.get(start..start + size).map(Some).ok_or("a part of the descriptions is cut off".into());
    }
    Ok(None)
}
fn rdat_string(strings: &[u8], offset: u32) -> Result<Option<String>> {
    if offset == u32::MAX {
        return Ok(None);
    }
    let rest = strings.get(offset as usize..).ok_or("a string of the descriptions is missing")?;
    let end = rest.iter().position(|b| *b == 0).ok_or("a string of the descriptions has no end")?;
    let text = String::from_utf8_lossy(&rest[..end]);
    Ok((!text.is_empty()).then(|| text.into_owned()))
}
/// The descriptions inside a library of ray tracing shaders.
pub fn subobjects(container: &[u8]) -> Result<Vec<Subobject>> {
    let Some(rdat) = dxbc::part(container, b"RDAT") else { return Ok(Vec::new()) };
    let Some(table) = rdat_part(rdat, 6)? else { return Ok(Vec::new()) };
    let strings = rdat_part(rdat, 1)?.unwrap_or(&[]);
    let arrays = rdat_part(rdat, 2)?.unwrap_or(&[]);
    let raw = rdat_part(rdat, 5)?.unwrap_or(&[]);
    let count = rdat_word(table, 0)? as usize;
    let stride = rdat_word(table, 4)? as usize;
    if stride < 8 {
        return Err("the descriptions of the library have a bad size".into());
    }
    let mut all = Vec::new();
    for k in 0..count {
        let at = 8 + k * stride;
        let record = table.get(at..at + stride).ok_or("the descriptions of the library are cut off")?;
        let field = |n: usize| rdat_word(record, n * 4);
        let kind = field(0)?;
        let name = rdat_string(strings, field(1)?)?;
        let item = match kind {
            0 => Subobject::State { name, _flags: field(2)? },
            1 | 2 => {
                let start = field(2)? as usize;
                let len = field(3)? as usize;
                let bytes = raw.get(start..start + len).ok_or("a root signature in the library is cut off")?.to_vec();
                if kind == 1 { Subobject::GlobalRoot { name, bytes } } else { Subobject::LocalRoot { name, bytes } }
            }
            8 => {
                let subobject = rdat_string(strings, field(2)?)?;
                let first = field(3)? as usize;
                let n = rdat_word(arrays, first * 4)? as usize;
                let mut exports = Vec::new();
                for i in 0..n {
                    let offset = (first + 1 + i) * 4;
                    if let Some(name) = rdat_string(strings, rdat_word(arrays, offset)?)? {
                        exports.push(name);
                    }
                }
                Subobject::Association { name, subobject, exports }
            }
            9 => Subobject::ShaderConfig { name, _payload: field(2)?, _attribute: field(3)? },
            10 => Subobject::PipelineConfig { name, depth: field(2)?, flags: 0 },
            11 => Subobject::HitGroup {
                name,
                _kind: field(2)?,
                any: rdat_string(strings, field(3)?)?,
                closest: rdat_string(strings, field(4)?)?,
                intersection: rdat_string(strings, field(5)?)?,
            },
            12 => Subobject::PipelineConfig { name, depth: field(2)?, flags: field(3)? },
            other => {
                once(format!("a description of kind {other} inside a library is not supported"));
                continue;
            }
        };
        all.push(item);
    }
    Ok(all)
}
/// The shaders for ray tracing in a library, with their names.
pub fn parse_library(container: &[u8]) -> Result<Vec<(String, Shader)>> {
    const SHADER_KIND: i64 = 8;
    let part = dxbc::part(container, b"DXIL").ok_or("the library has no code")?;
    let module = Arc::new(Module::read(in_part(part)?)?);
    let list = |name: &str| module.names.get(name).map_or(&[][..], |ids| &ids[..]);
    if module.node(list("dx.shaderModel").first().copied()).first().and_then(|i| module.text(*i)) != Some("lib") {
        return Err("this is not a library".into());
    }
    let ranges = Arc::new(read_ranges(&module, list("dx.resources").first().copied())?);
    let mut all = Vec::new();
    for entry in list("dx.entryPoints") {
        // The first one stands for the whole library and has no function.
        let [function, name, _, _, properties] = module.node(Some(*entry))[..] else { continue };
        let Some(main) = function_of(&module, function) else { continue };
        let kind = module.node(properties).chunks_exact(2).find(|p| module.int(p[0]) == Some(SHADER_KIND)).and_then(|p| module.int(p[1]));
        let ray = match kind {
            Some(7) => Ray::Generation,
            Some(8) => Ray::Intersection,
            Some(9) => Ray::AnyHit,
            Some(10) => Ray::ClosestHit,
            Some(11) => Ray::Miss,
            Some(12) => Ray::Callable,
            _ => continue,
        };
        let name = module.text(name).unwrap_or(&module.functions[main].name).to_string();
        all.push((name, Shader {
            stage: Stage::Rays, inputs: Vec::new(), module: with_calls(&module, main)?, main, ranges: ranges.clone(),
            signature: Default::default(), threads: [1; 3], early_tests: false, patch: None, mesh: None, ray: Some(ray),
            gs: None,
        }));
    }
    Ok(all)
}

pub fn parse(container: &[u8]) -> Result<Shader> {
    let part = dxbc::part(container, b"DXIL").ok_or("the shader has no code")?;
    let mut module = Module::read(in_part(part)?)?;
    let list = |name: &str| module.names.get(name).and_then(|ids| ids.first()).copied();
    let kind = module.node(list("dx.shaderModel"));
    let stage = match kind.first().and_then(|i| module.text(*i)) {
        Some("ps") => Stage::Pixel,
        Some("vs") => Stage::Vertex,
        Some("cs") => Stage::Compute,
        Some("gs") => Stage::Geometry,
        Some("hs") => Stage::Hull,
        Some("ds") => Stage::Domain,
        Some("ms") => Stage::Mesh,
        Some("as") => Stage::Amplification,
        Some(other) => return Err(format!("shaders of the kind {other} are not supported")),
        None => return Err("the shader does not say what it is".into()),
    };
    let entry = module.node(list("dx.entryPoints"));
    let [function, _, signatures, resources, properties] = entry[..] else { return Err("the shader has no start".into()) };
    let main = function_of(&module, function).ok_or("the shader has no start")?;
    let ranges = Arc::new(read_ranges(&module, resources)?);

    // --- Signatures and properties ---

    let parameters = |list: Option<usize>| -> Result<Vec<Parameter>> {
        module.node(list).iter().map(|p| {
            let fields = module.node(*p);
            let int = |n: usize| fields.get(n).and_then(|i| module.int(*i)).ok_or("a signature is described badly");
            let indices = module.node(*fields.get(4).ok_or("a signature is described badly")?);
            Ok(Parameter {
                id: int(0)?,
                name: fields.get(1).and_then(|i| module.text(*i)).unwrap_or("").to_uppercase(),
                indices: indices.iter().map(|i| module.int(*i).unwrap_or(0) as u32).collect(),
                system: int(3)?,
                base: Base::from_number(int(2)?),
                interpolation: int(5)?,
                columns: int(7)?.clamp(1, 4) as usize,
                register: int(8)? as u32,
                first_column: int(9)?.clamp(0, 3) as u32,
            })
        }).collect()
    };
    let both = module.node(signatures);
    let part = |n: usize| parameters(both.get(n).copied().flatten());
    let signature = [part(0)?, part(1)?, part(2)?];
    let mut threads = [1; 3];
    let mut early_tests = false;
    let (mut patch, mut mesh) = (None, None);
    let mut gs = None;
    let mut read_threads = |node: Option<usize>| {
        for (n, i) in threads.iter_mut().zip(module.node(node)) {
            *n = module.int(*i).unwrap_or(1) as u32;
        }
    };
    for pair in module.node(properties).chunks_exact(2) {
        match module.int(pair[0]) {
            Some(0) => early_tests = module.int(pair[1]).unwrap_or(0) & 8 != 0,
            Some(4) => read_threads(pair[1]),
            // Geometry shaders: the primitive, the most vertices, the streams, what comes out, and the instances.
            Some(1) => {
                let fields: Vec<_> = module.node(pair[1]).iter().map(|i| module.int(*i).unwrap_or(0) as u32).collect();
                let [input, most, streams, output, instances] = fields[..] else {
                    return Err("a geometry shader is described badly".into());
                };
                if streams != 1 {
                    return Err("geometry shaders of model 6 with several streams are not supported".into());
                }
                gs = Some(dxbc::Gs { input, output, most, instances: instances.max(1) });
            }
            // Mesh and amplification shaders.
            Some(kind @ (9 | 10)) => {
                let fields = module.node(pair[1]);
                read_threads(fields.first().copied().flatten());
                let int = |n: usize| fields.get(n).and_then(|i| module.int(*i)).unwrap_or(0) as u32;
                mesh = (kind == 9).then(|| Mesh { vertices: int(1).max(1), primitives: int(2).max(1), corners: int(3) + 1 });
            }
            // Domain and number of points.
            Some(2) => {
                let fields = module.node(pair[1]);
                let int = |n: usize| fields.get(n).and_then(|i| module.int(*i)).unwrap_or(0) as u32;
                patch = Some(Patch {
                    function: None, inputs: int(1), outputs: int(1), domain: int(0), partition: 1, primitive: 3, most: 64.0,
                });
            }
            Some(3) => {
                let fields = module.node(pair[1]);
                let int = |n: usize| fields.get(n).and_then(|i| module.int(*i)).unwrap_or(0) as u32;
                let most = fields.get(6).and_then(|i| module.float(*i)).unwrap_or(64.0);
                patch = Some(Patch {
                    function: function_of(&module, fields.first().copied().flatten()),
                    inputs: int(1), outputs: int(2), domain: int(3), partition: int(4), primitive: int(5), most,
                });
            }
            _ => {}
        }
    }
    if calls_functions(&module, main)? {
        inline_calls(&mut module, main)?;
    }
    if let Some(f) = patch.as_ref().and_then(|p| p.function) {
        if f != main && calls_functions(&module, f)? {
            inline_calls(&mut module, f)?;
        }
    }
    let inputs = dxbc::inputs(container).unwrap_or_default();
    Ok(Shader { stage, inputs, main, ranges, signature, threads, early_tests, patch, mesh, ray: None, gs, module: Arc::new(module) })
}

/// Joins a geometry shader that only copies each triangle, perhaps to another layer, with the vertex shader before it,
/// like `dxbc::join`. Unreal Engine fills volumes with such shaders.
pub fn join(vertex: &Shader, geometry: &Shader) -> Result<Shader> {
    let refuse = |why: &str| Err(format!("geometry shaders of model 6 that {why} are not supported"));
    const TRIANGLES: u32 = 3;
    const TRIANGLE_STRIP: u32 = 5;
    if !geometry.gs.is_some_and(|gs| gs.input == TRIANGLES && gs.output == TRIANGLE_STRIP && gs.instances == 1) {
        return refuse("change the kind of primitive");
    }
    let module = &geometry.module;
    let function = &module.functions[geometry.main];
    let [body] = &function.blocks[..] else { return refuse("calculate") };
    let number = |id: ValueId| match module.value(function, id) {
        Ok(Value::Constant(_, Constant::Int(n))) => Some(*n),
        Ok(Value::Constant(_, Constant::Null | Constant::Undefined)) => Some(0),
        _ => None,
    };
    // Inputs, as the parameter, the row, the column and the vertex.
    let mut loaded: BTreeMap<ValueId, [i64; 4]> = BTreeMap::new();
    // For each vertex and each number that comes out: the input it is.
    let mut sources: [BTreeMap<[i64; 3], [i64; 3]>; 3] = Default::default();
    let mut vertices = 0;
    let mut has_cut = false;
    for i in body {
        let arguments = match &i.operation {
            Operation::Call(f, arguments) => {
                let Value::Function(_, f) = module.value(function, *f)? else { return refuse("call functions") };
                if module.functions[*f].name.starts_with("llvm.") { continue; }
                arguments
            }
            Operation::Return(_) => break,
            _ => return refuse("calculate"),
        };
        let numbers: Vec<Option<i64>> = arguments.iter().map(|a| number(*a)).collect();
        match numbers[..] {
            [Some(4), Some(sig), Some(row), Some(column), Some(corner)] => {
                loaded.insert(i.result.ok_or("an input goes nowhere")?, [sig, row, column, corner]);
            }
            [Some(5), Some(sig), Some(row), Some(column), _] if vertices < 3 && !has_cut => {
                match loaded.get(&arguments[4]) {
                    Some(&[from, from_row, from_column, corner]) if corner == vertices as i64 => {
                        sources[vertices].insert([sig, row, column], [from, from_row, from_column]);
                    }
                    _ => return refuse("calculate"),
                }
            }
            [Some(97), _] => vertices += 1,
            [Some(98), _] if vertices == 3 => has_cut = true,
            [Some(99), _] if vertices == 2 => (vertices, has_cut) = (3, true),
            _ => return refuse("calculate"),
        }
    }
    if vertices != 3 {
        return refuse("add or remove vertices");
    }
    if sources[0] != sources[1] || sources[0] != sources[2] {
        return refuse("treat vertices differently");
    }

    // The vertex shader keeps its own numbers of outputs, but they get the names and meanings of the later ones.
    let mut outputs = vertex.signature[1].clone();
    for p in &mut outputs {
        // Nobody reads what the geometry shader drops.
        (p.system, p.name) = (0, format!("DROPPED{}", p.id));
    }
    let mut taken = std::collections::BTreeSet::new();
    for p in &geometry.signature[1] {
        let from: Vec<[i64; 3]> = sources[0].range([p.id, 0, 0]..[p.id + 1, 0, 0]).map(|(to, from)| {
            // Whole parameters are copied, so rows and columns stay.
            if to[1..] == from[1..] { Ok(*from) } else { Err(()) }
        }).collect::<std::result::Result<_, ()>>().map_err(|()| "geometry shaders that reorder numbers are not supported")?;
        let Some(first) = from.first() else { return refuse("leave an output open") };
        if from.iter().any(|f| f[0] != first[0]) {
            return refuse("mix parameters");
        }
        let input = geometry.signature[0].iter().find(|i| i.id == first[0]).ok_or("an unknown input")?;
        let is_same = |o: &&Parameter| (o.register, o.first_column, o.indices.len()) == (input.register, input.first_column, input.indices.len());
        let own = vertex.signature[1].iter().find(is_same).ok_or("a geometry shader reads what no vertex shader writes")?;
        if own.indices.len() != p.indices.len() || !taken.insert(own.id) {
            return refuse("copy a parameter twice");
        }
        let to = outputs.iter_mut().find(|o| o.id == own.id).unwrap();
        *to = Parameter { id: own.id, base: own.base, columns: own.columns, ..p.clone() };
    }
    Ok(Shader {
        stage: vertex.stage, inputs: vertex.inputs.clone(), module: vertex.module.clone(), main: vertex.main,
        ranges: vertex.ranges.clone(), signature: [vertex.signature[0].clone(), outputs, vertex.signature[2].clone()],
        threads: vertex.threads, early_tests: vertex.early_tests, patch: vertex.patch, mesh: vertex.mesh, ray: vertex.ray,
        gs: None,
    })
}

/// Whether a function calls another one that is not built in.
fn calls_functions(module: &Module, which: usize) -> Result<bool> {
    let function = &module.functions[which];
    for body in &function.blocks {
        for i in body {
            let Operation::Call(f, _) = &i.operation else { continue };
            let Value::Function(_, callee) = module.value(function, *f)? else { continue };
            let name = &module.functions[*callee].name;
            if !name.starts_with("dx.op.") && !name.starts_with("llvm.") {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Copies the code of each called function into the one that calls it.
///
/// The code of a function is a set of blocks that starts at the first one, and the call is a
/// place where the blocks of the caller continue after the callee. The call itself has no place:
/// the value it returns comes from the block in which the callee returns, taken by a phi node.
fn inline_calls(module: &mut Module, main: usize) -> Result<()> {
    inline_called(module, main, &mut Vec::new())
}

fn inline_called(module: &mut Module, which: usize, stack: &mut Vec<usize>) -> Result<()> {
    if stack.contains(&which) {
        return Err("recursive functions are not supported".into());
    }
    stack.push(which);
    loop {
        let mut found = None;
        {
            let function = &module.functions[which];
            'search: for (at, body) in function.blocks.iter().enumerate() {
                for (n, i) in body.iter().enumerate() {
                    let Operation::Call(f, arguments) = &i.operation else { continue };
                    let Value::Function(_, callee) = module.value(function, *f)? else { continue };
                    let name = &module.functions[*callee].name;
                    if name.starts_with("dx.op.") || name.starts_with("llvm.") { continue; }
                    found = Some((at, n, *callee, i.result, arguments.clone()));
                    break 'search;
                }
            }
        }
        let Some((block, at, callee, result, arguments)) = found else { break };
        inline_called(module, callee, stack)?;

        let code = module.functions[callee].clone();
        if code.blocks.is_empty() {
            stack.pop();
            return Err(format!("the function {} has no code", code.name));
        }
        let count = match &module.types[code.ty] {
            Type::Function(_, parameters) => parameters.len(),
            _ => {
                stack.pop();
                return Err("a function without a type is called".into());
            }
        };
        if count != arguments.len() {
            stack.pop();
            return Err(format!("the function {} is called with the wrong number of arguments", code.name));
        }
        if code.values.len() < count {
            stack.pop();
            return Err(format!("the function {} is missing its parameters", code.name));
        }
        let base = module.values.len();
        let mut places: HashMap<ValueId, ValueId> = HashMap::new();
        for (i, argument) in arguments.iter().enumerate() {
            places.insert(base + i, *argument);
        }
        let first = module.functions[which].blocks.len();
        {
            let caller = &mut module.functions[which];
            let mut placed = Vec::with_capacity(code.values.len() - count);
            for (i, value) in code.values.iter().enumerate().skip(count) {
                let at = caller.values.len();
                caller.values.push(match value {
                    Value::Local(ty) => Value::Local(*ty),
                    other => other.clone(),
                });
                places.insert(base + i, base + at);
                placed.push((i, at));
            }
            // Constants may name other values of their function.
            for (i, at) in placed {
                if let Value::Constant(ty, constant) = &code.values[i] {
                    caller.values[at] = Value::Constant(*ty, remap_constant(constant, base, &places)?);
                }
            }
            // The code of the callee goes before the rest of the block that calls it.
            let body = &mut caller.blocks[block];
            body.remove(at);
            let suffix = body.split_off(at);
            for code_block in &code.blocks {
                let mut copy = Vec::with_capacity(code_block.len());
                for i in code_block {
                    let operation = remap_operation(&i.operation, base, &places, first)?;
                    let result = match i.result {
                        Some(id) if id < base => Some(id),
                        Some(id) => Some(*places.get(&id).ok_or("a value of a called function has no place")?),
                        None => None,
                    };
                    copy.push(Instruction { result, operation });
                }
                caller.blocks.push(copy);
            }
            let after = caller.blocks.len();
            caller.blocks.push(suffix);
            let join = result.map(|_| after + 1);
            let mut sources = Vec::new();
            for b in first..after {
                if let Some(i) = caller.blocks[b].last_mut() {
                    if let Operation::Return(value) = &i.operation {
                        let value = *value;
                        if result.is_some() {
                            let value = value.ok_or("a function without a value is called for one")?;
                            sources.push((value, b));
                        }
                        i.operation = Operation::Jump(join.unwrap_or(after));
                    }
                }
            }
            caller.blocks[block].push(Instruction { result: None, operation: Operation::Jump(first) });
            if let Some(id) = result {
                caller.blocks.push(vec![
                    Instruction { result: Some(id), operation: Operation::Phi(sources) },
                    Instruction { result: None, operation: Operation::Jump(after) },
                ]);
            }
        }
    }
    stack.pop();
    Ok(())
}

fn remap_constant(constant: &Constant, base: usize, places: &HashMap<ValueId, ValueId>) -> Result<Constant> {
    let value = |id: ValueId| -> Result<ValueId> {
        if id < base { Ok(id) } else { places.get(&id).copied().ok_or_else(|| "a value of a called function has no place".into()) }
    };
    Ok(match constant {
        Constant::List(all) => Constant::List(all.iter().map(|v| value(*v)).collect::<Result<_>>()?),
        Constant::Cast(kind, from) => Constant::Cast(*kind, value(*from)?),
        Constant::Address(path) => Constant::Address(path.iter().map(|v| value(*v)).collect::<Result<_>>()?),
        other => other.clone(),
    })
}

fn remap_operation(operation: &Operation, base: usize, places: &HashMap<ValueId, ValueId>, first: BlockId) -> Result<Operation> {
    let value = |id: ValueId| -> Result<ValueId> {
        if id < base { Ok(id) } else { places.get(&id).copied().ok_or_else(|| "a value of a called function has no place".into()) }
    };
    let block = |id: BlockId| first + id;
    Ok(match operation {
        Operation::Binary(kind, a, b) => Operation::Binary(*kind, value(*a)?, value(*b)?),
        Operation::Cast(kind, a) => Operation::Cast(*kind, value(*a)?),
        Operation::Compare(predicate, a, b) => Operation::Compare(*predicate, value(*a)?, value(*b)?),
        Operation::Select(c, a, b) => Operation::Select(value(*c)?, value(*a)?, value(*b)?),
        Operation::Extract(a, indices) => Operation::Extract(value(*a)?, indices.clone()),
        Operation::ExtractElement(v, i) => Operation::ExtractElement(value(*v)?, value(*i)?),
        Operation::InsertElement(v, e, i) => Operation::InsertElement(value(*v)?, value(*e)?, value(*i)?),
        Operation::Shuffle(a, b, mask) => Operation::Shuffle(value(*a)?, value(*b)?, value(*mask)?),
        Operation::InsertValue => Operation::InsertValue,
        Operation::Phi(all) => Operation::Phi(all.iter().map(|(v, b)| Ok((value(*v)?, block(*b)))).collect::<Result<_>>()?),
        Operation::Allocate(ty) => Operation::Allocate(*ty),
        Operation::Load(a) => Operation::Load(value(*a)?),
        Operation::Store(a, v) => Operation::Store(value(*a)?, value(*v)?),
        Operation::Address(all) => Operation::Address(all.iter().map(|v| value(*v)).collect::<Result<_>>()?),
        Operation::Call(f, args) => {
            Operation::Call(value(*f)?, args.iter().map(|v| value(*v)).collect::<Result<_>>()?)
        }
        Operation::Atomic(op, a, v) => Operation::Atomic(*op, value(*a)?, value(*v)?),
        Operation::Exchange(a, e, n) => Operation::Exchange(value(*a)?, value(*e)?, value(*n)?),
        Operation::Fence => Operation::Fence,
        Operation::Return(v) => Operation::Return(match v {
            Some(v) => Some(value(*v)?),
            None => None,
        }),
        Operation::Jump(b) => Operation::Jump(block(*b)),
        Operation::Branch(c, a, b) => Operation::Branch(value(*c)?, block(*a), block(*b)),
        Operation::Switch(v, default, cases) => Operation::Switch(
            value(*v)?, block(*default),
            cases.iter().map(|(v, b)| Ok((value(*v)?, block(*b)))).collect::<Result<_>>()?,
        ),
        Operation::Unreachable => Operation::Unreachable,
    })
}

/// A module for a shader that calls functions, with the calls written out.
fn with_calls(module: &Arc<Module>, main: usize) -> Result<Arc<Module>> {
    if !calls_functions(module, main)? {
        return Ok(module.clone());
    }
    let mut copy = (**module).clone();
    inline_calls(&mut copy, main)?;
    Ok(Arc::new(copy))
}

impl Shader {
    /// Whether something must be calculated exactly as written.
    pub fn is_exact(&self) -> bool {
        self.module.functions.iter().any(|f| f.is_exact)
    }
    /// Where an output is when the shader writes to memory, and how many numbers it has.
    pub fn place(&self, name: &str, index: u32) -> Option<(u32, u32)> {
        self.signature[1].iter().filter(|p| p.name.eq_ignore_ascii_case(name)).find_map(|p| {
            let row = p.indices.iter().position(|i| *i == index)? as u32;
            Some(((p.register + row) * 4 + p.first_column, p.columns as u32))
        })
    }
}

// --- Writing ---

/// A resource, as an instruction names it.
#[derive(Clone)]
struct Handle {
    place: Place,
    class: Class,
    what: What,
}
#[derive(Clone)]
enum Place {
    /// The register and the space.
    Fixed(u32, u32),
    /// An index in a table that starts with this register and space.
    Table(u32, u32, String),
    /// An index in the whole heap of descriptors.
    Heap(String),
}
/// How the parts of a value are called.
#[derive(Clone)]
enum Written {
    /// A number.
    Plain(String),
    /// A vector with this many components.
    Vector(String, usize),
    /// Vectors of 4 components.
    Vectors(String),
    /// Two numbers.
    Pair(String, String),
    Handle(Handle),
    /// Something in memory, with the type that it has there.
    Memory(String, TypeId),
    /// A `Query` and its `Ray`.
    Query,
}
/// What the shader does with a resource.
#[derive(Clone, Copy, Default)]
struct Use {
    reads: bool,
    writes: bool,
    atomic: bool,
    compares: bool,
    counts: bool,
    /// Atomic functions with 64 bits need a texture.
    wide: bool,
    /// The texture comes out of the table of descriptors and not as an argument, see `MOST_CHANGED`.
    by_table: bool,
}
/// Metal takes no more textures than this as arguments that a shader both reads and writes.
const MOST_CHANGED: usize = 8;
impl Use {
    fn base(&self, base: Base) -> Base {
        if self.wide { Base::Long } else { base }
    }
}
type Key = (Class, u32, u32);

/// Something that jumps can leave.
struct Around {
    /// The block after it, or the first one of a loop.
    block: BlockId,
    is_loop: bool,
    /// A jump goes on to something outside of it.
    crossed: bool,
}
struct Writer<'a> {
    shader: &'a Shader,
    role: Role,
    module: &'a Module,
    function: &'a Function,
    body: String,
    indent: usize,
    written: HashMap<ValueId, Written>,
    uses: BTreeMap<Key, Use>,
    /// From the first pass.
    known: &'a BTreeMap<Key, Use>,
    whats: BTreeMap<Key, What>,
    /// Buffers in the order in which their sizes are passed.
    sizes: Vec<Key>,
    /// The names of the texel buffers whose views may start after the start of their textures.
    leads: BTreeSet<Key>,
    tables: Vec<(Class, Option<(u32, u32)>)>,
    builtins: BTreeMap<&'static str, (&'static str, &'static str)>,
    epilogue: String,
    around: Vec<Around>,
    flow: &'a Flow,
    next: usize,
    /// Whether the outputs of a mesh shader, for vertices and for primitives, need memory that
    /// all threads share.
    shares: [bool; 2],
    /// The type of what an amplification shader hands to mesh shaders.
    payload: Option<TypeId>,
    /// The types of what a shader for ray tracing gets.
    arguments: Vec<TypeId>,
    /// The variables of the module that the shader writes to. Each thread has its own.
    changed: BTreeSet<usize>,
    /// Whether the pages that a texture read or sample touched were all mapped.
    resident: HashMap<ValueId, String>,
    /// The reads and samples whose shader asks for that. For all others it would only cost time.
    asks: BTreeSet<ValueId>,
    /// Whether the shader needs the memory for `LOCK_HELPERS`, and whether all atomic functions with 64 bits use it.
    locks: bool,
    wants_locks: bool,
    /// Atomic functions whose old value nobody knows.
    without_result: Vec<ValueId>,
}

/// How the blocks of a function belong together.
struct Flow {
    /// The place of each block in reverse postorder, if it can be reached.
    order: Vec<Option<usize>>,
    /// The blocks that each block dominates directly.
    children: Vec<Vec<BlockId>>,
    /// More than one way leads there.
    is_merge: Vec<bool>,
    is_loop: Vec<bool>,
    /// For the first block of each loop: where the shader goes on after it. All threads have to leave a loop before
    /// they go on, or they would wait for each other in different rounds of it.
    exits: Vec<Vec<BlockId>>,
    is_exit: Vec<bool>,
}
impl Flow {
    fn new(blocks: &[Vec<Instruction>]) -> Result<Flow> {
        let targets: Vec<Vec<BlockId>> =
            blocks.iter().map(|b| b.last().and_then(|i| i.operation.targets()).unwrap_or_default()).collect();
        let n = blocks.len();
        let mut order = vec![None; n];
        let mut finished = Vec::new();
        let mut seen = vec![false; n];
        let mut stack = vec![(0, 0)];
        seen[0] = true;
        while let Some((block, next)) = stack.pop() {
            match targets[block].get(next) {
                Some(to) => {
                    stack.push((block, next + 1));
                    if !std::mem::replace(&mut seen[*to], true) {
                        stack.push((*to, 0));
                    }
                }
                None => finished.push(block),
            }
        }
        finished.reverse();
        for (at, block) in finished.iter().enumerate() {
            order[*block] = Some(at);
        }
        let mut from: Vec<Vec<BlockId>> = vec![Vec::new(); n];
        for block in &finished {
            for to in &targets[*block] {
                from[*to].push(*block);
            }
        }
        // Dominators, as described by Cooper, Harvey and Kennedy.
        let mut above: Vec<Option<BlockId>> = vec![None; n];
        above[0] = Some(0);
        let place = |b: BlockId| order[b].unwrap();
        let mut changed = true;
        while changed {
            changed = false;
            for block in &finished[1..] {
                let mut new = None;
                for f in from[*block].iter().filter(|f| above[**f].is_some()) {
                    new = Some(match new {
                        None => *f,
                        Some(other) => {
                            let (mut a, mut b): (BlockId, BlockId) = (*f, other);
                            while a != b {
                                while place(a) > place(b) {
                                    a = above[a].unwrap();
                                }
                                while place(b) > place(a) {
                                    b = above[b].unwrap();
                                }
                            }
                            a
                        }
                    });
                }
                if above[*block] != new {
                    above[*block] = new;
                    changed = true;
                }
            }
        }
        let mut children = vec![Vec::new(); n];
        for block in &finished[1..] {
            children[above[*block].unwrap()].push(*block);
        }
        let (mut is_merge, mut is_loop) = (vec![false; n], vec![false; n]);
        for block in &finished {
            let mut forward = 0;
            for f in &from[*block] {
                if place(*f) < place(*block) {
                    forward += 1;
                    continue;
                }
                // The way back must start at a block that is inside of the loop.
                let mut inner = *f;
                while place(inner) > place(*block) {
                    inner = above[inner].unwrap();
                }
                if inner != *block {
                    return Err("jumps into the middle of a loop are not supported".into());
                }
                is_loop[*block] = true;
            }
            is_merge[*block] = forward > 1;
        }
        // The loops from the outside to the inside, with the blocks that lead back to their start.
        let (mut exits, mut is_exit) = (vec![Vec::new(); n], vec![false; n]);
        for first in finished.iter().filter(|b| is_loop[**b]) {
            let mut is_inside = vec![false; n];
            is_inside[*first] = true;
            let mut open: Vec<BlockId> = from[*first].iter().copied().filter(|f| place(*f) >= place(*first)).collect();
            while let Some(block) = open.pop() {
                if !std::mem::replace(&mut is_inside[block], true) {
                    open.extend(&from[block]);
                }
            }
            for block in &finished[1..] {
                if !is_inside[*block] && !is_exit[*block] && is_inside[above[*block].unwrap()] {
                    is_exit[*block] = true;
                    exits[*first].push(*block);
                }
            }
        }
        Ok(Flow { order, children, is_merge, is_loop, exits, is_exit })
    }
}

const LETTERS: [char; 4] = ['x', 'y', 'z', 'w'];

impl Writer<'_> {
    fn line(&mut self, text: &str) {
        let _ = writeln!(self.body, "{:1$}{text}", "", self.indent * 4);
    }
    fn open(&mut self, text: &str) {
        self.line(text);
        self.indent += 1;
    }
    fn close(&mut self, text: &str) {
        self.indent -= 1;
        self.line(text);
    }
    fn temporary(&mut self) -> String {
        self.next += 1;
        format!("n{}", self.next)
    }

    // --- Types and values ---

    fn scalar(&self, ty: TypeId) -> Result<&'static str> {
        Ok(match self.module.types[ty] {
            Type::Int(1) => "bool",
            Type::Int(8) => "uchar",
            Type::Int(16) => "ushort",
            Type::Int(32) => "uint",
            Type::Int(64) => "ulong",
            Type::Float(16) => "half",
            Type::Float(32) => "float",
            // Their bits, see doubles.rs.
            Type::Float(64) => "ulong",
            _ => return Err("a value of this type is not supported".into()),
        })
    }
    fn is_double(&self, id: ValueId) -> bool {
        self.type_of(id).is_ok_and(|ty| self.module.types[ty] == Type::Float(64))
    }
    fn signed(name: &str) -> &'static str {
        match name {
            "uchar" => "char",
            "ushort" => "short",
            "ulong" => "long",
            _ => "int",
        }
    }
    /// The declaration of a variable, which can be an array.
    fn declared(&self, mut ty: TypeId, name: &str) -> Result<String> {
        let mut sizes = String::new();
        while let Type::Array(n, inner) = self.module.types[ty] {
            let _ = write!(sizes, "[{}]", n.max(1));
            ty = inner;
        }
        Ok(match self.module.types[ty] {
            Type::Struct(_) => format!("S{ty} {name}{sizes}"),
            Type::Vector(n, inner) => format!("packed_{}{n} {name}{sizes}", self.scalar(inner)?),
            _ => format!("{} {name}{sizes}", self.scalar(ty)?),
        })
    }
    /// Adds the definition of a structure in memory, after those of the structures inside of it.
    fn define(&self, ty: TypeId, done: &mut BTreeSet<TypeId>, text: &mut String) -> Result {
        match &self.module.types[ty] {
            Type::Array(_, inner) => self.define(*inner, done, text),
            Type::Struct(fields) if !done.contains(&ty) => {
                let mut inside = String::new();
                for (n, field) in fields.iter().enumerate() {
                    self.define(*field, done, text)?;
                    let _ = write!(inside, " {};", self.declared(*field, &format!("f{n}"))?);
                }
                done.insert(ty);
                let _ = writeln!(text, "struct S{ty} {{{inside} }};");
                Ok(())
            }
            _ => Ok(()),
        }
    }
    fn type_of(&self, id: ValueId) -> Result<TypeId> {
        Ok(self.module.value(self.function, id)?.ty())
    }
    fn name_of(&self, id: ValueId) -> Result<&'static str> {
        self.scalar(self.type_of(id)?)
    }
    /// A number that is known before the shader runs.
    fn constant(&self, id: ValueId) -> Option<i64> {
        match self.module.value(self.function, id).ok()? {
            Value::Constant(_, Constant::Int(n)) => Some(*n),
            Value::Constant(_, Constant::Null) => Some(0),
            _ => None,
        }
    }
    fn number(&self, id: ValueId) -> Result<i64> {
        self.constant(id).ok_or_else(|| "a number is not known in advance".into())
    }
    fn is_undefined(&self, id: ValueId) -> bool {
        matches!(self.module.value(self.function, id), Ok(Value::Constant(_, Constant::Undefined)))
    }
    fn literal(&self, ty: TypeId, constant: &Constant) -> Result<String> {
        if matches!((&self.module.types[ty], constant), (Type::Struct(_), Constant::Null | Constant::Undefined)) {
            return Ok("{}".into());
        }
        if matches!(self.module.types[ty], Type::Array(..)) {
            let Type::Array(count, inner) = self.module.types[ty] else { unreachable!() };
            let all = match constant {
                Constant::Null | Constant::Undefined => return Ok("{}".into()),
                Constant::List(all) => all.iter().map(|id| match self.module.values.get(*id) {
                    Some(Value::Constant(ty, c)) => self.literal(*ty, c),
                    _ => Err("a list of unknown things".to_string()),
                }).collect::<Result<Vec<_>>>()?,
                Constant::Data(all) => {
                    let is_float = matches!(self.module.types[inner], Type::Float(_));
                    let one = |v: &u64| if is_float { Constant::Float(*v) } else { Constant::Int(*v as i64) };
                    all.iter().map(|v| self.literal(inner, &one(v))).collect::<Result<Vec<_>>>()?
                }
                _ => return Err("an unknown constant".into()),
            };
            debug_assert_eq!(all.len(), count as usize);
            return Ok(format!("{{{}}}", all.join(", ")));
        }
        if let Type::Vector(n, inner) = self.module.types[ty] {
            let name = self.scalar(inner)?;
            let parts = match constant {
                Constant::Null | Constant::Undefined => return Ok(format!("{name}{n}(0)")),
                Constant::List(all) => all.iter().map(|id| match self.module.value(self.function, *id)? {
                    Value::Constant(ty, c) => self.literal(*ty, c),
                    _ => Err("a list of unknown things".to_string()),
                }).collect::<Result<Vec<_>>>()?,
                Constant::Data(all) => {
                    let is_float = matches!(self.module.types[inner], Type::Float(_));
                    let one = |v: &u64| if is_float { Constant::Float(*v) } else { Constant::Int(*v as i64) };
                    all.iter().map(|v| self.literal(inner, &one(v))).collect::<Result<Vec<_>>>()?
                }
                _ => return Err("an unknown constant".into()),
            };
            return Ok(format!("{name}{n}({})", parts.join(", ")));
        }
        let name = self.scalar(ty)?;
        Ok(match (constant, name) {
            (Constant::Null | Constant::Undefined, "bool") => "false".into(),
            (Constant::Null | Constant::Undefined, _) => format!("{name}(0)"),
            (Constant::Int(n), "bool") => (*n & 1 != 0).to_string(),
            (Constant::Int(n), "uint") => format!("{}u", *n as u32),
            (Constant::Int(n), "ulong") => format!("{}ul", *n as u64),
            (Constant::Int(n), "ushort") => format!("ushort({})", *n as u16),
            (Constant::Int(n), _) => format!("{name}({})", *n as u8),
            (Constant::Float(bits), "ulong") => format!("{bits:#x}ul"),
            (Constant::Float(bits), "half") => format!("as_type<half>(ushort({}))", *bits as u16),
            (Constant::Float(bits), _) => {
                let v = f32::from_bits(*bits as u32);
                if v.is_finite() { format!("({v:?}f)") } else { format!("as_type<float>({:#x}u)", *bits as u32) }
            }
            _ => return Err("an unknown constant".into()),
        })
    }
    fn plain(&self, id: ValueId) -> Result<String> {
        if let Some(written) = self.written.get(&id) {
            return match written {
                Written::Plain(text) => Ok(text.clone()),
                _ => Err("a value with several parts is used as a number".into()),
            };
        }
        match self.module.value(self.function, id)? {
            Value::Constant(ty, c) => self.literal(*ty, c),
            _ => Err("a value is used before it is calculated".into()),
        }
    }
    /// The number of elements and their type, if this is a vector.
    fn vector_type(&self, ty: TypeId) -> Result<Option<(usize, &'static str)>> {
        match self.module.types[ty] {
            Type::Vector(n, inner) if (2..=4).contains(&n) => Ok(Some((n as usize, self.scalar(inner)?))),
            Type::Vector(..) => Err("long vectors are not supported".into()),
            _ => Ok(None),
        }
    }
    fn vector(&self, id: ValueId) -> Result<String> {
        match self.written.get(&id) {
            Some(Written::Vector(name, _)) => Ok(name.clone()),
            Some(_) => Err("something else is used as a vector".into()),
            None => match self.module.value(self.function, id)? {
                Value::Constant(ty, c) => self.literal(*ty, c),
                _ => Err("a vector is used before it is calculated".into()),
            },
        }
    }
    /// Gives a vector that is a value of its own a name.
    fn set_whole(&mut self, id: ValueId, value: &str) -> Result {
        let (n, ty) = self.vector_type(self.type_of(id)?)?.ok_or("a vector was expected")?;
        self.line(&format!("{ty}{n} v{id} = {value};"));
        self.written.insert(id, Written::Vector(format!("v{id}"), n));
        Ok(())
    }
    /// The resource that a variable of a library stands for, or one of an array of them.
    fn named_resource(&self, id: ValueId) -> Result<Option<Handle>> {
        if let Some(Written::Handle(handle)) = self.written.get(&id) {
            return Ok(Some(handle.clone()));
        }
        match self.module.value(self.function, id)? {
            Value::Variable(..) => self.chosen_resource(&[id]),
            Value::Constant(_, Constant::Address(path)) => self.chosen_resource(path),
            _ => Ok(None),
        }
    }
    fn chosen_resource(&self, path: &[ValueId]) -> Result<Option<Handle>> {
        let Value::Variable(_, variable) = self.module.value(self.function, path[0])? else { return Ok(None) };
        let Some(r) = self.shader.ranges.iter().find(|r| r.variable == Some(*variable)) else { return Ok(None) };
        // The first index is always 0, and there is one more for each dimension of the array.
        let place = match path.get(2..).unwrap_or(&[]) {
            [] => Place::Fixed(r.lower, r.space),
            [index] => match self.constant(*index) {
                Some(n) => Place::Fixed(r.lower + n as u32, r.space),
                None => Place::Table(r.lower, r.space, self.plain(*index)?),
            },
            _ => return Err("arrays of arrays of resources are not supported".into()),
        };
        Ok(Some(Handle { place, class: r.class, what: r.what }))
    }
    fn as_signed(&self, id: ValueId) -> Result<String> {
        Ok(format!("{}({})", Self::signed(self.name_of(id)?), self.plain(id)?))
    }
    /// What an address points to, and its type there.
    fn memory(&self, id: ValueId) -> Result<(String, TypeId)> {
        if let Some(Written::Memory(text, ty)) = self.written.get(&id) {
            return Ok((text.clone(), *ty));
        }
        match self.module.value(self.function, id)? {
            Value::Variable(_, i) => Ok((format!("g{i}"), self.module.variables[*i].ty)),
            Value::Constant(_, Constant::Address(path)) => self.inside(path),
            Value::Constant(_, Constant::Cast(Cast::Bits | Cast::AddressSpace, from)) => self.memory(*from),
            _ => Err("an address that is calculated in an unknown way".into()),
        }
    }
    fn inside(&self, path: &[ValueId]) -> Result<(String, TypeId)> {
        let [base, first, rest @ ..] = path else { return Err("an address without a place".into()) };
        let (mut text, mut ty) = self.memory(*base)?;
        if self.constant(*first) != Some(0) {
            return Err("calculating with addresses is not supported".into());
        }
        for i in rest {
            ty = match &self.module.types[ty] {
                Type::Array(_, inner) | Type::Vector(_, inner) => {
                    let _ = write!(text, "[{}]", self.plain(*i)?);
                    *inner
                }
                Type::Struct(fields) => {
                    let n = self.number(*i)? as usize;
                    let _ = write!(text, ".f{n}");
                    *fields.get(n).ok_or("an unknown part of a structure")?
                }
                _ => return Err("an address of something without parts".into()),
            };
        }
        Ok((text, ty))
    }
    fn convert(to: &str, from: &str, text: &str) -> String {
        if to == from { text.into() } else { format!("as_type<{to}>({text})") }
    }
    /// Gives the result of an instruction a name.
    fn set(&mut self, id: ValueId, value: &str) -> Result {
        let ty = self.name_of(id)?;
        self.line(&format!("{ty} v{id} = {value};"));
        self.written.insert(id, Written::Plain(format!("v{id}")));
        Ok(())
    }
    /// The type of the first part of a result.
    fn part_name(&self, id: ValueId) -> Result<&'static str> {
        match &self.module.types[self.type_of(id)?] {
            Type::Struct(all) => self.scalar(*all.first().ok_or("an empty result")?),
            _ => Err("a result has no parts".into()),
        }
    }
    fn set_vector(&mut self, id: ValueId, n: usize, value: &str) -> Result {
        let ty = self.part_name(id)?;
        self.line(&format!("{ty}{n} v{id} = {ty}{n}({value});"));
        self.written.insert(id, Written::Vector(format!("v{id}"), n));
        Ok(())
    }
    /// Reads a texture and remembers whether every page that it touched was mapped.
    fn sparse_access(&mut self, id: ValueId, ty: &str, call: &str) -> String {
        let name = self.temporary();
        self.line(&format!("sparse_color<{ty}> {name} = {call};"));
        let resident = self.temporary();
        self.line(&format!("uint {resident} = uint({name}.resident());"));
        self.resident.insert(id, resident);
        format!("{name}.value()")
    }
    fn set_pair(&mut self, id: ValueId, first: &str, second: &str) -> Result {
        let Type::Struct(all) = &self.module.types[self.type_of(id)?] else { return Err("a result has no parts".into()) };
        let [a, b] = all[..] else { return Err("a result has a wrong number of parts".into()) };
        let text = format!("{} v{id}a = {first}; {} v{id}b = {second};", self.scalar(a)?, self.scalar(b)?);
        self.line(&text);
        self.written.insert(id, Written::Pair(format!("v{id}a"), format!("v{id}b")));
        Ok(())
    }

    // --- Jumps ---

    /// A block with everything that it dominates.
    fn tree(&mut self, block: BlockId) -> Result {
        let flow = self.flow;
        if !flow.is_loop[block] {
            return self.block(block);
        }
        let start = self.body.len();
        self.declare_choices(&flow.exits[block])?;
        self.enclose(&flow.exits[block]);
        self.open("while (true) {");
        self.around.push(Around { block, is_loop: true, crossed: false });
        self.block(block)?;
        self.leave("}");
        let mut end = None;
        for next in &flow.exits[block] {
            self.leave("} while (false);");
            end.get_or_insert(self.body.len());
            self.tree(*next)?;
        }
        if let Some(end) = end {
            declare_before(&mut self.body, start, end);
        }
        Ok(())
    }
    /// Opens something for each of these blocks that a jump there leaves. They follow in this order.
    fn enclose(&mut self, next: &[BlockId]) {
        for next in next.iter().rev() {
            self.open("do {");
            self.around.push(Around { block: *next, is_loop: false, crossed: false });
        }
    }
    /// Declares the values of blocks that depend on the way there. The jumps set them.
    fn declare_choices(&mut self, blocks: &[BlockId]) -> Result {
        let function = self.function;
        for i in blocks.iter().flat_map(|b| &function.blocks[*b]) {
            if let (Operation::Phi(_), Some(id)) = (&i.operation, i.result) {
                let ty = self.name_of(id)?;
                self.line(&format!("{ty} v{id};"));
                self.written.insert(id, Written::Plain(format!("v{id}")));
            }
        }
        Ok(())
    }
    /// The end of something that jumps can leave.
    fn leave(&mut self, text: &str) {
        self.close(text);
        if self.around.pop().unwrap().crossed && !self.around.is_empty() {
            let again = if self.around.last().unwrap().is_loop {
                "if (leave == 0u && again) { again = false; continue; } "
            } else {
                ""
            };
            self.line(&format!("if (leave != 0u) {{ leave--; {again}break; }}"));
        }
    }
    fn block(&mut self, block: BlockId) -> Result {
        let (function, flow) = (self.function, self.flow);
        let (end, code) = function.blocks[block].split_last().ok_or("an empty block")?;
        for i in code {
            self.instruction(i)?;
        }
        let inside: Vec<BlockId> = flow.children[block].iter().copied().filter(|c| !flow.is_exit[*c]).collect();
        self.declare_choices(&inside)?;
        let mut after: Vec<BlockId> = inside.into_iter().filter(|c| flow.is_merge[*c]).collect();
        after.sort_by_key(|c| flow.order[*c]);
        self.enclose(&after);
        self.end(block, &end.operation)?;
        for next in &after {
            self.leave("} while (false);");
            self.tree(*next)?;
        }
        Ok(())
    }
    fn end(&mut self, block: BlockId, operation: &Operation) -> Result {
        match operation {
            Operation::Return(None) | Operation::Unreachable => {
                let text = self.epilogue.clone();
                self.line(&text);
            }
            Operation::Jump(to) => self.jump(block, *to)?,
            Operation::Branch(condition, yes, no) => {
                let condition = self.plain(*condition)?;
                self.open(&format!("if ({condition}) {{"));
                self.jump(block, *yes)?;
                self.close("} else {");
                self.indent += 1;
                self.jump(block, *no)?;
                self.close("}");
            }
            Operation::Switch(value, default, cases) => {
                // Not a `switch`, since `break` has another meaning here.
                let value = self.plain(*value)?;
                let mut targets: Vec<(BlockId, Vec<String>)> = Vec::new();
                for (case, to) in cases {
                    let text = format!("{value} == {}", self.plain(*case)?);
                    match targets.iter_mut().find(|t| t.0 == *to) {
                        Some(t) => t.1.push(text),
                        None => targets.push((*to, vec![text])),
                    }
                }
                targets.retain(|t| t.0 != *default);
                for (n, (to, conditions)) in targets.iter().enumerate() {
                    if n == 0 {
                        self.line(&format!("if ({}) {{", conditions.join(" || ")));
                    } else {
                        self.line(&format!("}} else if ({}) {{", conditions.join(" || ")));
                    }
                    self.indent += 1;
                    self.jump(block, *to)?;
                    self.indent -= 1;
                }
                self.open(if targets.is_empty() { "{" } else { "} else {" });
                self.jump(block, *default)?;
                self.close("}");
            }
            _ => return Err("a block without an end".into()),
        }
        Ok(())
    }
    fn jump(&mut self, from: BlockId, to: BlockId) -> Result {
        // All values are read before any is written.
        let mut new = Vec::new();
        for i in &self.function.blocks[to] {
            if let (Operation::Phi(sources), Some(id)) = (&i.operation, i.result) {
                let source = sources.iter().find(|s| s.1 == from).ok_or("a value is missing on the way to a block")?.0;
                if !self.is_undefined(source) {
                    new.push((id, self.plain(source)?, self.name_of(id)?));
                }
            }
        }
        let names: BTreeSet<String> = new.iter().map(|n| format!("v{}", n.0)).collect();
        if new.len() > 1 && new.iter().any(|n| names.contains(&n.1)) {
            for n in &mut new {
                let name = self.temporary();
                self.line(&format!("{} {name} = {};", n.2, n.1));
                n.1 = name;
            }
        }
        for (id, value, _) in new {
            self.line(&format!("v{id} = {value};"));
        }

        let flow = self.flow;
        let is_back = flow.order[to] <= flow.order[from];
        if !is_back && !flow.is_merge[to] && !flow.is_exit[to] {
            return self.tree(to);
        }
        let depth = self.around.iter().rev().position(|a| a.block == to && a.is_loop == is_back)
            .ok_or("a jump that cannot be expressed")?;
        if depth == 0 {
            self.line(if is_back { "continue;" } else { "break;" });
            return Ok(());
        }
        for a in self.around.iter_mut().rev().take(depth) {
            a.crossed = true;
        }
        self.line(&format!("leave = {depth}u;{} break;", if is_back { " again = true;" } else { "" }));
        Ok(())
    }

    // --- Instructions ---

    fn instruction(&mut self, i: &Instruction) -> Result {
        let id = i.result.unwrap_or(usize::MAX);
        match &i.operation {
            Operation::Phi(_) | Operation::Fence => Ok(()),
            Operation::Binary(op, a, b) if self.is_double(id) => {
                let name = match op {
                    Binary::Add => "add",
                    Binary::Subtract => "sub",
                    Binary::Multiply => "mul",
                    Binary::Divide => "div",
                    _ => return Err("the remainder of numbers of type double is not supported".into()),
                };
                self.set(id, &format!("f64_{name}({}, {})", self.plain(*a)?, self.plain(*b)?))
            }
            Operation::Binary(op, a, b) => {
                let ty = self.name_of(id)?;
                let (x, y) = (self.plain(*a)?, self.plain(*b)?);
                let is_float = matches!(ty, "float" | "half");
                let signed = Self::signed(ty);
                let with = |operator: &str| format!("{ty}({x} {operator} {y})");
                let value = match op {
                    Binary::Add => with("+"),
                    Binary::Subtract => with("-"),
                    Binary::Multiply => with("*"),
                    // Dividing by zero gives all ones.
                    Binary::UnsignedDivide => format!("({y} == 0 ? {ty}(~0ul) : {ty}({x} / {y}))"),
                    Binary::UnsignedRemainder => format!("({y} == 0 ? {ty}(~0ul) : {ty}({x} % {y}))"),
                    Binary::Divide if is_float => with("/"),
                    Binary::Remainder if is_float => format!("fmod({x}, {y})"),
                    Binary::Divide => format!("({y} == 0 ? {ty}(~0ul) : {ty}({signed}({x}) / {signed}({y})))"),
                    Binary::Remainder => format!("({y} == 0 ? {ty}(~0ul) : {ty}({signed}({x}) % {signed}({y})))"),
                    Binary::ShiftLeft => with("<<"),
                    Binary::ShiftRight => with(">>"),
                    Binary::ShiftRightSigned => format!("{ty}({signed}({x}) >> {y})"),
                    Binary::And => with("&"),
                    Binary::Or => with("|"),
                    Binary::Xor => with("^"),
                };
                self.set(id, &value)
            }
            Operation::Compare(predicate, a, b) if self.is_double(*a) => {
                let (x, y) = (self.plain(*a)?, self.plain(*b)?);
                // The lowest bits say whether equal, greater and smaller ones are meant, and the next whether other ones are.
                let (known, other) = (predicate & 7, predicate & 8 != 0);
                let value = match known {
                    0 => "false".into(),
                    1 => format!("f64_eq({x}, {y})"),
                    2 => format!("f64_lt({y}, {x})"),
                    3 => format!("f64_le({y}, {x})"),
                    4 => format!("f64_lt({x}, {y})"),
                    5 => format!("f64_le({x}, {y})"),
                    6 => format!("(f64_lt({x}, {y}) || f64_lt({y}, {x}))"),
                    _ => format!("!f64_unordered({x}, {y})"),
                };
                self.set(id, &if other { format!("({value} || f64_unordered({x}, {y}))") } else { value })
            }
            Operation::Compare(predicate, a, b) => {
                let (x, y) = (self.plain(*a)?, self.plain(*b)?);
                let operator = |n: u32| ["==", ">", ">=", "<", "<="][n as usize];
                let value = match predicate {
                    0 => "false".into(),
                    1..=5 => format!("{x} {} {y}", operator(predicate - 1)),
                    6 => format!("({x} < {y} || {x} > {y})"),
                    7 => format!("(!isnan({x}) && !isnan({y}))"),
                    8 => format!("(isnan({x}) || isnan({y}))"),
                    9 => format!("!({x} < {y} || {x} > {y})"),
                    // True also if one of them is not a number, so the opposite is asked.
                    10 => format!("!({x} <= {y})"),
                    11 => format!("!({x} < {y})"),
                    12 => format!("!({x} >= {y})"),
                    13 => format!("!({x} > {y})"),
                    14 => format!("{x} != {y}"),
                    15 => "true".into(),
                    32 => format!("{x} == {y}"),
                    33 => format!("{x} != {y}"),
                    34..=37 => format!("{x} {} {y}", operator(predicate - 33)),
                    38..=41 => format!("{} {} {}", self.as_signed(*a)?, operator(predicate - 37), self.as_signed(*b)?),
                    other => return Err(format!("unknown comparison {other}")),
                };
                self.set(id, &value)
            }
            Operation::Select(condition, yes, no) => {
                let value = format!("{} ? {} : {}", self.plain(*condition)?, self.plain(*yes)?, self.plain(*no)?);
                self.set(id, &value)
            }
            Operation::Cast(Cast::Bits | Cast::AddressSpace, from) if self.memory(*from).is_ok() => {
                let (text, ty) = self.memory(*from)?;
                self.written.insert(id, Written::Memory(text, ty));
                Ok(())
            }
            Operation::Cast(kind, from) => {
                let (to, source, x) = (self.name_of(id)?, self.name_of(*from)?, self.plain(*from)?);
                let signed = Self::signed(to);
                let value = match kind {
                    Cast::UnsignedToFloat if self.is_double(id) => format!("f64_from_ulong(ulong({x}))"),
                    Cast::SignedToFloat if self.is_double(id) && source == "bool" => format!("({x} ? 0xbff0000000000000ul : 0ul)"),
                    Cast::SignedToFloat if self.is_double(id) => format!("f64_from_long(long({}))", self.as_signed(*from)?),
                    Cast::FloatExtend if self.is_double(id) => format!("f64_from_float(float({x}))"),
                    Cast::FloatTruncate if self.is_double(*from) => format!("{to}(f64_to_float({x}))"),
                    Cast::FloatToUnsigned if self.is_double(*from) && to == "ulong" => format!("f64_to_ulong({x})"),
                    Cast::FloatToSigned if self.is_double(*from) && to == "ulong" => format!("ulong(f64_to_long({x}))"),
                    Cast::FloatToUnsigned if self.is_double(*from) => format!("{to}(f64_to_uint({x}))"),
                    Cast::FloatToSigned if self.is_double(*from) => format!("{to}(f64_to_int({x}))"),
                    Cast::Truncate if to == "bool" => format!("bool({x} & 1)"),
                    Cast::Truncate | Cast::ZeroExtend | Cast::UnsignedToFloat | Cast::FloatTruncate | Cast::FloatExtend => {
                        format!("{to}({x})")
                    }
                    Cast::SignExtend if source == "bool" => format!("({x} ? {to}(~0ul) : {to}(0))"),
                    Cast::SignExtend => format!("{to}({signed}({}))", self.as_signed(*from)?),
                    Cast::SignedToFloat if source == "bool" => format!("({x} ? {to}(-1) : {to}(0))"),
                    Cast::SignedToFloat => format!("{to}({})", self.as_signed(*from)?),
                    Cast::FloatToUnsigned if to == "ulong" => format!("ulong({x})"),
                    Cast::FloatToSigned if to == "ulong" => format!("ulong(long({x}))"),
                    Cast::FloatToUnsigned => format!("{to}(to_uint(float({x})))"),
                    Cast::FloatToSigned => format!("{to}(to_int(float({x})))"),
                    Cast::Bits => Self::convert(to, source, &x),
                    _ => return Err("addresses as numbers are not supported".into()),
                };
                self.set(id, &value)
            }
            Operation::Extract(from, path) => {
                let [n] = path[..] else { return Err("nested parts are not supported".into()) };
                let n = n as usize;
                let text = match self.written.get(from) {
                    Some(Written::Vector(name, count)) if n < *count => format!("{name}.{}", LETTERS[n]),
                    // Whether all of the texture is in memory.
                    Some(Written::Vector(..)) => self.resident.get(from).cloned().unwrap_or_else(|| "1u".into()),
                    Some(Written::Vectors(name)) => format!("{name}[{}].{}", n / 4, LETTERS[n % 4]),
                    Some(Written::Pair(a, b)) => if n == 0 { a.clone() } else { b.clone() },
                    _ => return Err("a part of an unknown value".into()),
                };
                self.written.insert(id, Written::Plain(text));
                Ok(())
            }
            Operation::Allocate(ty) => {
                let text = self.declared(*ty, &format!("m{id}"))?;
                self.line(&format!("{text} = {{}};"));
                self.written.insert(id, Written::Memory(format!("m{id}"), *ty));
                Ok(())
            }
            Operation::Address(path) => {
                if let Some(handle) = self.chosen_resource(path)? {
                    self.written.insert(id, Written::Handle(handle));
                    return Ok(());
                }
                let (text, ty) = self.inside(path)?;
                self.written.insert(id, Written::Memory(text, ty));
                Ok(())
            }
            Operation::Load(from) => {
                if let Some(handle) = self.named_resource(*from)? {
                    self.written.insert(id, Written::Handle(handle));
                    return Ok(());
                }
                let (text, ty) = self.memory(*from)?;
                if let Some((n, name)) = self.vector_type(self.type_of(id)?)? {
                    let (count, inner) = self.vector_type(ty)?.ok_or("something else is loaded as a vector")?;
                    let value = Self::convert(&format!("{name}{n}"), &format!("{inner}{count}"), &format!("{inner}{count}({text})"));
                    return self.set_whole(id, &value);
                }
                let value = Self::convert(self.name_of(id)?, self.scalar(ty)?, &text);
                self.set(id, &value)
            }
            Operation::Store(to, value) => {
                let (text, ty) = self.memory(*to)?;
                if let Some(variable) = text.strip_prefix('g') {
                    let digits = variable.find(|c: char| !c.is_ascii_digit()).unwrap_or(variable.len());
                    self.changed.extend(variable[..digits].parse::<usize>());
                }
                if let Some((n, name)) = self.vector_type(self.type_of(*value)?)? {
                    let (count, inner) = self.vector_type(ty)?.ok_or("a vector is stored as something else")?;
                    let value = Self::convert(&format!("{inner}{count}"), &format!("{name}{n}"), &self.vector(*value)?);
                    self.line(&format!("{text} = {value};"));
                    return Ok(());
                }
                let value = Self::convert(self.scalar(ty)?, self.name_of(*value)?, &self.plain(*value)?);
                self.line(&format!("{text} = {value};"));
                Ok(())
            }
            Operation::Atomic(op, address, value) => {
                const NAMES: [&str; 11] = ["exchange", "add", "sub", "and", "", "or", "xor", "imax", "imin", "umax", "umin"];
                let name = NAMES.get(*op as usize).filter(|n| !n.is_empty()).ok_or("unknown atomic function")?;
                let (text, _) = self.memory(*address)?;
                let is_wide = self.name_of(*value)? == "ulong";
                let value = self.plain(*value)?;
                if is_wide {
                    let old = self.wide_atomic("threadgroup", &text, name, &value, None)?;
                    return self.set(id, &old);
                }
                let old = self.atomic("threadgroup", &text, name, &value, None)?;
                let old = Self::convert(self.name_of(id)?, "uint", &old);
                self.set(id, &old)
            }
            Operation::Exchange(address, expected, new) => {
                let (text, _) = self.memory(*address)?;
                let is_wide = self.name_of(*new)? == "ulong";
                let (expected, new) = (self.plain(*expected)?, self.plain(*new)?);
                if is_wide {
                    let old = self.wide_atomic("threadgroup", &text, "compare", &new, Some(&expected))?;
                    return self.set_pair(id, &old, &format!("{old} == {expected}"));
                }
                let old = self.atomic("threadgroup", &text, "compare", &new, Some(&expected))?;
                self.set_pair(id, &old, &format!("{old} == {expected}"))
            }
            Operation::Call(function, arguments) => {
                let Value::Function(_, f) = self.module.value(self.function, *function)? else {
                    return Err("a call of an unknown function".into());
                };
                let name = &self.module.functions[*f].name;
                if name.starts_with("llvm.") {
                    return Ok(()); // for debuggers, and hints about lifetimes
                }
                if !name.starts_with("dx.op.") {
                    return Err("shaders with functions of their own are not supported".into());
                }
                let (op, rest) = arguments.split_first().ok_or("a call without a number")?;
                self.call(id, self.number(*op)?, rest).map_err(|e| format!("{name}: {e}"))
            }
            Operation::ExtractElement(from, index) => {
                let (vector, index) = (self.vector(*from)?, self.plain(*index)?);
                self.set(id, &format!("{vector}[{index}]"))
            }
            Operation::InsertElement(from, new, index) => {
                let (vector, new, index) = (self.vector(*from)?, self.plain(*new)?, self.plain(*index)?);
                self.set_whole(id, &vector)?;
                self.line(&format!("v{id}[{index}] = {new};"));
                Ok(())
            }
            Operation::Shuffle(a, b, mask) => {
                let (n, ty) = self.vector_type(self.type_of(*a)?)?.ok_or("a vector was expected")?;
                let (first, second) = (self.vector(*a)?, self.vector(*b)?);
                let places: Vec<usize> = match self.module.value(self.function, *mask)? {
                    Value::Constant(_, Constant::Data(all)) => all.iter().map(|v| *v as usize).collect(),
                    Value::Constant(_, Constant::List(all)) => all.iter().map(|v| self.constant(*v).unwrap_or(0) as usize).collect(),
                    Value::Constant(ty, _) => vec![0; self.vector_type(*ty)?.ok_or("a vector was expected")?.0],
                    _ => return Err("an unknown order of a vector".into()),
                };
                let part = |p: &usize| if *p < n { format!("{first}[{p}]") } else { format!("{second}[{}]", p - n) };
                let parts: Vec<String> = places.iter().map(part).collect();
                self.set_whole(id, &format!("{ty}{}({})", parts.len(), parts.join(", ")))
            }
            _ => Err("an instruction is not supported".into()),
        }
    }
    /// An atomic function with 64 bits that needs a lock, see `LOCK_HELPERS`. Returns the old value.
    fn wide_atomic(&mut self, space: &str, place: &str, name: &str, value: &str, expected: Option<&str>) -> Result<String> {
        const NAMES: [&str; 11] = ["add", "sub", "and", "or", "xor", "imin", "imax", "umin", "umax", "exchange", "compare"];
        if self.shader.ray.is_some() {
            return Err("this atomic function with 64 bits is not supported in shaders for ray tracing".into());
        }
        let op = NAMES.iter().position(|n| *n == name).ok_or("unknown atomic function")?;
        self.locks = true;
        let old = self.temporary();
        // Threads that only help their neighbours to compare must not wait for a lock that they cannot take.
        let helps = if self.shader.stage == Stage::Pixel { "simd_is_helper_thread() ? 0ul : " } else { "" };
        self.line(&format!(
            "ulong {old} = {helps}wide_atomic(locks, ({space} atomic_uint*)&{place}, {op}u, {value}, {});", expected.unwrap_or("0ul")
        ));
        Ok(old)
    }
    /// Returns the old value as `uint`.
    fn atomic(&mut self, space: &str, place: &str, name: &str, value: &str, expected: Option<&str>) -> Result<String> {
        let old = self.temporary();
        let signed = name.starts_with('i');
        let ty = if signed { "atomic_int" } else { "atomic_uint" };
        let pointer = format!("({space} {ty}*)&{place}");
        let relaxed = "memory_order_relaxed";
        self.line(&match expected {
            Some(expected) => format!(
                "uint {old} = {expected}; while (!atomic_compare_exchange_weak_explicit({pointer}, &{old}, {value}, \
                 {relaxed}, {relaxed}) && {old} == {expected}) {{}}"
            ),
            None if name == "exchange" => format!("uint {old} = atomic_exchange_explicit({pointer}, {value}, {relaxed});"),
            None => {
                let function = name.strip_prefix(['i', 'u']).unwrap_or(name);
                let value = if signed { format!("int({value})") } else { value.into() };
                format!("uint {old} = uint(atomic_fetch_{function}_explicit({pointer}, {value}, {relaxed}));")
            }
        });
        Ok(old)
    }

    // --- Resources ---

    fn handle(&self, id: ValueId) -> Result<Handle> {
        match self.written.get(&id) {
            Some(Written::Handle(handle)) => Ok(handle.clone()),
            _ => Err("a resource that is chosen in an unknown way".into()),
        }
    }
    fn new_handle(&mut self, id: ValueId, range: usize, index: ValueId) -> Result {
        let r = &self.shader.ranges[range];
        let (class, what, space, lower, count) = (r.class, r.what, r.space, r.lower, r.count);
        let place = match self.constant(index) {
            Some(n) => Place::Fixed(n as u32, space),
            None if count == 1 => Place::Fixed(lower, space),
            None => Place::Table(lower, space, format!("({} - {lower}u)", self.plain(index)?)),
        };
        self.written.insert(id, Written::Handle(Handle { place, class, what }));
        Ok(())
    }
    /// The name of a resource in Metal. `ty` is needed if it comes out of a table.
    fn resource(&mut self, h: &Handle, ty: &str, used: Use) -> String {
        let (class, name) = match h.place {
            Place::Fixed(register, space) if self.known.get(&(h.class, register, space)).is_some_and(|u| u.by_table) => {
                ((h.class, Some((register, space))), "0")
            }
            Place::Fixed(register, space) => {
                let key = (h.class, register, space);
                let all = self.uses.entry(key).or_default();
                all.reads |= used.reads;
                all.writes |= used.writes;
                all.atomic |= used.atomic;
                all.compares |= used.compares;
                all.counts |= used.counts;
                all.wide |= used.wide;
                self.whats.insert(key, h.what);
                return fixed_name(key);
            }
            Place::Table(register, space, ref index) => ((h.class, Some((register, space))), index.as_str()),
            Place::Heap(ref index) => ((h.class, None), index.as_str()),
        };
        format!("((constant {}<{ty}>*)h{})[{name}].value", slot_type(ty), self.table(class))
    }
    fn table(&mut self, table: (Class, Option<(u32, u32)>)) -> usize {
        self.tables.iter().position(|t| *t == table).unwrap_or_else(|| {
            self.tables.push(table);
            self.tables.len() - 1
        })
    }
    /// The words of a buffer, and how many there are.
    fn words(&mut self, h: &Handle, used: Use) -> Result<(String, String)> {
        let ty = if h.class == Class::Access { "device uint*" } else { "const device uint*" };
        let is_typed = matches!(h.what, What::Texture(..));
        let name = self.resource(h, ty, Use { atomic: is_typed, ..used });
        if let Place::Fixed(register, space) = h.place {
            let key = (h.class, register, space);
            let n = self.sizes.iter().position(|k| *k == key).unwrap_or_else(|| {
                self.sizes.push(key);
                self.sizes.len() - 1
            });
            return Ok((name, format!("sizes[{n}]")));
        }
        let slot = name.strip_suffix(".value").unwrap();
        Ok((if is_typed { format!("{slot}.other") } else { name.clone() }, format!("uint({slot}.size)")))
    }
    fn is_words(&self, h: &Handle) -> bool {
        let Place::Fixed(register, space) = h.place else { return false };
        matches!(h.what, What::Texture(Shape::Buffer, _))
            && self.known.get(&(h.class, register, space)).is_some_and(|u| u.atomic)
    }
    /// A texture, with its shape, its type, and whether it gives single numbers.
    fn texture(&mut self, h: &Handle, used: Use) -> Result<(String, Shape, Base, bool)> {
        let What::Texture(shape, base) = h.what else { return Err("a buffer is used as a texture".into()) };
        let all = match h.place {
            Place::Fixed(register, space) => self.known.get(&(h.class, register, space)).copied().unwrap_or_default(),
            _ => used,
        };
        let (depth, base) = (all.compares, all.base(base));
        let access = if h.class == Class::Access { Some(Use { reads: true, writes: true, ..used }) } else { None };
        let name = self.resource(h, &texture_type(shape, base, depth, access), used);
        Ok((name, shape, base, depth))
    }
    /// How many texels of a texture for a buffer come before the view.
    fn lead(&mut self, h: &Handle, texture: &str) -> String {
        match (texture.strip_suffix(".value"), &h.place) {
            (None, Place::Fixed(register, space)) => {
                self.leads.insert((h.class, *register, *space));
                format!("{texture}_lead")
            }
            (slot, _) => format!("uint({}.lead)", slot.unwrap_or(texture)),
        }
    }
    /// Where something starts, in units of 2 to the power of `shift` bytes. Raw buffers count
    /// bytes, others elements and bytes in them.
    fn start(&self, h: &Handle, index: ValueId, offset: ValueId, shift: u32) -> Result<String> {
        let bytes = match h.what {
            What::Structured(stride) if self.is_undefined(offset) => format!("{} * {stride}u", self.plain(index)?),
            What::Structured(stride) => format!("{} * {stride}u + {}", self.plain(index)?, self.plain(offset)?),
            What::Raw if self.is_undefined(offset) => self.plain(index)?,
            What::Raw => format!("{} + {}", self.plain(index)?, self.plain(offset)?),
            _ if shift == 2 => return self.plain(index),
            _ => return Err("small numbers in a buffer of texels".into()),
        };
        Ok(format!("({bytes}) >> {shift}"))
    }
    fn load_words(&mut self, id: ValueId, h: &Handle, index: ValueId, offset: ValueId, mask: i64) -> Result {
        let (name, size) = self.words(h, Use { reads: true, ..Use::default() })?;
        let ty = self.part_name(id)?;
        let word = |at: &str, n: usize| format!("({at} + {n}u < {size} ? {name}[{at} + {n}u] : 0u)");
        let at = self.temporary();
        let parts: Vec<String> = if matches!(ty, "half" | "ushort") {
            // Two of them in a word, and the first one can start in its middle.
            let start = self.start(h, index, offset, 1)?;
            self.line(&format!("uint {at} = {start};"));
            (0..4).map(|c| {
                let half = format!("({at} + {c}u)");
                let value = format!("({half} >> 1 < {size} ? {name}[{half} >> 1] >> (({half} & 1u) * 16u) : 0u)");
                Self::convert(ty, "ushort", &format!("ushort({value})"))
            }).collect()
        } else {
            let start = self.start(h, index, offset, 2)?;
            self.line(&format!("uint {at} = {start};"));
            let one = |c: usize| match ty {
                "ulong" => format!("as_type<ulong>(uint2({}, {}))", word(&at, c * 2), word(&at, c * 2 + 1)),
                _ => Self::convert(ty, "uint", &word(&at, c)),
            };
            (0..4).map(one).collect()
        };
        let zero = format!("{ty}(0)");
        let parts: Vec<&str> = parts.iter().enumerate().map(|(c, p)| if mask >> c & 1 != 0 { &p[..] } else { &zero }).collect();
        self.set_vector(id, 4, &parts.join(", "))
    }
    fn store_words(&mut self, h: &Handle, a: &[ValueId]) -> Result {
        let [index, offset, values @ .., mask] = a else { return Err("too few arguments".into()) };
        let mask = self.number(*mask)?;
        let (name, size) = self.words(h, Use { writes: true, ..Use::default() })?;
        let at = self.temporary();
        let ty = self.name_of(values[0])?;
        let start = self.start(h, *index, *offset, if matches!(ty, "half" | "ushort") { 1 } else { 2 })?;
        self.line(&format!("uint {at} = {start};"));
        for (c, value) in values.iter().enumerate().take(4).filter(|(c, _)| mask >> c & 1 != 0) {
            let value = self.plain(*value)?;
            let text = match ty {
                "half" | "ushort" => format!(
                    "if (({at} + {c}u) >> 1 < {size}) ((device {ty}*){name})[{at} + {c}u] = {value};"
                ),
                "ulong" => format!(
                    "if ({at} + {}u < {size}) {{ {name}[{at} + {}u] = uint({value}); {name}[{at} + {}u] = uint({value} >> 32); }}",
                    c * 2 + 1, c * 2, c * 2 + 1
                ),
                _ => format!("if ({at} + {c}u < {size}) {name}[{at} + {c}u] = {};", Self::convert("uint", ty, &value)),
            };
            self.line(&text);
        }
        Ok(())
    }
    /// The position of a texel.
    fn texel(&self, shape: Shape, at: &[ValueId], offset: &[ValueId]) -> Result<String> {
        let n = shape.dimensions();
        let part = |c: usize| -> Result<String> {
            let text = self.plain(*at.get(c).ok_or("too few coordinates")?)?;
            Ok(match offset.get(c) {
                Some(o) if !self.is_undefined(*o) && self.constant(*o) != Some(0) => format!("{text} + {}", self.plain(*o)?),
                _ => text,
            })
        };
        let mut parts = (0..n).map(part).collect::<Result<Vec<_>>>()?;
        if shape == Shape::Buffer {
            return Ok(format!("uint({})", parts[0]));
        }
        if n == 1 {
            parts.push("0u".into());
        }
        let mut text = format!("uint{}({})", parts.len(), parts.join(", "));
        if shape.is_array() {
            let _ = write!(text, ", {}", self.plain(at[n])?);
        }
        Ok(text)
    }
    /// The position for sampling, and the offset, which is empty if there is none.
    fn position(&self, shape: Shape, at: &[ValueId], offset: &[ValueId]) -> Result<(String, String)> {
        let n = shape.dimensions();
        let mut parts = at[..n].iter().map(|c| self.plain(*c)).collect::<Result<Vec<_>>>()?;
        if n == 1 {
            parts.push("0.5".into());
        }
        let mut position = format!("float{}({})", parts.len(), parts.join(", "));
        if shape.is_array() {
            let _ = write!(position, ", uint(max(rint({}), 0.0))", self.plain(at[n])?);
        }
        let is_used = |o: &ValueId| !self.is_undefined(*o) && self.constant(*o) != Some(0);
        if matches!(shape, Shape::Cube | Shape::CubeArray) || !offset.iter().take(n).any(is_used) {
            return Ok((position, String::new()));
        }
        let mut parts = offset[..n].iter().map(|o| Ok(format!("int({})", self.plain(*o)?))).collect::<Result<Vec<_>>>()?;
        if n == 1 {
            parts.push("0".into());
        }
        Ok((position, format!(", int{}({})", parts.len(), parts.join(", "))))
    }
    fn sample(&mut self, id: ValueId, op: i64, a: &[ValueId]) -> Result {
        let [srv, sampler, rest @ ..] = a else { return Err("too few arguments".into()) };
        let (srv, sampler) = (self.handle(*srv)?, self.handle(*sampler)?);
        let compares = matches!(op, 64 | 65 | 74 | 224);
        let (t, shape, base, depth) = self.texture(&srv, Use { reads: true, compares, ..Use::default() })?;
        let s = self.resource(&sampler, "sampler", Use::default());
        let gathers = matches!(op, 73 | 74);
        let offsets = if gathers { 2 } else { 3 };
        let (position, offset) = self.position(shape, &rest[..4], &rest[4..4 + offsets])?;
        let extra = &rest[4 + offsets..];
        let number = |w: &Self, n: usize| w.plain(*extra.get(n).ok_or("too few arguments")?);
        let value = match op {
            73 | 74 => {
                let component = LETTERS[(self.number(extra[0])? & 3) as usize];
                if compares {
                    format!("{t}.gather_compare({s}, {position}, {}{offset})", number(self, 1)?)
                } else if depth {
                    format!("{t}.gather({s}, {position}{offset})")
                } else {
                    let offset = match shape {
                        Shape::Cube | Shape::CubeArray => String::new(),
                        _ if offset.is_empty() => ", int2(0)".into(),
                        _ => offset,
                    };
                    format!("{t}.gather({s}, {position}{offset}, component::{component})")
                }
            }
            _ => {
                let how = match op {
                    61 => format!(", bias({})", number(self, 0)?),
                    62 => format!(", level({})", number(self, 0)?),
                    63 => {
                        let gradient = |first: usize| -> Result<String> {
                            let n = shape.dimensions();
                            let mut parts = (first..first + n).map(|n| number(self, n)).collect::<Result<Vec<_>>>()?;
                            if n == 1 {
                                parts.push("0".into());
                            }
                            Ok(format!("float{}({})", parts.len(), parts.join(", ")))
                        };
                        let name = match shape {
                            Shape::D3 => "gradient3d",
                            Shape::Cube | Shape::CubeArray => "gradientcube",
                            _ => "gradient2d",
                        };
                        format!(", {name}({}, {})", gradient(0)?, gradient(3)?)
                    }
                    65 => ", level(0)".into(),
                    224 => format!(", level({})", number(self, 1)?),
                    _ => String::new(),
                };
                // The least level that may be used.
                let clamp = match op {
                    60 => extra.first(),
                    61 | 64 => extra.get(1),
                    63 => extra.get(6),
                    _ => None,
                };
                let how = match clamp.filter(|c| !self.is_undefined(**c)) {
                    Some(c) if op != 64 => format!("{how}, min_lod_clamp({})", self.plain(*c)?),
                    _ => how,
                };
                if compares {
                    format!("{t}.sample_compare({s}, {position}, {}{how}{offset})", number(self, 0)?)
                } else {
                    format!("{t}.sample({s}, {position}{how}{offset})")
                }
            }
        };
        let value = if shape != Shape::Buffer && base != Base::Long && self.asks.contains(&id) && crate::d3d12::supports_tiles() {
            let method = if gathers {
                if compares { "gather_compare" } else { "gather" }
            } else if compares {
                "sample_compare"
            } else {
                "sample"
            };
            let call = value.replacen(
                &format!("{t}.{method}("), &format!("{t}.sparse_{method}("), 1,
            );
            let ty = if gathers || !depth { format!("{}4", base.name()) } else { base.name().to_string() };
            self.sparse_access(id, &ty, &call)
        } else {
            value
        };
        let value = if depth && !gathers { format!("float4({value}, 0, 0, 1)") } else { value };
        self.set_vector(id, 4, &value)
    }
    fn load(&mut self, id: ValueId, h: &Handle, level: Option<ValueId>, at: &[ValueId], offset: &[ValueId]) -> Result {
        if self.is_words(h) {
            let (name, size) = self.words(h, Use { reads: true, ..Use::default() })?;
            let (place, ty) = (self.plain(at[0])?, self.part_name(id)?);
            let value = Self::convert(ty, "uint", &format!("({place} < {size} ? {name}[{place}] : 0u)"));
            return self.set_vector(id, 4, &format!("{value}, 0, 0, 1"));
        }
        let (t, shape, base, depth) = self.texture(h, Use { reads: true, ..Use::default() })?;
        let place = self.texel(shape, at, offset)?;
        let is_view = h.class == Class::Access;
        let level = level.filter(|l| !is_view && !self.is_undefined(*l)).map(|l| self.plain(l)).transpose()?;
        let read = |name: &str| match &level {
            Some(level) => format!("{t}.{name}({place}, {level})"),
            None => format!("{t}.{name}({place})"),
        };
        let value = if shape == Shape::Buffer {
            let lead = self.lead(h, &t);
            format!("read_texel({t}, {place}, {lead})")
        } else if base != Base::Long && self.asks.contains(&id) && crate::d3d12::supports_tiles() {
            let ty = if depth { base.name().to_string() } else { format!("{}4", base.name()) };
            let call = read("sparse_read");
            self.sparse_access(id, &ty, &call)
        } else {
            read("read")
        };
        let value = match base {
            Base::Long => format!("uint4(as_type<uint2>({value}.x), 0, 1)"),
            _ if depth => format!("float4({value}, 0, 0, 1)"),
            _ => value,
        };
        self.set_vector(id, 4, &value)
    }
    fn store(&mut self, h: &Handle, at: &[ValueId], values: &[ValueId]) -> Result {
        let first = values[0];
        if self.is_words(h) {
            let (name, size) = self.words(h, Use { writes: true, ..Use::default() })?;
            let (place, value) = (self.plain(at[0])?, Self::convert("uint", self.name_of(first)?, &self.plain(first)?));
            self.line(&format!("if ({place} < {size}) {name}[{place}] = {value};"));
            return Ok(());
        }
        let (t, shape, base, _) = self.texture(h, Use { writes: true, ..Use::default() })?;
        let place = self.texel(shape, at, &[])?;
        let parts = values.iter().take(4).map(|v| self.plain(*v)).collect::<Result<Vec<_>>>()?;
        let value = match base {
            Base::Long => format!("as_type<ulong>(uint2({}, {}))", parts[0], parts[1]),
            _ => parts.join(", "),
        };
        let text = if shape == Shape::Buffer {
            let lead = self.lead(h, &t);
            format!("if ({place} < {t}.get_width() - {lead}) {t}.write({}4({value}), {place} + {lead});", base.name())
        } else {
            format!("{t}.write({}4({value}), {place});", base.name())
        };
        self.line(&text);
        Ok(())
    }
    fn size(&mut self, id: ValueId, h: &Handle, level: ValueId) -> Result {
        let What::Texture(shape, _) = h.what else {
            let (_, size) = self.words(h, Use::default())?;
            let count = match h.what {
                What::Structured(stride) => format!("{size} * 4 / {stride}u"),
                _ => format!("{size} * 4"),
            };
            return self.set_vector(id, 4, &format!("{count}, 0, 0, 0"));
        };
        if self.is_words(h) {
            let (_, size) = self.words(h, Use::default())?;
            return self.set_vector(id, 4, &format!("{size}, 0, 0, 0"));
        }
        let (t, ..) = self.texture(h, Use { reads: true, ..Use::default() })?;
        let flat = matches!(shape, Shape::Multi | Shape::MultiArray | Shape::Buffer) || h.class == Class::Access;
        let level = if flat || self.is_undefined(level) { String::new() } else { self.plain(level)? };
        let size = |what: &str| format!("{t}.get_{what}({level})");
        let array = if shape.is_array() { format!("{t}.get_array_size()") } else { "0".into() };
        let [x, y, z] = match shape {
            Shape::Buffer => [format!("texels_in({t}, {})", self.lead(h, &t)), "0".into(), "0".into()],
            Shape::D1 | Shape::D1Array => [size("width"), array, "0".into()],
            Shape::D3 => [size("width"), size("height"), size("depth")],
            _ => [size("width"), size("height"), array],
        };
        let last = match shape {
            Shape::Multi | Shape::MultiArray => format!("{t}.get_num_samples()"),
            Shape::Buffer => "0".into(),
            _ => format!("{t}.get_num_mip_levels()"),
        };
        self.set_vector(id, 4, &format!("{x}, {y}, {z}, {last}"))
    }
    /// An atomic function on a resource. `expected` is there for comparing.
    fn atomic_access(&mut self, id: ValueId, h: &Handle, name: &str, at: &[ValueId], value: ValueId, expected: Option<ValueId>) -> Result {
        if self.name_of(value)? == "ulong" {
            return self.long_atomic_access(id, h, name, at, value, expected);
        }
        let value = self.plain(value)?;
        let expected = expected.map(|e| self.plain(e)).transpose()?;
        let used = Use { reads: true, writes: true, atomic: true, ..Use::default() };
        let result = self.temporary();
        match h.what {
            What::Texture(shape, base) if shape != Shape::Buffer => {
                let (t, ..) = self.texture(h, used)?;
                let place = self.texel(shape, at, &[])?;
                let ty = base.name();
                let text = match &expected {
                    Some(expected) => format!(
                        "{ty}4 {result} = {ty}4({expected}); while (!{t}.atomic_compare_exchange_weak({place}, &{result}, \
                         {ty}4({value})) && {result}.x == {ty}({expected})) {{}}"
                    ),
                    None => {
                        let function = match name.strip_prefix(['i', 'u']).unwrap_or(name) {
                            "exchange" => "atomic_exchange".into(),
                            function => format!("atomic_fetch_{function}"),
                        };
                        format!("{ty}4 {result} = {t}.{function}({place}, {ty}4({value}));")
                    }
                };
                self.line(&text);
                self.set(id, &format!("uint({result}.x)"))
            }
            _ => {
                let (memory, size) = self.words(h, used)?;
                let place = self.temporary();
                let word = self.start(h, at[0], at[1], 2)?;
                self.line(&format!("uint {place} = {word}; uint {result} = 0u;"));
                self.open(&format!("if ({place} < {size}) {{"));
                let old = self.atomic("device", &format!("{memory}[{place}]"), name, &value, expected.as_deref())?;
                self.line(&format!("{result} = {old};"));
                self.close("}");
                self.set(id, &result)
            }
        }
    }

    /// Metal only knows the greater and the lesser one of two numbers with 64 bits, and it does not tell the
    /// old value. If a shader does more with a buffer, all of its functions take a lock.
    fn long_atomic_access(
        &mut self, id: ValueId, h: &Handle, name: &str, at: &[ValueId], value: ValueId, expected: Option<ValueId>,
    ) -> Result {
        let function = match name {
            "umin" => Some("atomic_min"),
            "umax" => Some("atomic_max"),
            _ => None,
        };
        let value = self.plain(value)?;
        let used = Use { reads: true, writes: true, ..Use::default() };
        if let What::Texture(shape, _) = h.what {
            // The result stays without a value, and a shader that uses it is not accepted.
            let function = function.ok_or_else(|| format!("the atomic function \"{name}\" with 64 bits on textures is not supported"))?;
            let (t, ..) = self.texture(h, Use { wide: true, ..used })?;
            let place = self.texel(shape, at, &[])?;
            let text = if shape == Shape::Buffer {
                let lead = self.lead(h, &t);
                format!("if ({place} < {t}.get_width() - {lead}) {t}.{function}({place} + {lead}, ulong4({value}));")
            } else {
                format!("{t}.{function}({place}, ulong4({value}));")
            };
            self.line(&text);
            return Ok(());
        }
        let (memory, size) = self.words(h, used)?;
        let place = self.temporary();
        let word = self.start(h, at[0], at[1], 2)?;
        self.line(&format!("uint {place} = {word};"));
        let Some(function) = function.filter(|_| !self.wants_locks) else {
            let expected = expected.map(|e| self.plain(e)).transpose()?;
            let result = self.temporary();
            self.line(&format!("ulong {result} = 0ul;"));
            self.open(&format!("if ({place} + 1 < {size}) {{"));
            let old = self.wide_atomic("device", &format!("{memory}[{place}]"), name, &value, expected.as_deref())?;
            self.line(&format!("{result} = {old};"));
            self.close("}");
            return self.set(id, &result);
        };
        // Whether something reads the result is known after the whole shader is written.
        self.without_result.push(id);
        self.written.insert(id, Written::Plain(format!("v{id}")));
        self.line(&format!(
            "if ({place} + 1 < {size}) {function}_explicit((device atomic_ulong*)&{memory}[{place}], {value}, memory_order_relaxed);"
        ));
        Ok(())
    }

    // --- Functions of Direct3D ---

    /// The number in the names of a `Query` and its `Ray`.
    fn query(&self, id: ValueId) -> Result<ValueId> {
        match self.written.get(&id) {
            Some(Written::Query) => Ok(id),
            _ => Err("a query for rays that is chosen in an unknown way".into()),
        }
    }
    fn builtin(&mut self, name: &'static str, ty: &'static str, attribute: &'static str) -> &'static str {
        self.builtins.insert(name, (ty, attribute));
        name
    }
    /// Reads a value that an earlier stage has left in memory for a vertex, a point or a patch.
    fn stored(&mut self, id: ValueId, signature: usize, memory: &str, stride: &str, owner: &str, a: &[ValueId]) -> Result {
        let (sig, column) = (self.number(a[0])?, self.number(a[2])? as u32 & 3);
        let shader = self.shader;
        let p = shader.signature[signature].iter().find(|p| p.id == sig).ok_or("an unknown input")?;
        let ty = self.name_of(id)?;
        let place = format!("({owner}) * {stride} + ({} + {}u) * 4u + {}u", self.plain(a[1])?, p.register, p.first_column + column);
        self.set(id, &format!("{ty}(as_type<{}>({memory}[{place}]))", p.base.name()))
    }
    fn input(&mut self, id: ValueId, a: &[ValueId]) -> Result {
        use semantic::*;
        match self.shader.stage {
            Stage::Hull => {
                let owner = format!("first_vertex + {}", self.plain(*a.get(3).ok_or("too few arguments")?)?);
                return self.stored(id, 0, "vertices", "info[0]", &owner, a);
            }
            Stage::Domain => {
                let owner = format!("in_patch * info[6] + {}", self.plain(*a.get(3).ok_or("too few arguments")?)?);
                return self.stored(id, 0, "points", "info[5]", &owner, a);
            }
            Stage::Geometry => {
                let (sig, column) = (self.number(a[0])?, self.number(a[2])? as u32 & 3);
                let shader = self.shader;
                let p = shader.signature[0].iter().find(|p| p.id == sig).ok_or("an unknown input")?;
                let corner = self.plain(*a.get(3).ok_or("too few arguments")?)?;
                let (row, letter) = (self.plain(a[1])?, LETTERS[(p.first_column + column) as usize & 3]);
                let value = format!("{}(as_type<{}>(v[{corner}][{}u + {row}].{letter}))", self.name_of(id)?, p.base.name(), p.register);
                return self.set(id, &value);
            }
            _ => {}
        }
        let (sig, column) = (self.number(a[0])?, self.number(a[2])? as usize & 3);
        let shader = self.shader;
        let p = shader.signature[0].iter().find(|p| p.id == sig).ok_or("an unknown input")?;
        let letter = LETTERS[column];
        let is_vertex = shader.stage == Stage::Vertex;
        let ty = self.name_of(id)?;
        let value = match p.system {
            // Metal adds the first vertex, Direct3D does not.
            VERTEX_ID if self.role == Role::Capture => "in_vertex".into(),
            INSTANCE_ID if self.role == Role::Capture => "in_grid.y".into(),
            INSTANCE_ID if self.role == Role::DomainBuffer => "in_instance".into(),
            VERTEX_ID if is_vertex => {
                let all = self.builtin("in_vertex", "uint", "vertex_id");
                format!("{all} - {}", self.builtin("in_base_vertex", "uint", "base_vertex"))
            }
            INSTANCE_ID if is_vertex => {
                let all = self.builtin("in_instance", "uint", "instance_id");
                format!("{all} - {}", self.builtin("in_base_instance", "uint", "base_instance"))
            }
            POSITION if !is_vertex => {
                let name = self.builtin("in_position", "float4", "position");
                // Metal gives the reciprocal of w.
                if column == 3 { format!("1.0 / {name}.w") } else { format!("{name}.{letter}") }
            }
            IS_FRONT_FACE => format!("{} ? ~0u : 0u", self.builtin("in_front", "bool", "front_facing")),
            SAMPLE_INDEX => self.builtin("in_sample", "uint", "sample_id").into(),
            PRIMITIVE_ID if self.role == Role::DomainBuffer => "in_patch % info[3]".into(),
            PRIMITIVE_ID => self.builtin("in_primitive", "uint", "primitive_id").into(),
            TARGET_ARRAY_INDEX if !is_vertex => self.builtin("in_array_index", "uint", "render_target_array_index").into(),
            VIEWPORT_INDEX if !is_vertex => self.builtin("in_viewport", "uint", "viewport_array_index").into(),
            COVERAGE => self.builtin("in_coverage", "uint", "sample_mask").into(),
            _ => format!("i{sig}[{}].{letter}", self.plain(a[1])?),
        };
        self.set(id, &format!("{ty}({value})"))
    }
    fn call(&mut self, id: ValueId, op: i64, a: &[ValueId]) -> Result {
        let all = |w: &Self, function: &str| -> Result<String> {
            let parts = a.iter().map(|v| w.plain(*v)).collect::<Result<Vec<_>>>()?;
            Ok(format!("{function}({})", parts.join(", ")))
        };
        let x = |w: &Self, n: usize| -> Result<String> { w.plain(*a.get(n).ok_or("too few arguments")?) };
        let least = match op {
            59 | 70 | 72 | 216 | 218 => 2,
            68 | 217 => 3,
            4 | 5 | 57 | 103 | 106 => 4,
            104 => 3,
            105 => 1,
            139 => 5,
            78 | 79 | 81 => 6,
            66 | 69 => 8,
            60..=65 | 67 | 73 | 74 | 140 | 224 => 9,
            168 => 2,
            169 | 173 => 4,
            171 | 172 => 5,
            179 => 12,
            180..=182 | 184 | 185 | 190..=192 | 195 | 198..=204 | 207..=210 | 214 | 215 => 1,
            183 | 193 | 194 | 196 | 197 | 205 | 206 | 211 | 212 => 2,
            186..=189 => 3,
            145..=150 | 160 => 1,
            151 | 152 | 159 => 2,
            157 => 15,
            158 => 3,
            _ => 0,
        };
        let is_for_libraries = matches!(op, 141..=161 | 213);
        if is_for_libraries && self.shader.ray.is_none() {
            return Err("only libraries can do this".into());
        }
        if a.len() < least {
            return Err("too few arguments".into());
        }
        if self.is_double(id) || a.iter().any(|v| self.is_double(*v)) {
            const NAMES: [&str; 6] = ["abs", "saturate", "isnan", "isinf", "isfinite", "isnormal"];
            match op {
                6..=11 => return self.set(id, &all(self, &format!("f64_{}", NAMES[op as usize - 6]))?),
                35 => return self.set(id, &all(self, "f64_max")?),
                36 => return self.set(id, &all(self, "f64_min")?),
                46 | 47 => return self.set(id, &all(self, "f64_fma")?),
                101 => return self.set(id, &format!("as_type<ulong>(uint2({}, {}))", x(self, 0)?, x(self, 1)?)),
                102 => {
                    let v = x(self, 0)?;
                    return self.set_pair(id, &format!("uint({v})"), &format!("uint({v} >> 32)"));
                }
                132 => return self.set(id, &all(self, "f64_to_float")?),
                133 => return self.set(id, &format!("uint({})", all(self, "f64_to_int")?)),
                134 => return self.set(id, &all(self, "f64_to_uint")?),
                // These only move bits.
                69 | 117 | 118 | 122 | 123 | 140 => {}
                _ => return Err("this function does not take numbers of type double".into()),
            }
        }
        match op {
            4 => self.input(id, a),
            103 if self.shader.stage == Stage::Hull => {
                let owner = format!("in_patch * info[6] + {}", x(self, 3)?);
                self.stored(id, 1, "points", "info[5]", &owner, a)
            }
            104 if self.shader.stage == Stage::Domain => self.stored(id, 2, "patches", "info[7]", "in_patch", a),
            105 => {
                let column = self.number(a[0])? as usize;
                let is_quad = self.shader.patch.is_some_and(|p| p.domain == 3);
                let value = match column {
                    2 if is_quad => "0.0".into(),
                    _ => format!("in_domain.{}", LETTERS[column.min(2)]),
                };
                self.set(id, &value)
            }
            107 => self.set(id, "in_grid.x"),
            108 if matches!(self.shader.stage, Stage::Hull | Stage::Domain) => self.set(id, "in_patch % info[3]"),

            // --- Geometry shaders ---

            100 => self.set(id, "in_grid.z"),
            108 if self.shader.stage == Stage::Geometry => self.set(id, "primitive_ids[in_grid.x]"),
            97..=99 => {
                let shader = self.shader;
                let gs = shader.gs.ok_or("only geometry shaders emit vertices")?;
                if op != 98 {
                    self.line("gs_slot = gs_base + gs_emitted;");
                    let registers = register_count(&shader.signature[1]);
                    for p in shader.signature[1].iter().filter(|p| p.register != u32::MAX) {
                        for (row, column) in (0..p.indices.len() as u32).flat_map(|r| (0..p.columns as u32).map(move |c| (r, c))) {
                            let place = (p.register + row) * 4 + p.first_column + column;
                            let from = format!("o{}[{row}].{}", p.id, LETTERS[column as usize]);
                            self.line(&format!("points[gs_slot * {}u + {place}u] = as_type<uint>({from});", registers * 4));
                        }
                    }
                    let lines = crate::msl::emitted(gs.output).ok_or("this geometry shader output is not supported")?;
                    lines.iter().for_each(|text| self.line(text));
                }
                if op != 97 {
                    self.line("gs_strip = 0u;");
                }
                Ok(())
            }
            5 | 106 => {
                let (sig, column) = (self.number(a[0])?, self.number(a[2])? as usize & 3);
                let shader = self.shader;
                let p = shader.signature[if op == 5 { 1 } else { 2 }].iter().find(|p| p.id == sig).ok_or("an unknown output")?;
                let text = format!("o{sig}[{}].{} = {}({});", x(self, 1)?, LETTERS[column], p.base.name(), x(self, 3)?);
                self.line(&text);
                Ok(())
            }

            // --- Meshes ---

            168 => {
                let (vertices, primitives) = (x(self, 0)?, x(self, 1)?);
                self.line(&format!("vertices = {vertices}; primitives = {primitives}; mesh.set_primitive_count(primitives);"));
                Ok(())
            }
            169 => {
                let corners = self.shader.mesh.ok_or("only mesh shaders have indices")?.corners;
                for n in 0..corners {
                    let text = format!("mesh.set_index({} * {corners}u + {n}u, uchar({}));", x(self, 0)?, x(self, n as usize + 1)?);
                    self.line(&text);
                }
                Ok(())
            }
            170 => {
                let Type::Pointer(ty, _) = self.module.types[self.type_of(id)?] else { return Err("an address was expected".into()) };
                self.payload = Some(ty);
                self.written.insert(id, Written::Memory("payload".into(), ty));
                Ok(())
            }
            171 | 172 => {
                let which = op as usize - 171;
                let (sig, column) = (self.number(a[0])?, self.number(a[2])? as usize & 3);
                let shader = self.shader;
                let p = shader.signature[1 + which].iter().find(|p| p.id == sig).ok_or("an unknown output")?;
                let (name, index) = (["vertex", "primitive"][which], x(self, 4)?);
                let owner = if self.shares[which] {
                    format!("all_{name}[{index}]")
                } else {
                    let text = format!(
                        "if (at_{name} != {index}) {{ if (at_{name} != ~0u) one_{name}.set(mesh, at_{name}); at_{name} = {index}; }}"
                    );
                    self.line(&text);
                    format!("one_{name}")
                };
                let value = format!("{owner}.o{sig}[{}].{} = {}({});", x(self, 1)?, LETTERS[column], p.base.name(), x(self, 3)?);
                self.line(&value);
                Ok(())
            }
            173 => {
                let (from, ty) = self.memory(a[3])?;
                let first = self.builtin("in_thread_index", "uint", "thread_index_in_threadgroup");
                let groups = format!("uint3({}, {}, {})", x(self, 0)?, x(self, 1)?, x(self, 2)?);
                self.payload = Some(ty);
                // All threads get here, and one of them speaks for the group.
                self.line("threadgroup_barrier(mem_flags::mem_threadgroup);");
                self.line(&format!("if ({first} == 0u) {{ payload = {from}; grid.set_threadgroups_per_grid({groups}); }}"));
                Ok(())
            }

            // --- Rays that the shader follows itself ---

            178 => {
                // The flags hold for all rays of it.
                let text = format!("Query q{id}; Ray r{id}; r{id}.always = {};", x(self, 0)?);
                self.line(&text);
                self.written.insert(id, Written::Query);
                Ok(())
            }
            179 => {
                let query = self.query(a[0])?;
                let h = self.handle(a[1])?;
                let scene = self.resource(&h, SCENE, Use::default());
                let n = a[2..].iter().map(|v| self.plain(*v)).collect::<Result<Vec<_>>>()?;
                let [flags, mask, ox, oy, oz, least, dx, dy, dz, most] = &n[..] else { return Err("a ray is described badly".into()) };
                self.line(&format!(
                    "r{query}.start(q{query}, {scene}, {flags}, {mask}, float3({ox}, {oy}, {oz}), {least}, float3({dx}, {dy}, {dz}), {most});"
                ));
                Ok(())
            }
            180 => {
                let value = format!("r{0}.next(q{0})", self.query(a[0])?);
                self.set(id, &value)
            }
            181..=183 => {
                let query = self.query(a[0])?;
                let text = match op {
                    181 => format!("r{query}.stop(q{query});"),
                    182 => format!("q{query}.commit_triangle_intersection();"),
                    _ => format!("q{query}.commit_bounding_box_intersection({});", x(self, 1)?),
                };
                self.line(&text);
                Ok(())
            }
            184..=212 | 214 | 215 => {
                let query = self.query(a[0])?;
                let own = match op {
                    184 => "status(q)",
                    185 => "kind(q)",
                    195 => "flags",
                    196 => "origin",
                    197 => "direction",
                    198 => "least",
                    200 => "distance(q)",
                    214 => "contribution(q, false)",
                    215 => "contribution(q, true)",
                    _ => "",
                };
                let of_metal = match op {
                    186 => "get_candidate_object_to_world_transform",
                    187 => "get_candidate_world_to_object_transform",
                    188 => "get_committed_object_to_world_transform",
                    189 => "get_committed_world_to_object_transform",
                    190 => "is_candidate_non_opaque_bounding_box",
                    191 => "is_candidate_triangle_front_facing",
                    192 => "is_committed_triangle_front_facing",
                    193 => "get_candidate_triangle_barycentric_coord",
                    194 => "get_committed_triangle_barycentric_coord",
                    199 => "get_candidate_triangle_distance",
                    201 => "get_candidate_instance_id",
                    202 => "get_candidate_user_instance_id",
                    203 => "get_candidate_geometry_id",
                    204 => "get_candidate_primitive_id",
                    205 => "get_candidate_ray_origin",
                    206 => "get_candidate_ray_direction",
                    207 => "get_committed_instance_id",
                    208 => "get_committed_user_instance_id",
                    209 => "get_committed_geometry_id",
                    210 => "get_committed_primitive_id",
                    211 => "get_committed_ray_origin",
                    _ => "get_committed_ray_direction",
                };
                let mut value = if own.is_empty() {
                    format!("q{query}.{of_metal}()")
                } else {
                    format!("r{query}.{}", own.replace("(q", &format!("(q{query}")))
                };
                match op {
                    // The columns come first in Metal.
                    186..=189 => {
                        let _ = write!(value, "[{}][{}]", x(self, 2)?, x(self, 1)?);
                    }
                    193 | 194 | 196 | 197 | 205 | 206 | 211 | 212 => {
                        let _ = write!(value, "[{}]", x(self, 1)?);
                    }
                    _ => {}
                }
                let ty = self.name_of(id)?;
                self.set(id, &format!("{ty}({value})"))
            }

            // --- Shaders for ray tracing ---

            141..=154 | 161 | 213 => {
                let name = match op {
                    141 => "id",
                    142 => "instance",
                    143 => "kind",
                    144 => "flags",
                    145 => "index",
                    146 => "d->size",
                    147 => "origin",
                    148 => "direction",
                    149 => "object_origin",
                    150 => "object_direction",
                    151 => "to_world",
                    152 => "to_object",
                    153 => "least",
                    154 => "t",
                    161 => "primitive",
                    _ => "geometry",
                };
                let mut value = format!("c.{name}");
                match op {
                    // The columns come first in Metal.
                    151 | 152 => {
                        let _ = write!(value, "[{}][{}]", x(self, 1)?, x(self, 0)?);
                    }
                    145..=150 => {
                        let _ = write!(value, "[{}]", x(self, 0)?);
                    }
                    _ => {}
                }
                self.set(id, &value)
            }
            155 | 156 => {
                self.line(&format!("c.answer = {}u; return;", op - 154));
                Ok(())
            }
            157 => {
                let h = self.handle(a[0])?;
                let scene = self.resource(&h, SCENE, Use::default());
                let n = a[1..14].iter().map(|v| self.plain(*v)).collect::<Result<Vec<_>>>()?;
                let [flags, mask, add, times, miss, ox, oy, oz, least, dx, dy, dz, most] = &n[..] else { unreachable!() };
                let (payload, _) = self.memory(a[14])?;
                self.line(&format!(
                    "trace(c, {scene}, {flags}, {mask}, {add}, {times}, {miss}, float3({ox}, {oy}, {oz}), {least}, \
                     float3({dx}, {dy}, {dz}), {most}, &{payload});"
                ));
                Ok(())
            }
            158 => {
                let (attributes, _) = self.memory(a[2])?;
                let answer = self.temporary();
                let text = format!(
                    "uint {answer} = report(c, {}, {}, (thread uint*)&{attributes}, sizeof({attributes}) / 4u); if ({answer} == 2u) return;",
                    x(self, 0)?, x(self, 1)?
                );
                self.line(&text);
                self.set(id, &format!("{answer} != 0u"))
            }
            159 => {
                let (parameter, _) = self.memory(a[1])?;
                let text = format!("call_shader(c, {}, &{parameter});", x(self, 0)?);
                self.line(&text);
                Ok(())
            }
            160 => {
                let handle = self.handle(a[0])?;
                self.written.insert(id, Written::Handle(handle));
                Ok(())
            }

            // --- Calculating ---

            6 => self.set(id, &all(self, "fabs")?),
            7 => self.set(id, &format!("saturate({})", x(self, 0)?)),
            8 => self.set(id, &all(self, "isnan")?),
            9 => self.set(id, &all(self, "isinf")?),
            10 => self.set(id, &all(self, "isfinite")?),
            11 => self.set(id, &all(self, "isnormal")?),
            12..=17 => self.set(id, &all(self, ["cos", "sin", "tan", "acos", "asin", "atan"][op as usize - 12])?),
            18..=26 => {
                const NAMES: [&str; 9] = ["cosh", "sinh", "tanh", "exp2", "fract", "log2", "sqrt", "rsqrt", "rint"];
                self.set(id, &all(self, NAMES[op as usize - 18])?)
            }
            27 => self.set(id, &all(self, "floor")?),
            28 => self.set(id, &all(self, "ceil")?),
            29 => self.set(id, &all(self, "trunc")?),
            30 => self.set(id, &all(self, "reverse_bits")?),
            31 => self.set(id, &all(self, "popcount")?),
            32..=34 => {
                if self.name_of(a[0])? != "uint" {
                    return Err("only 32 bits are supported".into());
                }
                self.set(id, &all(self, ["first_low", "first_high", "first_high_signed"][op as usize - 32])?)
            }
            35 => self.set(id, &all(self, "fmax")?),
            36 => self.set(id, &all(self, "fmin")?),
            37 | 38 => {
                let name = if op == 37 { "max" } else { "min" };
                let value = format!("{}({name}({}, {}))", self.name_of(id)?, self.as_signed(a[0])?, self.as_signed(a[1])?);
                self.set(id, &value)
            }
            39 => self.set(id, &all(self, "max")?),
            40 => self.set(id, &all(self, "min")?),
            41 | 42 => {
                let high = if op == 41 {
                    format!("uint(mulhi({}, {}))", self.as_signed(a[0])?, self.as_signed(a[1])?)
                } else {
                    all(self, "mulhi")?
                };
                self.set_pair(id, &high, &format!("{} * {}", x(self, 0)?, x(self, 1)?))
            }
            43 => {
                let (p, q) = (x(self, 0)?, x(self, 1)?);
                self.set_pair(id, &format!("({q} == 0u ? ~0u : {p} / {q})"), &format!("({q} == 0u ? ~0u : {p} % {q})"))
            }
            44 | 45 => {
                let (p, q) = (x(self, 0)?, x(self, 1)?);
                if op == 44 {
                    self.set_pair(id, &format!("{p} + {q}"), &format!("{p} + {q} < {p}"))
                } else {
                    self.set_pair(id, &format!("{p} - {q}"), &format!("{p} < {q}"))
                }
            }
            46 | 48 | 49 => {
                let value = format!("{}({} * {} + {})", self.name_of(id)?, x(self, 0)?, x(self, 1)?, x(self, 2)?);
                self.set(id, &value)
            }
            47 => self.set(id, &all(self, "fma")?),
            51 => self.set(id, &all(self, "take_bits_signed")?),
            52 => self.set(id, &all(self, "take_bits")?),
            53 => self.set(id, &all(self, "put_bits")?),
            54..=56 => {
                let n = op as usize - 52;
                let ty = self.name_of(id)?;
                let half = |from: usize| -> Result<String> {
                    Ok((from..from + n).map(|i| x(self, i)).collect::<Result<Vec<_>>>()?.join(", "))
                };
                let value = format!("dot({ty}{n}({}), {ty}{n}({}))", half(0)?, half(n)?);
                self.set(id, &value)
            }
            124..=129 => {
                let value = Self::convert(self.name_of(id)?, self.name_of(a[0])?, &x(self, 0)?);
                self.set(id, &value)
            }
            130 => self.set(id, &all(self, "to_half")?),
            131 => self.set(id, &all(self, "from_half")?),
            162 => {
                let value = format!("{} + float(dot(half2({}, {}), half2({}, {})))",
                    x(self, 0)?, x(self, 1)?, x(self, 2)?, x(self, 3)?, x(self, 4)?);
                self.set(id, &value)
            }
            163 | 164 => {
                let (ty, wide) = if op == 163 { ("char4", "int4") } else { ("uchar4", "uint4") };
                let part = |n: usize| -> Result<String> { Ok(format!("{wide}(as_type<{ty}>({}))", x(self, n)?)) };
                let (p, q) = (part(1)?, part(2)?);
                let sum = (0..4).map(|c| format!("{p}[{c}] * {q}[{c}]")).collect::<Vec<_>>().join(" + ");
                let value = format!("{} + uint({sum})", x(self, 0)?);
                self.set(id, &value)
            }
            219 => {
                let value = match self.number(a[0])? {
                    0 => format!("uint4(as_type<uchar4>({}))", x(self, 1)?),
                    _ => format!("uint4(int4(as_type<char4>({})))", x(self, 1)?),
                };
                self.set_vector(id, 4, &value)
            }
            220 => {
                let ty = Self::signed(self.name_of(a[1])?);
                let parts = a[1..].iter().map(|v| Ok(format!("{ty}({})", self.plain(*v)?))).collect::<Result<Vec<_>>>()?;
                let parts = format!("int4({})", parts.join(", "));
                let value = match self.number(a[0])? {
                    1 => format!("clamp({parts}, 0, 255)"),
                    2 => format!("clamp({parts}, -128, 127)"),
                    _ => parts,
                };
                self.set(id, &format!("as_type<uint>(uchar4({value} & 255))"))
            }

            // --- Resources ---

            57 => {
                let (class, number) = (Class::from_number(self.number(a[0])?)?, self.number(a[1])?);
                let range = self.shader.ranges.iter().position(|r| r.class == class && r.id == number).ok_or("an unknown resource")?;
                self.new_handle(id, range, a[2])
            }
            217 => {
                // The first and the last register, the space and the class.
                let [lower, _, space, class] = match self.module.value(self.function, a[0])? {
                    Value::Constant(_, Constant::List(parts)) if parts.len() == 4 => {
                        [self.number(parts[0])?, 0, self.number(parts[2])?, self.number(parts[3])?]
                    }
                    Value::Constant(_, Constant::Null) => [0; 4],
                    _ => return Err("a resource without a place".into()),
                };
                let class = Class::from_number(class)?;
                let (lower, space) = (lower as u32, space as u32);
                let range = self.shader.ranges.iter()
                    .position(|r| r.class == class && r.space == space && r.lower == lower)
                    .ok_or("an unknown resource")?;
                self.new_handle(id, range, a[1])
            }
            218 => {
                let is_sampler = self.number(*a.get(1).ok_or("too few arguments")?)? != 0;
                let class = if is_sampler { Class::Sampler } else { Class::Resource };
                let place = Place::Heap(x(self, 0)?);
                self.written.insert(id, Written::Handle(Handle { place, class, what: What::Raw }));
                Ok(())
            }
            216 => {
                let mut handle = self.handle(a[0])?;
                if let (Place::Heap(_), Value::Constant(_, Constant::List(parts))) =
                    (&handle.place, self.module.value(self.function, *a.get(1).ok_or("too few arguments")?)?)
                {
                    let [first, second] = parts[..] else { return Err("a resource without properties".into()) };
                    let (first, second) = (self.number(first)?, self.number(second)?);
                    handle.what = what(first & 0xff, second & 0xff, second & 0xffff_ffff)?;
                    handle.class = match handle.what {
                        What::Constants => Class::Constants,
                        What::Sampler => Class::Sampler,
                        _ if first >> 12 & 1 != 0 => Class::Access,
                        _ => Class::Resource,
                    };
                }
                self.written.insert(id, Written::Handle(handle));
                Ok(())
            }
            59 => {
                let h = self.handle(a[0])?;
                let name = self.resource(&h, "constant uint4*", Use::default());
                let row = format!("uint4({name}[{}])", x(self, 1)?);
                match self.part_name(id)? {
                    "uint" => self.set_vector(id, 4, &row),
                    "float" => self.set_vector(id, 4, &format!("as_type<float4>({row})")),
                    "ulong" => self.set_vector(id, 2, &format!("as_type<ulong2>({row})")),
                    ty => {
                        let text = format!(
                            "{ty}4 v{id}[2]; v{id}[0] = as_type<{ty}4>({row}.xy); v{id}[1] = as_type<{ty}4>({row}.zw);"
                        );
                        self.line(&text);
                        self.written.insert(id, Written::Vectors(format!("v{id}")));
                        Ok(())
                    }
                }
            }
            60..=65 | 73 | 74 | 224 => self.sample(id, op, a),
            66 => {
                let h = self.handle(a[0])?;
                self.load(id, &h, Some(a[1]), &a[2..], a.get(5..).unwrap_or(&[]))
            }
            67 => {
                let h = self.handle(a[0])?;
                self.store(&h, &a[1..4], &a[4..])
            }
            68 | 139 => {
                let h = self.handle(a[0])?;
                if matches!(h.what, What::Texture(..)) {
                    return self.load(id, &h, None, &a[1..2], &[]);
                }
                let mask = if op == 139 { self.number(a[3])? } else { 15 };
                self.load_words(id, &h, a[1], a[2], mask)
            }
            69 | 140 => {
                let h = self.handle(a[0])?;
                if matches!(h.what, What::Texture(..)) {
                    return self.store(&h, &a[1..2], &a[3..]);
                }
                self.store_words(&h, a.get(1..8).ok_or("too few arguments")?)
            }
            70 => {
                let h = self.handle(a[0])?;
                let name = self.resource(&h, "device uint*", Use { counts: true, ..Use::default() });
                let counter = match h.place {
                    Place::Fixed(register, space) => format!("c{register}_{space}"),
                    _ => format!("{}.other", name.strip_suffix(".value").unwrap()),
                };
                let up = self.number(a[1])? > 0;
                let value = if up {
                    format!("atomic_fetch_add_explicit((device atomic_uint*){counter}, 1u, memory_order_relaxed)")
                } else {
                    format!("atomic_fetch_sub_explicit((device atomic_uint*){counter}, 1u, memory_order_relaxed) - 1u")
                };
                self.set(id, &value)
            }
            71 => {
                let status = x(self, 0)?;
                self.set(id, &format!("({status} != 0u)"))
            }
            72 => {
                let h = self.handle(a[0])?;
                self.size(id, &h, a[1])
            }
            77 => self.set(id, "get_num_samples()"),
            78 => {
                const NAMES: [&str; 9] = ["add", "and", "or", "xor", "imin", "imax", "umin", "umax", "exchange"];
                let name = NAMES.get(self.number(a[1])? as usize).ok_or("unknown atomic function")?;
                let h = self.handle(a[0])?;
                self.atomic_access(id, &h, name, &a[2..5], *a.get(5).ok_or("too few arguments")?, None)
            }
            79 => {
                let h = self.handle(a[0])?;
                let [expected, new] = a[4..] else { return Err("too few arguments".into()) };
                self.atomic_access(id, &h, "compare", &a[1..4], new, Some(expected))
            }
            80 => {
                const WAITS_FOR_THREADS: i64 = 1;
                if self.number(a[0])? & WAITS_FOR_THREADS != 0 {
                    self.line("threadgroup_barrier(mem_flags::mem_threadgroup | mem_flags::mem_device | mem_flags::mem_texture);");
                }
                Ok(())
            }
            81 => {
                let (srv, sampler) = (self.handle(a[0])?, self.handle(a[1])?);
                let (t, shape, ..) = self.texture(&srv, Use { reads: true, ..Use::default() })?;
                let s = self.resource(&sampler, "sampler", Use::default());
                let n = shape.dimensions();
                let mut parts = a[2..2 + n].iter().map(|c| self.plain(*c)).collect::<Result<Vec<_>>>()?;
                if n == 1 {
                    parts.push("0.5".into());
                }
                let clamped = self.number(*a.last().unwrap())? != 0;
                let name = if clamped { "calculate_clamped_lod" } else { "calculate_unclamped_lod" };
                self.set(id, &format!("{t}.{name}({s}, float{}({}))", parts.len(), parts.join(", ")))
            }

            // --- Where the shader runs ---

            82 => {
                let condition = x(self, 0)?;
                self.line(&format!("if ({condition}) discard_fragment();"));
                Ok(())
            }
            83 | 85 => self.set(id, &all(self, "dfdx")?),
            84 | 86 => self.set(id, &all(self, "dfdy")?),
            90 => {
                let name = self.builtin("in_sample", "uint", "sample_id");
                self.set(id, name)
            }
            91 => {
                let name = self.builtin("in_coverage", "uint", "sample_mask");
                self.set(id, name)
            }
            93..=95 => {
                let name = match op {
                    93 => self.builtin("in_thread", "uint3", "thread_position_in_grid"),
                    94 => self.builtin("in_group", "uint3", "threadgroup_position_in_grid"),
                    _ => self.builtin("in_thread_in_group", "uint3", "thread_position_in_threadgroup"),
                };
                let value = format!("{name}.{}", LETTERS[self.number(a[0])? as usize & 3]);
                self.set(id, &value)
            }
            96 => {
                let name = self.builtin("in_thread_index", "uint", "thread_index_in_threadgroup");
                self.set(id, name)
            }
            108 => {
                let name = self.builtin("in_primitive", "uint", "primitive_id");
                self.set(id, name)
            }
            138 => self.set(id, "0u"),
            221 => self.set(id, "simd_is_helper_thread()"),

            // --- Threads that run together ---

            110 => self.set(id, "simd_is_first()"),
            111 => {
                let name = self.builtin("in_lane", "uint", "thread_index_in_simdgroup");
                self.set(id, name)
            }
            112 => {
                let name = self.builtin("in_lanes", "uint", "threads_per_simdgroup");
                self.set(id, name)
            }
            113 => self.set(id, &all(self, "simd_any")?),
            114 => self.set(id, &all(self, "simd_all")?),
            115 => {
                let value = x(self, 0)?;
                let first = lane_function(self.name_of(a[0])?, true);
                self.set(id, &format!("simd_all({first}({value}) == {value})"))
            }
            116 => {
                let value = format!("uint(simd_vote::vote_t(simd_ballot({}))), 0, 0, 0", x(self, 0)?);
                self.set_vector(id, 4, &value)
            }
            117 => {
                let name = lane_function(self.name_of(id)?, false);
                let value = format!("{name}({}, ushort({}))", x(self, 0)?, x(self, 1)?);
                self.set(id, &value)
            }
            118 => {
                let name = lane_function(self.name_of(id)?, true);
                self.set(id, &all(self, name)?)
            }
            119..=121 => {
                let which = self.number(*a.get(1).ok_or("too few arguments")?)? as usize;
                let name = match op {
                    119 => ["simd_sum", "simd_product", "simd_min", "simd_max"].get(which),
                    120 => ["simd_and", "simd_or", "simd_xor"].get(which),
                    _ => ["simd_prefix_exclusive_sum", "simd_prefix_exclusive_product"].get(which),
                };
                let name = name.ok_or("unknown function over a wave")?;
                let ty = self.name_of(id)?;
                let is_signed = op != 120 && self.constant(*a.get(2).ok_or("too few arguments")?) == Some(0)
                    && !matches!(ty, "half" | "float");
                if ty == "ulong" {
                    let name = match *name {
                        "simd_product" | "simd_prefix_exclusive_product" => {
                            let end = if op == 119 { "64u" } else {
                                self.builtin("in_lane", "uint", "thread_index_in_simdgroup")
                            };
                            let value = x(self, 0)?;
                            return self.set(id, &format!("long_product({value}, {end})"));
                        }
                        "simd_prefix_exclusive_sum" => "long_sum_before",
                        _ => &name.replace("simd", "long"),
                    };
                    let value = x(self, 0)?;
                    // With the other highest bit, signed numbers have the order of unsigned ones.
                    let flip = if is_signed && matches!(which, 2 | 3) { " ^ (1ul << 63)" } else { "" };
                    return self.set(id, &format!("{name}({value}{flip}){flip}"));
                }
                let value = if is_signed { self.as_signed(a[0])? } else { x(self, 0)? };
                self.set(id, &format!("{ty}({name}({value}))"))
            }
            122 => {
                let value = format!("quad_shuffle({}, ushort({}))", x(self, 0)?, x(self, 1)?);
                self.set(id, &value)
            }
            123 => {
                let value = format!("quad_shuffle_xor({}, ushort({}))", x(self, 0)?, self.number(a[1])? + 1);
                self.set(id, &value)
            }
            135 => {
                let value = format!("simd_sum(uint({}))", x(self, 0)?);
                self.set(id, &value)
            }
            136 => {
                let value = format!("simd_prefix_exclusive_sum(uint({}))", x(self, 0)?);
                self.set(id, &value)
            }
            222 => {
                let name = if self.number(*a.get(1).ok_or("too few arguments")?)? == 0 { "quad_any" } else { "quad_all" };
                let value = format!("{name}({})", x(self, 0)?);
                self.set(id, &value)
            }
            other => Err(format!("the function {other} is not supported")),
        }
    }
}

fn fixed_name((class, register, space): Key) -> String {
    let letter = match class {
        Class::Resource => 't',
        Class::Access => 'u',
        Class::Constants => 'b',
        Class::Sampler => 's',
    };
    format!("{letter}{register}_{space}")
}
fn texture_type(shape: Shape, base: Base, depth: bool, access: Option<Use>) -> String {
    let access = match access {
        None if shape == Shape::Buffer => ", access::read",
        None => "",
        Some(Use { reads: true, writes: true, .. } | Use { atomic: true, .. }) => ", access::read_write",
        Some(Use { reads: true, .. }) => ", access::read",
        Some(_) => ", access::write",
    };
    let class = if depth && access.is_empty() { "depth" } else { "texture" };
    format!("{class}{}<{}{access}>", shape.metal(), base.name())
}

/// The structure for a descriptor with something of this type. Arrays have a resource of their own, since programs
/// may give the view of an array to a shader for a single texture.
fn slot_type(ty: &str) -> &'static str {
    if ty.starts_with("texture2d_array<") || ty.starts_with("depth2d_array<") { "SlotArray" } else { "Slot" }
}
/// A descriptor in memory, as `descriptors::Entry` writes it.
const SLOT: &str = "\
template <typename T> struct Slot { T value; ulong size; device uint* other; ulong lead; };
template <typename T> struct SlotArray { ulong first; T value; device uint* other; ulong lead; };
";

/// The type of what rays are tested against.
const SCENE: &str = "const device Scene*";
/// For shaders with rays. `Scene` is what d3d12/rays.rs leaves at the address of a structure.
const RAYS: &str = "\
#include <metal_raytracing>
struct Scene { raytracing::instance_acceleration_structure structure; const device uint* contributions; };
static raytracing::intersection_params ray_params(uint flags) {
    raytracing::intersection_params p;
    if (flags & 0x1u) p.force_opacity(raytracing::forced_opacity::opaque);
    if (flags & 0x2u) p.force_opacity(raytracing::forced_opacity::non_opaque);
    p.accept_any_intersection((flags & 0x4u) != 0u);
    if (flags & 0x10u) p.set_triangle_cull_mode(raytracing::triangle_cull_mode::back);
    if (flags & 0x20u) p.set_triangle_cull_mode(raytracing::triangle_cull_mode::front);
    if (flags & 0x40u) p.set_opacity_cull_mode(raytracing::opacity_cull_mode::opaque);
    if (flags & 0x80u) p.set_opacity_cull_mode(raytracing::opacity_cull_mode::non_opaque);
    if (flags & 0x100u) p.set_geometry_cull_mode(raytracing::geometry_cull_mode::triangle);
    if (flags & 0x200u) p.set_geometry_cull_mode(raytracing::geometry_cull_mode::bounding_box);
    return p;
}
typedef raytracing::intersection_query<raytracing::triangle_data, raytracing::instancing> Query;
// What Metal does not tell about a query. That one cannot be a part of a structure.
struct Ray {
    const device Scene* scene;
    float3 origin, direction;
    float least, most;
    uint always, flags;
    bool is_on = false;
    void start(thread Query& q, const device Scene* s, uint f, uint mask, float3 o, float a, float3 d, float b) {
        scene = s, flags = f | always, origin = o, direction = d, least = a, most = b;
        // Nothing can be hit without a structure.
        is_on = s && !raytracing::is_null_instance_acceleration_structure(s->structure);
        if (is_on) q.reset(raytracing::ray(o, d, a, b), s->structure, mask & 0xffu, ray_params(flags));
    }
    bool next(thread Query& q) { return is_on && q.next(); }
    void stop(thread Query& q) { if (is_on) q.abort(); }
    uint kind(thread Query& q) { return q.get_candidate_intersection_type() == raytracing::intersection_type::bounding_box ? 1u : 0u; }
    uint status(thread Query& q) {
        if (!is_on) return 0u;
        raytracing::intersection_type t = q.get_committed_intersection_type();
        return t == raytracing::intersection_type::triangle ? 1u : t == raytracing::intersection_type::bounding_box ? 2u : 0u;
    }
    float distance(thread Query& q) { return status(q) == 0u ? most : q.get_committed_distance(); }
    uint contribution(thread Query& q, bool is_final) {
        return scene->contributions[is_final ? q.get_committed_instance_id() : q.get_candidate_instance_id()];
    }
};
";

/// How many registers of 16 bytes a signature takes.
fn register_count(parameters: &[Parameter]) -> u32 {
    parameters.iter().filter(|p| p.register != u32::MAX).map(|p| p.register + p.indices.len() as u32).max().unwrap_or(0)
}
/// The fields of what a stage hands on, and the code that fills them from `o<id>`.
/// Some samples of a pixel shader may be `hidden`.
fn handed_on(parameters: &[Parameter], dual_source: bool, hidden: u32) -> (String, String) {
    let (mut fields, mut finish) = (String::new(), String::new());
    let mut clip = Vec::new();
    let mut output = |ty: &str, name: &str, attribute: &str, value: &str| {
        let _ = writeln!(fields, "    {ty} {name} [[{attribute}]];");
        let _ = write!(finish, "out.{name} = {value}; ");
    };
    for p in parameters {
        let ty = p.base.name();
        for (row, index) in p.indices.iter().enumerate() {
            let value = format!("o{}[{row}]", p.id);
            match p.system {
                semantic::POSITION => output("float4", "position", "position, invariant", &value),
                semantic::TARGET_ARRAY_INDEX => output("uint", "array_index", "render_target_array_index", &format!("{value}.x")),
                semantic::VIEWPORT_INDEX => output("uint", "viewport", "viewport_array_index", &format!("{value}.x")),
                semantic::PRIMITIVE_ID => output("uint", "primitive_id", "primitive_id", &format!("{value}.x")),
                semantic::CULL_PRIMITIVE => output("bool", "culled", "primitive_culled", &format!("{value}.x != 0")),
                semantic::CLIP_DISTANCE => clip.extend(LETTERS[..p.columns].iter().map(|c| format!("{value}.{c}"))),
                semantic::CULL_DISTANCE | semantic::SHADING_RATE => {}
                semantic::TARGET if dual_source && *index > 1 => {}
                semantic::TARGET => {
                    let place = if dual_source { format!("color(0), index({index})") } else { format!("color({index})") };
                    output(&format!("{ty}4"), &format!("color{index}"), &place, &value);
                }
                semantic::DEPTH => output("float", "depth", "depth(any)", &format!("{value}.x")),
                semantic::DEPTH_LESS_EQUAL => output("float", "depth", "depth(less)", &format!("{value}.x")),
                semantic::DEPTH_GREATER_EQUAL => output("float", "depth", "depth(greater)", &format!("{value}.x")),
                semantic::COVERAGE => output("uint", "coverage", "sample_mask", &format!("{value}.x & 0x{:x}u", !hidden)),
                semantic::STENCIL => output("uint", "stencil", "stencil", &format!("{value}.x")),
                _ => {
                    let name = link_text(&p.name, *index);
                    output(&format!("{ty}4"), &name, &format!("user({name})"), &value);
                }
            }
        }
    }
    if hidden != 0 && !parameters.iter().any(|p| p.system == semantic::COVERAGE) {
        output("uint", "coverage", "sample_mask", &format!("0x{:x}u", !hidden));
    }
    if !clip.is_empty() {
        let _ = writeln!(fields, "    float clip [[clip_distance]] [{}];", clip.len());
        for (n, value) in clip.iter().enumerate() {
            let _ = write!(finish, "out.clip[{n}] = {value}; ");
        }
    }
    (fields, finish)
}
/// Metal takes vertices and primitives of a mesh as a whole, but shaders write them number by
/// number. A thread can collect them itself if it writes one after the other, which is so if the
/// code names the index in one way only. Otherwise the whole group collects them in its memory.
fn shares(module: &Module, function: &Function) -> [bool; 2] {
    let mut indices: [BTreeSet<ValueId>; 2] = Default::default();
    for i in function.blocks.iter().flatten() {
        let Operation::Call(_, arguments) = &i.operation else { continue };
        let Some(Ok(Value::Constant(_, Constant::Int(op @ (171 | 172))))) = arguments.first().map(|a| module.value(function, *a)) else {
            continue;
        };
        indices[*op as usize - 171].extend(arguments.get(5).copied());
    }
    indices.map(|all| all.len() > 1)
}
/// The types and the variables for the outputs of a mesh shader, and the code after its last instruction.
fn mesh_outputs(shader: &Shader, mesh: &Mesh, shares: [bool; 2]) -> (String, String, String) {
    let (mut types, mut start, mut end) = (String::new(), String::from("    uint vertices = 0u, primitives = 0u;\n"), String::new());
    let mut methods = String::new();
    if shares != [false; 2] {
        end.push_str("threadgroup_barrier(mem_flags::mem_threadgroup); ");
    }
    let threads: u32 = shader.threads.iter().product();
    let most = [mesh.vertices, mesh.primitives];
    for (n, name) in ["vertex", "primitive"].into_iter().enumerate() {
        let parameters = &shader.signature[1 + n];
        if parameters.is_empty() {
            continue;
        }
        let (fields, finish) = handed_on(parameters, false, 0);
        let arrays: String = parameters.iter().map(|p| format!(" {}4 o{}[{}];", p.base.name(), p.id, p.indices.len().max(1))).collect();
        let _ = writeln!(types, "struct Out_{name} {{\n{fields}}};");
        let _ = writeln!(methods, "struct One_{name} {{{arrays} void set(Mesh mesh, uint i) const {{ Out_{name} out; {finish}mesh.set_{name}(i, out); }} }};");
        let count = ["vertices", "primitives"][n];
        if shares[n] {
            let _ = writeln!(start, "    threadgroup One_{name} all_{name}[{}];", most[n]);
            let _ = write!(end, "for (uint i = in_thread_index; i < {count}; i += {threads}u) {{ One_{name} one = all_{name}[i]; one.set(mesh, i); }} ");
        } else {
            let _ = writeln!(start, "    One_{name} one_{name} = {{}}; uint at_{name} = ~0u;");
            let _ = write!(end, "if (at_{name} != ~0u) one_{name}.set(mesh, at_{name}); ");
        }
    }
    let primitive = if shader.signature[2].is_empty() { "void" } else { "Out_primitive" };
    let kind = if mesh.corners == 2 { "line" } else { "triangle" };
    let _ = writeln!(types, "using Mesh = metal::mesh<Out_vertex, {primitive}, {}, {}, metal::topology::{kind}>;", most[0], most[1]);
    types.push_str(&methods);
    (types, start, end)
}

/// Writes the code of a function.
fn write<'a>(
    shader: &'a Shader, role: Role, function: &'a Function, flow: &'a Flow, epilogue: &str, known: &'a BTreeMap<Key, Use>,
    wants_locks: bool,
) -> Result<Writer<'a>> {
    let mut w = Writer {
        shader,
        role,
        module: &shader.module,
        function,
        body: String::new(),
        indent: 1,
        written: HashMap::new(),
        uses: BTreeMap::new(),
        known,
        whats: BTreeMap::new(),
        sizes: Vec::new(),
        leads: BTreeSet::new(),
        tables: Vec::new(),
        builtins: BTreeMap::new(),
        epilogue: epilogue.into(),
        around: Vec::new(),
        flow,
        next: 0,
        shares: shares(&shader.module, function),
        payload: None,
        arguments: Vec::new(),
        changed: BTreeSet::new(),
        resident: HashMap::new(),
        asks: asks_for_status(function),
        locks: false,
        wants_locks,
        without_result: Vec::new(),
    };
    let arguments: &[&str] = match shader.ray {
        Some(Ray::AnyHit | Ray::ClosestHit) => &["payload", "attributes"],
        Some(Ray::Miss | Ray::Callable) => &["payload"],
        _ => &[],
    };
    for (n, name) in arguments.iter().enumerate() {
        let id = function.parameters + n;
        let Type::Pointer(ty, _) = w.module.types[w.type_of(id)?] else { return Err("an address was expected".into()) };
        w.arguments.push(ty);
        w.written.insert(id, Written::Memory(name.to_string(), ty));
    }
    w.tree(0)?;
    Ok(w)
}

/// The results of reads and samples from which a shader takes the status, which is the last part.
fn asks_for_status(function: &Function) -> BTreeSet<ValueId> {
    const STATUS: u32 = 4;
    let all = function.blocks.iter().flatten();
    all.filter_map(|i| match &i.operation {
        Operation::Extract(from, path) if path[..] == [STATUS] => Some(*from),
        _ => None,
    }).collect()
}

/// The type, the name and the value of a declaration of something that an instruction has calculated.
fn declaration(statement: &str) -> Option<(&str, &str, Option<&str>)> {
    let (left, value) = match statement.split_once(" = ") {
        Some((left, value)) => (left, Some(value)),
        None => (statement, None),
    };
    let (ty, name) = left.rsplit_once(' ')?;
    let bare = name.split('[').next()?;
    let digits = bare.strip_prefix(['v', 'n', 'q', 'r'])?.trim_end_matches(['a', 'b']);
    let is_name = !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit());
    let is_type = ty != "return" && !ty.contains([' ', '(', ')', '=']) && ty.starts_with(|c: char| c.is_ascii_alphabetic());
    (is_name && is_type).then_some((ty, name, value))
}
/// The code from `start` to `end` is a loop. What it declares and the code after it needs is declared in front of it instead.
fn declare_before(body: &mut String, start: usize, end: usize) {
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let later: BTreeSet<&str> = body[end..].split(|c| !is_part(c)).filter(|w| w.starts_with(['v', 'n', 'q', 'r'])).collect();
    let is_needed = |name: &str| later.contains(name.split('[').next().unwrap_or(name));
    let (mut before, mut inside) = (String::new(), String::new());
    let first = body[start..].len() - body[start..].trim_start_matches(' ').len();
    for line in body[start..end].lines() {
        let code = line.trim_start_matches(' ');
        let indent = &line[..line.len() - code.len()];
        let mut left = Vec::new();
        for statement in code.trim_end_matches(';').split("; ") {
            match declaration(statement).filter(|d| is_needed(d.1)) {
                Some((ty, name, value)) => {
                    let _ = writeln!(before, "{:first$}{ty} {name};", "");
                    left.extend(value.map(|value| format!("{name} = {value}")));
                }
                None => left.push(statement.to_string()),
            }
        }
        if !left.is_empty() {
            let last = if code.ends_with(';') { ";" } else { "" };
            let _ = writeln!(inside, "{indent}{}{last}", left.join("; "));
        }
    }
    body.replace_range(start..end, &(before + &inside));
}

/// Whether some code contains a name, and not only a longer one.
fn has_name(code: &str, name: &str) -> bool {
    let is_part = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    code.match_indices(name).any(|(at, _)| {
        let bytes = code.as_bytes();
        !(at > 0 && is_part(bytes[at - 1])) && !bytes.get(at + name.len()).is_some_and(|c| is_part(*c))
    })
}

/// How many locks there are for `LOCK_HELPERS`. The mask in it has to fit.
pub const LOCKS: usize = 1024;
/// Atomic functions with 64 bits that Metal does not have. The place is guarded by one of many locks. A SIMD group stays in
/// the loop until all of its threads are done. Otherwise the compiler moves what the owner of a lock does behind the loop,
/// where it waits for the other threads, and those wait for the lock. The number of rounds is limited, because a mistake
/// here would stop the whole Mac. Places in the memory of different groups may share a lock, which only costs time.
const LOCK_HELPERS: &str = "\
template <typename T> static ulong wide_atomic(device atomic_uint* locks, T at, uint op, ulong value, ulong expected) {
    uint place = uint(ulong(at) >> 3);
    device atomic_uint* lock = locks + ((place ^ place >> 10) & 1023u);
    ulong old = 0ul;
    bool done = false;
    for (uint round = 0u; round < 1000000u; round++) {
        uint free = 0u;
        // After the first round only one thread of a SIMD group tries, which is much faster if many want the same place.
        if (!done && (round == 0u || simd_is_first())
            && atomic_compare_exchange_weak_explicit(lock, &free, 1u, memory_order_relaxed, memory_order_relaxed)) {
            atomic_thread_fence(mem_flags::mem_device | mem_flags::mem_threadgroup, memory_order_seq_cst, thread_scope_device);
            old = as_type<ulong>(uint2(atomic_load_explicit(at, memory_order_relaxed), atomic_load_explicit(at + 1, memory_order_relaxed)));
            ulong now = value;
            switch (op) {
                case 0u: now = old + value; break;
                case 1u: now = old - value; break;
                case 2u: now = old & value; break;
                case 3u: now = old | value; break;
                case 4u: now = old ^ value; break;
                case 5u: now = long(old) < long(value) ? old : value; break;
                case 6u: now = long(old) > long(value) ? old : value; break;
                case 7u: now = min(old, value); break;
                case 8u: now = max(old, value); break;
                case 10u: now = old == expected ? value : old; break;
            }
            uint2 parts = as_type<uint2>(now);
            atomic_store_explicit(at, parts.x, memory_order_relaxed);
            atomic_store_explicit(at + 1, parts.y, memory_order_relaxed);
            atomic_thread_fence(mem_flags::mem_device | mem_flags::mem_threadgroup, memory_order_seq_cst, thread_scope_device);
            atomic_store_explicit(lock, 0u, memory_order_relaxed);
            done = true;
        }
        if (simd_all(done)) break;
    }
    return old;
}
";

/// The function that reads a value from another lane, or from the first one.
fn lane_function(ty: &str, first: bool) -> &'static str {
    match (ty, first) {
        ("ulong", true) => "long_first",
        ("ulong", false) => "long_shuffle",
        ("bool", true) => "bool_first",
        ("bool", false) => "bool_shuffle",
        (_, true) => "simd_broadcast_first",
        (_, false) => "simd_shuffle",
    }
}

/// Metal has these functions only for numbers up to 32 bits, so they work with the two halves.
/// It does not have those for other lanes for bool either.
const WAVE_HELPERS: &str = "\
static ulong long_from(uint low, uint middle, uint high) { return ulong(low) + (ulong(middle) << 16) + (ulong(high) << 32); }
static ulong long_sum(ulong x) {
    uint2 p = as_type<uint2>(x);
    return long_from(simd_sum(p.x & 0xffffu), simd_sum(p.x >> 16), simd_sum(p.y));
}
static ulong long_sum_before(ulong x) {
    uint2 p = as_type<uint2>(x);
    return long_from(simd_prefix_exclusive_sum(p.x & 0xffffu), simd_prefix_exclusive_sum(p.x >> 16), simd_prefix_exclusive_sum(p.y));
}
static ulong long_min(ulong x) {
    uint2 p = as_type<uint2>(x);
    uint high = simd_min(p.y);
    return as_type<ulong>(uint2(simd_min(p.y == high ? p.x : ~0u), high));
}
static ulong long_max(ulong x) {
    uint2 p = as_type<uint2>(x);
    uint high = simd_max(p.y);
    return as_type<ulong>(uint2(simd_max(p.y == high ? p.x : 0u), high));
}
static ulong long_and(ulong x) { return as_type<ulong>(simd_and(as_type<uint2>(x))); }
static ulong long_or(ulong x) { return as_type<ulong>(simd_or(as_type<uint2>(x))); }
static ulong long_xor(ulong x) { return as_type<ulong>(simd_xor(as_type<uint2>(x))); }
static ulong long_first(ulong x) { return as_type<ulong>(simd_broadcast_first(as_type<uint2>(x))); }
static ulong long_shuffle(ulong x, ushort lane) { return as_type<ulong>(simd_shuffle(as_type<uint2>(x), lane)); }
static ulong long_product(ulong x, uint end) {
    // Keep the shuffle uniform even for an exclusive prefix on a divergent wave.
    ulong lanes = ulong(simd_vote::vote_t(simd_ballot(true)));
    ulong product = 1ul;
    while (lanes != 0ul) {
        ushort lane = ushort(ctz(lanes));
        ulong next = long_shuffle(x, lane);
        product *= lane < end ? next : 1ul;
        lanes &= lanes - 1ul;
    }
    return product;
}
static bool bool_first(bool x) { return simd_broadcast_first(uint(x)) != 0; }
static bool bool_shuffle(bool x, ushort lane) { return simd_shuffle(uint(x), lane) != 0; }
";
/// `packed` are the registers of vertices that `unpacked` takes apart, as bits, or the samples that a pixel shader
/// leaves out.
pub fn translate(shader: &Shader, role: Role, packed: u32) -> Result<Translated> {
    if role == Role::DomainBuffer && shader.stage != Stage::Domain {
        return Err("only a domain shader evaluates tessellated points".into());
    }
    let dual_source = role == Role::DualSource;
    let module = &shader.module;
    let patch = match shader.stage {
        Stage::Hull | Stage::Domain => Some(shader.patch.ok_or("the shader does not describe its patches")?),
        _ => None,
    };
    if let Some(p) = patch {
        if p.domain == 1 {
            if shader.stage != Stage::Hull && role != Role::DomainBuffer {
                return Err("tessellated lines do not run as a patch".into());
            }
        } else if !matches!(p.domain, 2 | 3) {
            return Err(format!("the tessellation domain {} is not supported", p.domain).into());
        }
    }
    let main = match (role, patch) {
        (Role::Patch, Some(p)) => p.function.ok_or("the shader has no function for patches")?,
        _ => shader.main,
    };
    let function = &module.functions[main];
    if function.blocks.is_empty() {
        return Err("the shader has no code".into());
    }
    let flow = Flow::new(&function.blocks)?;

    // --- Outputs ---

    let mut start = String::new();
    // Outputs that go to memory, and how many numbers each vertex, point or patch has there.
    let mut stores = String::new();
    let to_memory = role == Role::Capture || role == Role::DomainBuffer || shader.stage == Stage::Hull;
    let outputs = &shader.signature[if role == Role::Patch { 2 } else { 1 }];
    let stride = outputs.iter().filter(|p| p.register != u32::MAX).map(|p| (p.register + p.indices.len() as u32) * 4).max().unwrap_or(4);
    for p in outputs {
        let ty = p.base.name();
        let _ = writeln!(start, "    {ty}4 o{}[{}] = {{}};", p.id, p.indices.len().max(1));
        if to_memory {
            let memory = match role {
                Role::Capture => "vertices",
                Role::Patch => "patches",
                Role::DomainBuffer => "vertices",
                _ => "points",
            };
            for row in 0..p.indices.len() as u32 {
                for column in 0..p.columns as u32 {
                    let place = (p.register + row) * 4 + p.first_column + column;
                    let _ = write!(stores, "{memory}[at + {place}u] = as_type<uint>(o{}[{row}].{}); ", p.id, LETTERS[column as usize]);
                }
                let edges = match patch.map(|p| p.domain) {
                    Some(3) => 4,
                    Some(1) => 2,
                    _ => 3,
                };
                let first = match p.system {
                    semantic::EDGE_FACTOR => 0,
                    semantic::INSIDE_FACTOR => edges,
                    _ => continue,
                };
                let all = match edges {
                    4 => 6,
                    2 => 2,
                    _ => 4,
                };
                let _ = write!(stores, "factors[in_patch * {all}u + {}u] = half(o{}[{row}].x); ", first + row, p.id);
            }
        }
    }
    let is_geometry = shader.stage == Stage::Geometry;
    let (fields, finish) = if to_memory || is_geometry || shader.mesh.is_some() { Default::default() } else {
        handed_on(outputs, dual_source, if shader.stage == Stage::Pixel { packed } else { 0 })
    };
    let has_output = !fields.is_empty();
    let mut mesh_types = String::new();
    let epilogue = if let Some(mesh) = &shader.mesh {
        let (types, variables, end) = mesh_outputs(shader, mesh, shares(module, function));
        mesh_types = types;
        start = variables;
        format!("{{ {end}return; }}")
    } else if is_geometry {
        "{ counts[gs_invocation] = gs_index_slot; return; }".into()
    } else if has_output {
        format!("{{ Out out; {finish}return out; }}")
    } else if to_memory {
        format!("{{ {stores}return; }}")
    } else {
        "return;".into()
    };

    // --- Code ---

    // How resources are used is known only at the end, so the code is written twice.
    let mut known = BTreeMap::new();
    let first = write(shader, role, function, &flow, &epilogue, &known, false)?;
    let wants_locks = first.locks || first.without_result.iter().any(|id| has_name(&first.body, &format!("v{id}")));
    let is_changed = |(key, used): (&Key, &Use)| {
        let is_texture = matches!(first.whats[key], What::Texture(..)) && !first.sizes.contains(key);
        (is_texture && key.0 == Class::Access && (used.atomic || used.reads && used.writes)).then_some(*key)
    };
    let extra: Vec<Key> = first.uses.iter().filter_map(is_changed).skip(MOST_CHANGED).collect();
    if !extra.is_empty() || first.uses.values().any(|u| u.atomic || u.compares || u.wide) {
        let mut uses = first.uses.clone();
        extra.iter().for_each(|key| uses.get_mut(key).unwrap().by_table = true);
        drop(first);
        known = uses;
    }
    let mut w = write(shader, role, function, &flow, &epilogue, &known, wants_locks)?;
    if w.shares != [false; 2] {
        w.builtin("in_thread_index", "uint", "thread_index_in_threadgroup"); // the end of a mesh shader needs it
    }

    // --- Resources ---

    let mut bindings = Vec::new();
    let mut registers = Vec::new();
    let mut parameters = Vec::new();
    let (mut buffers, mut textures, mut samplers) = (0, 0, 0);
    let mut take = |next: &mut u32, kind, place: (u32, u32)| {
        *next += 1;
        bindings.push(Binding { kind, slot: registers.len() as u32, index: *next - 1, is_array: None });
        registers.push(place);
        *next - 1
    };
    // The sizes are passed in the order of the bindings.
    let sized = w.sizes.clone();
    for key in &sized {
        let name = fixed_name(*key);
        let (class, register, space) = *key;
        let (kind, constness) = if class == Class::Access { (Kind::UavBuffer, "") } else { (Kind::Buffer, "const ") };
        let at = take(&mut buffers, kind, (register, space));
        parameters.push(format!("{constness}device uint* {name} [[buffer({at})]]"));
    }
    for (key, used) in &w.uses {
        let name = fixed_name(*key);
        let (class, register, space) = *key;
        if used.counts {
            let at = take(&mut buffers, Kind::Counter, (register, space));
            parameters.push(format!("device uint* c{register}_{space} [[buffer({at})]]"));
        }
        match w.whats[key] {
            _ if sized.contains(key) => {}
            What::Constants => {
                let at = take(&mut buffers, Kind::Constants, (register, space));
                parameters.push(format!("constant uint4* {name} [[buffer({at})]]"));
            }
            What::Sampler => {
                let at = take(&mut samplers, Kind::Sampler, (register, space));
                parameters.push(format!("sampler {name} [[sampler({at})]]"));
            }
            What::Texture(shape, base) => {
                let is_access = class == Class::Access;
                let at = take(&mut textures, if is_access { Kind::UavTexture } else { Kind::Texture }, (register, space));
                let ty = texture_type(shape, used.base(base), used.compares, is_access.then_some(*used));
                parameters.push(format!("{ty} {name} [[texture({at})]]"));
            }
            What::Scene => {
                let at = take(&mut buffers, Kind::Scene, (register, space));
                parameters.push(format!("{SCENE} {name} [[buffer({at})]]"));
            }
            What::Raw | What::Structured(_) => {} // only its counter is used
        }
    }
    for (n, (class, place)) in w.tables.iter().enumerate() {
        let kind = match place {
            Some(_) => Kind::Table(*class),
            None => Kind::Heap(*class),
        };
        let at = take(&mut buffers, kind, place.unwrap_or((0, 0)));
        parameters.push(format!("constant ulong* h{n} [[buffer({at})]]"));
    }
    let memory: &[(Memory, &str)] = match (shader.stage, role) {
        (_, Role::Capture) => &[
            (Memory::Info, "constant uint* info"), (Memory::Vertices, "device uint* vertices"),
            (Memory::Indices, "const device ushort* indices"),
        ],
        (Stage::Hull, Role::Patch) => &[
            (Memory::Info, "constant uint* info"), (Memory::Vertices, "const device uint* vertices"),
            (Memory::Points, "const device uint* points"), (Memory::Patches, "device uint* patches"),
            (Memory::Factors, "device half* factors"),
        ],
        (Stage::Hull, _) => &[
            (Memory::Info, "constant uint* info"), (Memory::Vertices, "const device uint* vertices"),
            (Memory::Points, "device uint* points"),
        ],
        (Stage::Domain, Role::DomainBuffer) => &[
            (Memory::Info, "constant uint* info"), (Memory::Points, "const device uint* points"),
            (Memory::Patches, "const device uint* patches"), (Memory::Vertices, "device uint* vertices"),
            (Memory::Coordinates, "const device uint4* coordinates"),
        ],
        (Stage::Domain, _) => &[
            (Memory::Info, "constant uint* info"), (Memory::Points, "const device uint* points"),
            (Memory::Patches, "const device uint* patches"),
        ],
        (Stage::Geometry, _) => crate::msl::GEOMETRY_MEMORY,
        _ => &[],
    };
    for (which, text) in memory {
        let at = take(&mut buffers, Kind::Memory(*which), (0, 0));
        parameters.push(format!("{text} [[buffer({at})]]"));
    }
    if w.locks {
        let at = take(&mut buffers, Kind::Memory(Memory::Locks), (0, 0));
        parameters.push(format!("device atomic_uint* locks [[buffer({at})]]"));
    }
    // Where this thread finds its inputs and puts its outputs.
    const FIRST_VERTEX: &str = "    uint first_vertex = in_patch / info[3] * info[1] + in_patch % info[3] * info[4];\n";
    match (shader.stage, role) {
        (_, Role::Capture) => {
            start.insert_str(0, crate::msl::CAPTURE_START);
            parameters.push("uint2 in_grid [[thread_position_in_grid]]".into());
        }
        (Stage::Hull, Role::Patch) => {
            start.insert_str(0, FIRST_VERTEX);
            start.insert_str(0, "    uint in_patch = in_grid.x, at = in_patch * info[7];\n");
            parameters.push("uint2 in_grid [[thread_position_in_grid]]".into());
        }
        (Stage::Hull, _) => {
            start.insert_str(0, FIRST_VERTEX);
            start.insert_str(0, "    uint in_patch = in_grid.y, at = (in_patch * info[6] + in_grid.x) * info[5];\n");
            parameters.push("uint2 in_grid [[thread_position_in_grid]]".into());
        }
        (Stage::Domain, Role::DomainBuffer) => {
            start.insert_str(0, "    uint at = in_grid * info[0];\n");
            start.insert_str(0, "    uint in_instance = as_type<uint>(coordinates[in_grid].w);\n");
            let domain = patch.map_or(0, |p| p.domain);
            if domain == 3 {
                start.insert_str(0, "    float2 in_domain = as_type<float2>(coordinates[in_grid].xy);\n");
            } else if domain == 2 {
                start.insert_str(0, "    float3 in_domain = float3(in_xy, 1.0 - in_xy.x - in_xy.y);\n");
                start.insert_str(0, "    float2 in_xy = as_type<float2>(coordinates[in_grid].xy);\n");
            } else {
                start.insert_str(0, "    float2 in_domain = as_type<float2>(coordinates[in_grid].xy);\n");
            }
            start.insert_str(0, "    uint in_patch = coordinates[in_grid].z;\n");
            start.insert_str(0, "    if (coordinates[in_grid].z == ~0u) return;\n");
            parameters.push("uint in_grid [[thread_position_in_grid]]".into());
        }
        (Stage::Domain, _) => {
            let ty = if patch.is_some_and(|p| p.domain == 3) { "float2" } else { "float3" };
            parameters.push(format!("{ty} in_domain [[position_in_patch]]"));
            parameters.push("uint in_patch [[patch_id]]".into());
        }
        (Stage::Geometry, _) => {
            let gs = shader.gs.ok_or("a geometry shader does not describe itself")?;
            let corners = gs.input_vertices().ok_or("this geometry shader input primitive is not supported")?;
            let region = gs.index_region().ok_or("this geometry shader output is not supported")?;
            let registers = register_count(&shader.signature[0]).max(1);
            let own = crate::msl::geometry_start(gs, registers, corners, region);
            start.insert_str(0, &format!("    uint4 v[{corners}][{registers}] = {{}};\n{own}"));
            parameters.push("uint3 in_grid [[thread_position_in_grid]]".into());
        }
        _ => {}
    }
    if !sized.is_empty() || !w.leads.is_empty() {
        let at = take(&mut buffers, Kind::Sizes, (0, 0));
        for (n, b) in bindings.iter().filter(|b| b.kind.is_sized()).enumerate() {
            let (register, space) = registers[b.slot as usize];
            let class = if b.kind == Kind::UavTexture { Class::Access } else { Class::Resource };
            let key = (class, register, space);
            if matches!(b.kind, Kind::Texture | Kind::UavTexture) && w.leads.contains(&key) {
                start.insert_str(0, &format!("    uint {}_lead = sizes[{n}];\n", fixed_name(key)));
            }
        }
        parameters.push(format!("constant uint* sizes [[buffer({at})]]"));
    }
    for b in &mut bindings {
        let class = match b.kind {
            Kind::Texture => Class::Resource,
            Kind::UavTexture => Class::Access,
            _ => continue,
        };
        let (register, space) = registers[b.slot as usize];
        if let Some(What::Texture(shape, _)) = w.whats.get(&(class, register, space)) {
            b.is_array = shape.wants_array();
        }
    }
    if buffers > 31 || samplers > 16 || textures > 128 {
        return Err("the shader uses more resources than Metal allows".into());
    }

    // --- Inputs ---

    let mut inputs = String::new();
    for p in shader.signature[0].iter().filter(|_| patch.is_none() && !is_geometry) {
        let is_vertex = shader.stage == Stage::Vertex;
        let is_own = match p.system {
            semantic::VERTEX_ID | semantic::INSTANCE_ID => !is_vertex,
            semantic::POSITION | semantic::TARGET_ARRAY_INDEX | semantic::VIEWPORT_INDEX => is_vertex,
            semantic::IS_FRONT_FACE | semantic::SAMPLE_INDEX | semantic::PRIMITIVE_ID | semantic::COVERAGE => false,
            semantic::CLIP_DISTANCE | semantic::CULL_DISTANCE => false,
            _ => true,
        };
        let ty = p.base.name();
        let mut values = Vec::new();
        for (row, index) in p.indices.iter().enumerate().filter(|_| is_own) {
            if is_vertex {
                let register = p.register + row as u32;
                let _ = writeln!(inputs, "    {ty}4 a{register} [[attribute({register})]];");
                values.push(crate::msl::attribute(register, ty, packed));
                continue;
            }
            let how = match p.interpolation {
                _ if p.base != Base::F => "flat",
                1 => "flat",
                3 => "centroid_perspective",
                4 => "center_no_perspective",
                5 => "centroid_no_perspective",
                6 => "sample_perspective",
                7 => "sample_no_perspective",
                _ => "center_perspective",
            };
            let name = link_text(&p.name, *index);
            let _ = writeln!(inputs, "    {ty}4 {name} [[user({name}), {how}]];");
            values.push(format!("in.{name}"));
        }
        let _ = writeln!(start, "    {ty}4 i{}[{}] = {{{}}};", p.id, p.indices.len().max(1), values.join(", "));
    }
    for (name, (ty, attribute)) in &w.builtins {
        parameters.push(format!("{ty} {name} [[{attribute}]]"));
    }

    // --- Everything together ---

    let mut globals = String::from(SLOT);
    if w.body.contains("Query q") || parameters.iter().any(|p| p.starts_with(SCENE)) {
        globals.push_str(RAYS);
    }
    if !inputs.is_empty() {
        let _ = writeln!(globals, "struct In {{\n{inputs}}};");
        parameters.insert(0, "In in [[stage_in]]".into());
    }
    if has_output {
        let _ = writeln!(globals, "struct Out {{\n{fields}}};");
    }
    globals.push_str(&mesh_types);
    let mut defined = BTreeSet::new();
    if let Some(ty) = w.payload {
        w.define(ty, &mut defined, &mut globals)?;
        let constness = if shader.stage == Stage::Mesh { "const " } else { "" };
        parameters.push(format!("{constness}object_data {}& payload [[payload]]", w.declared(ty, "")?.trim()));
    }
    match shader.stage {
        Stage::Mesh => parameters.push("Mesh mesh".into()),
        Stage::Amplification => parameters.push("mesh_grid_properties grid".into()),
        _ => {}
    }
    declare_variables(&w, &mut defined, &mut globals, &mut start)?;
    let (kind, result): (String, &str) = match shader.stage {
        _ if to_memory => ("kernel".into(), "void"),
        Stage::Domain => {
            let p = patch.expect("it has been read before");
            let domain = if p.domain == 3 { "quad" } else { "triangle" };
            (format!("[[patch({domain}, {})]] vertex", p.inputs), if has_output { "Out" } else { "void" })
        }
        Stage::Vertex => ("vertex".into(), if has_output { "Out" } else { "void" }),
        Stage::Pixel => ("fragment".into(), if has_output { "Out" } else { "void" }),
        Stage::Mesh => ("[[mesh]]".into(), "void"),
        Stage::Amplification => ("[[object]]".into(), "void"),
        _ => ("kernel".into(), "void"),
    };
    let early = if shader.early_tests && shader.stage == Stage::Pixel { "[[early_fragment_tests]] " } else { "" };
    let waves = if ["long_", "bool_"].iter().any(|n| w.body.contains(n)) { WAVE_HELPERS } else { "" };
    let locks = if w.locks { LOCK_HELPERS } else { "" };
    let source = format!(
        "{HELPERS}{}{waves}{locks}{globals}{early}{kind} {result} {ENTRY}({}) {{\n{start}{}}}\n", crate::doubles::needed(&w.body), parameters.join(", "), w.body
    );
    Ok(Translated { source, bindings, threads: shader.threads, registers: Some(registers), stride })
}

/// How many registers come in and go out in memory.
pub fn registers(shader: &Shader) -> [u32; 2] {
    [register_count(&shader.signature[0]), register_count(&shader.signature[1])]
}
/// The vertex function that reads a domain shader's outputs from a captured buffer.
pub fn output_vertex(shader: &Shader, vertices_per_instance: Option<u32>) -> Result<String> {
    let parameters = &shader.signature[1];
    let registers = parameters.iter().filter(|p| p.register != u32::MAX)
        .map(|p| p.register + p.indices.len() as u32).max().unwrap_or(0);
    if registers == 0 {
        return Err("a shader has no outputs".into());
    }
    let at = match vertices_per_instance {
        Some(count) => format!("(vid + iid * {count}u) * {registers}u"),
        None => format!("vid * {registers}u"),
    };
    let (fields, finish) = vertex_output_fields(parameters, &at);
    let instance = if vertices_per_instance.is_some() { ", uint iid [[instance_id]]" } else { "" };
    Ok(format!(
        "{HELPERS}struct Out {{\n{fields}}};\nvertex Out {ENTRY}(const device uint* vertices [[buffer(0)]], uint vid [[vertex_id]]{instance}) {{\n    Out out;\n{finish}    return out;\n}}\n"
    ))
}
fn vertex_output_fields(parameters: &[Parameter], at: &str) -> (String, String) {
    let (mut fields, mut finish) = (String::new(), String::new());
    let mut clip = Vec::new();
    for p in parameters.iter().filter(|p| p.register != u32::MAX) {
        let ty = p.base.name();
        for (row, index) in p.indices.iter().enumerate() {
            let register = p.register + row as u32;
            let read = format!("((const device uint4*)vertices)[{at} + {register}u]");
            let first = LETTERS[p.first_column as usize];
            match p.system {
                semantic::POSITION => {
                    let _ = writeln!(fields, "    float4 position [[position, invariant]];");
                    let _ = writeln!(finish, "out.position = as_type<float4>({read});");
                }
                semantic::TARGET_ARRAY_INDEX => {
                    let _ = writeln!(fields, "    uint array_index [[render_target_array_index]];");
                    let _ = writeln!(finish, "out.array_index = {read}.{first};");
                }
                semantic::VIEWPORT_INDEX => {
                    let _ = writeln!(fields, "    uint viewport [[viewport_array_index]];");
                    let _ = writeln!(finish, "out.viewport = {read}.{first};");
                }
                semantic::CLIP_DISTANCE => {
                    clip.extend((0..p.columns).map(|c| {
                        let letter = LETTERS[p.first_column as usize + c];
                        format!("as_type<float>({read}.{letter})")
                    }));
                }
                _ => {
                    let name = link_text(&p.name, *index);
                    let value = if ty == "uint" { read } else { format!("as_type<{ty}4>({read})") };
                    let _ = writeln!(fields, "    {ty}4 {name} [[user({name})]];");
                    let _ = writeln!(finish, "out.{name} = {value};");
                }
            }
        }
    }
    if !clip.is_empty() {
        let _ = writeln!(fields, "    float clip [[clip_distance]] [{}];", clip.len());
        for (n, value) in clip.iter().enumerate() {
            let _ = writeln!(finish, "out.clip[{n}] = {value};");
        }
    }
    (fields, finish)
}

// --- Libraries ---

/// Where a shader for ray tracing finds something: in the root arguments of the program, or in
/// those that follow its identifier in a shader table if it `is_local`. Offsets count bytes.
#[derive(Clone, Copy, Debug)]
pub struct Found {
    pub is_local: bool,
    pub offset: u32,
    pub how: How,
}
#[derive(Clone, Copy, Debug)]
pub enum How {
    /// The numbers are there.
    Numbers,
    /// The address of a buffer is there.
    Address,
    /// The handle of a table is there, and this is the place in the table.
    Table(u32),
    /// The MTLResourceID of a sampler is there.
    Sampler,
}
/// The name of the kernel in `RAY_KERNEL`.
pub const RAY_START: &str = "start_rays";

/// What shaders for ray tracing have in common. `Dispatch` is what d3d12/player/structures.rs
/// writes, and starts like D3D12_DISPATCH_RAYS_DESC. Each identifier in a shader table has three
/// numbers in front: the places of functions in `shaders`, from 1 on. These are the closest hit,
/// the any hit and the intersection shader of a hit group, or only the first one for others.
const LIBRARY: &str = "\
template <typename T> struct To { T value; };
struct Context;
struct Dispatch {
    const device uchar* generation; ulong generation_size;
    const device uchar* miss; ulong miss_size, miss_stride;
    const device uchar* hit; ulong hit_size, hit_stride;
    const device uchar* callable; ulong callable_size, callable_stride;
    packed_uint3 size;
    uint flags;
    visible_function_table<void(thread Context&)> shaders;
    constant uchar* resources; ulong resources_start;
    constant uchar* samplers; ulong samplers_start;
};
struct Context {
    const device Dispatch* d;
    uint3 index;
    const device uchar* record;
    thread void* payload;
    thread void* attributes;
    const device Scene* scene;
    float3 origin, direction, object_origin, object_direction;
    float4x3 to_world, to_object;
    float least, t;
    uint flags, instance, id, geometry, primitive, kind;
    // What an any hit shader says: 1 to ignore the hit, 2 to end the search.
    uint answer;
    // For intersection shaders.
    bool is_opaque, is_found, ends;
    uint attributes_now[8], attributes_best[8];
    uint best_kind;
};
static void run(thread Context& c, const device uchar* record, uint which) {
    uint shader = ((const device uint*)record)[which];
    if (shader == 0u) return;
    c.record = record;
    c.d->shaders[shader - 1u](c);
}
static uint report(thread Context& c, float t, uint kind, const thread uint* attributes, uint words) {
    if (!(t >= c.least && t <= c.t)) return 0u;
    for (uint i = 0u; i < min(words, 8u); i++) c.attributes_now[i] = attributes[i];
    float before = c.t;
    c.t = t, c.kind = kind, c.attributes = c.attributes_now, c.answer = 0u;
    if (!c.is_opaque) run(c, c.record, 1u);
    if (c.answer == 1u) { c.t = before; return 0u; }
    for (uint i = 0u; i < 8u; i++) c.attributes_best[i] = c.attributes_now[i];
    c.best_kind = kind, c.is_found = true;
    c.ends = c.answer == 2u || (c.flags & 4u) != 0u;
    return c.ends ? 2u : 1u;
}
static void call_shader(thread Context& from, uint index, thread void* parameter) {
    if (!from.d->callable) return;
    Context c;
    c.d = from.d, c.index = from.index, c.payload = parameter;
    run(c, c.d->callable + c.d->callable_stride * index, 0u);
}
static void trace(thread Context& from, const device Scene* scene, uint flags, uint mask, uint add, uint times, uint miss,
                  float3 origin, float least, float3 direction, float most, thread void* payload) {
    using namespace raytracing;
    Context c;
    flags |= from.d->flags;
    c.d = from.d, c.index = from.index, c.payload = payload, c.scene = scene, c.flags = flags;
    c.origin = origin, c.direction = direction, c.least = least, c.t = most;
    c.object_origin = origin, c.object_direction = direction;
    const device uchar* hits = c.d->hit;
    if (scene && !is_null_instance_acceleration_structure(scene->structure)) {
        Query q;
        q.reset(ray(origin, direction, least, most), scene->structure, mask & 0xffu, ray_params(flags));
        float far = most;
        while (q.next()) {
            c.instance = q.get_candidate_instance_id(), c.id = q.get_candidate_user_instance_id();
            c.geometry = q.get_candidate_geometry_id(), c.primitive = q.get_candidate_primitive_id();
            c.object_origin = q.get_candidate_ray_origin(), c.object_direction = q.get_candidate_ray_direction();
            c.to_world = q.get_candidate_object_to_world_transform(), c.to_object = q.get_candidate_world_to_object_transform();
            const device uchar* record = hits + c.d->hit_stride * ((add & 15u) + (times & 15u) * c.geometry + scene->contributions[c.instance]);
            if (q.get_candidate_intersection_type() == intersection_type::triangle) {
                float2 where = q.get_candidate_triangle_barycentric_coord();
                c.t = q.get_candidate_triangle_distance();
                c.kind = q.is_candidate_triangle_front_facing() ? 0xfeu : 0xffu;
                c.attributes = &where, c.answer = 0u;
                if (hits) run(c, record, 1u);
                if (c.answer == 1u) continue;
                far = c.t;
                q.commit_triangle_intersection();
                if (c.answer == 2u) { q.abort(); break; }
            } else if (hits) {
                if (q.get_committed_intersection_type() != intersection_type::none) far = q.get_committed_distance();
                c.t = far, c.is_found = false, c.ends = false;
                c.is_opaque = (flags & 1u) != 0u || ((flags & 2u) == 0u && !q.is_candidate_non_opaque_bounding_box());
                run(c, record, 2u);
                if (c.is_found) q.commit_bounding_box_intersection(c.t);
                if (c.ends) { q.abort(); break; }
            }
        }
        intersection_type type = q.get_committed_intersection_type();
        if (type != intersection_type::none) {
            if (!hits || (flags & 8u) != 0u) return;
            c.instance = q.get_committed_instance_id(), c.id = q.get_committed_user_instance_id();
            c.geometry = q.get_committed_geometry_id(), c.primitive = q.get_committed_primitive_id();
            c.object_origin = q.get_committed_ray_origin(), c.object_direction = q.get_committed_ray_direction();
            c.to_world = q.get_committed_object_to_world_transform(), c.to_object = q.get_committed_world_to_object_transform();
            c.t = q.get_committed_distance();
            float2 where;
            if (type == intersection_type::triangle) {
                where = q.get_committed_triangle_barycentric_coord();
                c.kind = q.is_committed_triangle_front_facing() ? 0xfeu : 0xffu;
                c.attributes = &where;
            } else {
                c.kind = c.best_kind;
                c.attributes = c.attributes_best;
            }
            run(c, hits + c.d->hit_stride * ((add & 15u) + (times & 15u) * c.geometry + scene->contributions[c.instance]), 0u);
            return;
        }
    }
    c.t = most;
    if (c.d->miss) run(c, c.d->miss + c.d->miss_stride * (miss & 0xffffu), 0u);
}
";
/// Starts the first shader of each ray.
const RAY_KERNEL: &str = "\
kernel void start_rays(const device Dispatch& d [[buffer(0)]], uint3 at [[thread_position_in_grid]]) {
    if (any(at >= uint3(d.size))) return;
    Context c;
    c.d = &d, c.index = at;
    run(c, d.generation, 0u);
}
";
pub fn ray_kernel() -> String {
    format!("{HELPERS}{SLOT}{RAYS}{LIBRARY}{RAY_KERNEL}")
}

/// Writes a shader for ray tracing as a function with this name, which other ones can call.
pub fn translate_ray(shader: &Shader, name: &str, find: &dyn Fn(Class, u32, u32) -> Option<Found>) -> Result<String> {
    let module = &shader.module;
    let function = &module.functions[shader.main];
    if function.blocks.is_empty() {
        return Err("the shader has no code".into());
    }
    let flow = Flow::new(&function.blocks)?;
    let known = write(shader, Role::Usual, function, &flow, "return;", &BTreeMap::new(), false)?.uses;
    let mut w = write(shader, Role::Usual, function, &flow, "return;", &known, false)?;
    if let Some(name) = w.builtins.keys().next() {
        return Err(format!("{name} does not exist for rays"));
    }

    // --- Resources ---

    let mut start = String::from(
        "    const device uchar* arguments = (const device uchar*)(c.d + 1);\n    const device uchar* own = c.record + 32;\n"
    );
    let found = |class: Class, register: u32, space: u32| {
        find(class, register, space).ok_or_else(|| format!("{} is in no root signature", fixed_name((class, register, space))))
    };
    let place = |f: &Found| format!("({} + {}u)", if f.is_local { "own" } else { "arguments" }, f.offset);
    // Handles are places in an array of `descriptors::Slot`, which are half as large as entries.
    let table = |f: &Found, class: Class| {
        let heap = if class == Class::Sampler { "samplers" } else { "resources" };
        format!("(c.d->{heap} + (*(const device ulong*){} - c.d->{heap}_start) * 2ul)", place(f))
    };
    let slot = |f: &Found, class: Class, n: u32, ty: &str| format!("((constant {}<{ty}>*){})[{n}u]", slot_type(ty), table(f, class));
    let mut sizes = Vec::new();
    for key in &w.sizes {
        sizes.push(match found(key.0, key.1, key.2)? {
            f @ Found { how: How::Table(n), .. } => format!("uint({}.size)", slot(&f, key.0, n, "ulong")),
            // Nobody knows the size.
            _ => "0x3fffffffu".into(),
        });
    }
    if !sizes.is_empty() {
        let _ = writeln!(start, "    uint sizes[] = {{{}}};", sizes.join(", "));
    }
    for (key, used) in &w.uses {
        let (class, register, space) = *key;
        let (name, f) = (fixed_name(*key), found(class, register, space)?);
        let is_access = class == Class::Access;
        if used.counts {
            let How::Table(n) = f.how else { return Err("a counter without a descriptor".into()) };
            let _ = writeln!(start, "    device uint* c{register}_{space} = {}.other;", slot(&f, class, n, "ulong"));
        }
        let what = w.whats[key];
        let is_words = w.sizes.contains(key);
        let ty = match what {
            _ if is_words => if is_access { "device uint*" } else { "const device uint*" }.into(),
            What::Constants if matches!(f.how, How::Table(_)) => "constant uint4*".into(),
            What::Constants => "const device packed_uint4*".into(),
            What::Sampler => "sampler".into(),
            What::Texture(shape, base) => texture_type(shape, used.base(base), used.compares, is_access.then_some(*used)),
            What::Scene => SCENE.to_string(),
            What::Raw | What::Structured(_) => continue, // only its counter is used
        };
        let value = match f.how {
            How::Table(n) if is_words && matches!(what, What::Texture(..)) => format!("{}.other", slot(&f, class, n, &ty)),
            How::Table(n) => format!("{}.value", slot(&f, class, n, &ty)),
            How::Numbers => format!("({ty}){}", place(&f)),
            How::Address | How::Sampler => format!("((const device To<{ty}>*){})->value", place(&f)),
        };
        let _ = writeln!(start, "    {ty} {name} = {value};");
        if w.leads.contains(key) {
            let How::Table(n) = f.how else { return Err("a buffer of texels without a descriptor".into()) };
            let _ = writeln!(start, "    uint {name}_lead = uint({}.lead);", slot(&f, class, n, "ulong"));
        }
    }
    for (n, (class, first)) in w.tables.iter().enumerate() {
        let text = match first {
            Some((register, space)) => {
                let f = found(*class, *register, *space)?;
                let How::Table(at) = f.how else { return Err("an index without a table".into()) };
                format!("({} + {}ul)", table(&f, *class), at * 32)
            }
            None if *class == Class::Sampler => "c.d->samplers".into(),
            None => "c.d->resources".into(),
        };
        let _ = writeln!(start, "    constant ulong* h{n} = (constant ulong*){text};");
    }

    // --- Everything together ---

    let mut globals = format!("{SLOT}{RAYS}{LIBRARY}");
    let mut defined = BTreeSet::new();
    for (ty, name) in w.arguments.iter().zip(["payload", "attributes"]) {
        w.define(*ty, &mut defined, &mut globals)?;
        let text = w.declared(*ty, "")?;
        let text = text.trim();
        let _ = writeln!(start, "    thread {text}& {name} = *(thread {text}*)c.{name};");
    }
    declare_variables(&w, &mut defined, &mut globals, &mut start)?;
    let body = std::mem::take(&mut w.body);
    let doubles = crate::doubles::needed(&body);
    Ok(format!("{HELPERS}{doubles}{globals}[[visible]] void {name}(thread Context& c) {{\n{start}{body}}}\n"))
}
/// Writes the variables of a module, and the types of everything in memory.
fn declare_variables(w: &Writer, defined: &mut BTreeSet<TypeId>, globals: &mut String, start: &mut String) -> Result {
    const SHARED: u32 = 3;
    for (n, v) in w.module.variables.iter().enumerate() {
        let name = format!("g{n}");
        if v.space == SHARED {
            w.define(v.ty, defined, globals)?;
            let _ = writeln!(start, "    threadgroup {};", w.declared(v.ty, &name)?);
            continue;
        }
        // The descriptions of resources are variables too, and nothing uses them.
        let (Some(value), Ok(text)) = (v.value, w.declared(v.ty, &name)) else { continue };
        let Some(Value::Constant(ty, constant)) = w.module.values.get(value) else { continue };
        w.define(v.ty, defined, globals)?;
        let value = w.literal(*ty, constant)?;
        if w.changed.contains(&n) {
            let _ = writeln!(start, "    {text} = {value};");
        } else {
            let _ = writeln!(globals, "constant {text} = {value};");
        }
    }
    for i in w.function.blocks.iter().flatten() {
        if let Operation::Allocate(ty) = i.operation {
            w.define(ty, defined, globals)?;
        }
    }
    if w.body.contains("leave = ") {
        start.push_str("    uint leave = 0u; bool again = false;\n");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same for all shaders of a library, with everything in tables.
    fn compile_library(container: &[u8]) -> Result<usize> {
        crate::metal::compile(&ray_kernel(), RAY_START)?;
        let all = parse_library(container)?;
        for (name, shader) in &all {
            let find = |class, register, space| {
                let how = if class == Class::Constants { How::Numbers } else { How::Table(register) };
                Some(Found { is_local: space == 3, offset: 16, how })
            };
            let source = translate_ray(shader, "tested", &find).map_err(|e| format!("{name}: {e}"))?;
            crate::metal::compile(&source, "tested").map_err(|e| format!("{name}: {e}\n{source}"))?;
        }
        Ok(all.len())
    }

    /// The vertex function that reads a domain shader's outputs must compile.
    #[test]
    fn output_vertex_compiles() {
        if crate::metal::device().is_none() {
            return; // a virtual machine
        }
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/exe/dxil");
        for name in ["ds_triangle", "ds_triangle_66", "ds_quad", "ds_quad_66"] {
            let container = std::fs::read(format!("{folder}/{name}.dxil")).unwrap();
            let shader = parse(&container).unwrap();
            let source = output_vertex(&shader, None).unwrap();
            if let Err(e) = crate::metal::compile(&source, ENTRY) {
                panic!("{name}: {e}\n{source}");
            }
        }
    }

    /// Metal must accept what comes out for all shaders in tests/exe/dxil.
    #[test]
    fn metal_accepts_them() {
        if crate::metal::device().is_none() {
            return; // a virtual machine
        }
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../tests/exe/dxil");
        let mut problems = Vec::new();
        let mut count = 0;
        for file in std::fs::read_dir(folder).unwrap() {
            let path = file.unwrap().path();
            let container = std::fs::read(&path).unwrap();
            count += 1;
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if name.starts_with("lib_") {
                match compile_library(&container) {
                    Ok(shaders) => {
                        let expected = if name.contains("subobjects") {
                            2
                        } else if name.contains("functions") {
                            1
                        } else {
                            8
                        };
                        assert_eq!(shaders, expected);
                    }
                    Err(e) => problems.push(format!("{path:?}: {e}")),
                }
                continue;
            }
            let shader = parse(&container).unwrap_or_else(|e| panic!("{path:?}: {e}"));
            let roles: &[Role] = match shader.stage {
                // Without a position it only works before a geometry shader.
                Stage::Vertex if shader.place("SV_Position", 0).is_none() => &[Role::Capture],
                Stage::Vertex => &[Role::Usual, Role::Capture],
                Stage::Hull => &[Role::Usual, Role::Patch],
                Stage::Domain if shader.patch.is_some_and(|p| p.domain == 1) => &[Role::DomainBuffer],
                _ => &[Role::Usual],
            };
            for role in roles {
                let result = translate(&shader, *role, 0).and_then(|t| {
                    crate::metal::compile(&t.source, ENTRY).map_err(|e| format!("{e}\n{}", t.source))
                });
                problems.extend(result.err().map(|e| format!("{path:?} as {role:?}: {e}")));
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n\n"));
        assert!(count >= 17);
    }
}
