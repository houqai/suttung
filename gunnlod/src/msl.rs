//! Translates shaders to the Metal Shading Language.
//!
//! The registers of Direct3D have no type, so they are vectors of `uint` here, and each
//! instruction reinterprets the bits as it needs them. The Metal compiler removes that again.
use crate::dxbc::{system, Component, Element, File, Instruction, Operand, Shader, Stage};
use crate::op::*;
use std::collections::BTreeMap;
use std::fmt::Write;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Kind {
    Constants,
    Texture,
    Sampler,
    /// A raw or structured buffer.
    Buffer,
    UavTexture,
    UavBuffer,
    /// The hidden counter of a structured buffer.
    Counter,
    /// A number for each `Buffer`, `UavBuffer`, `Texture` and `UavTexture` binding in their order: the size of a buffer in
    /// units of 4 bytes, and for a texture how many texels come before the view, see `resource::texels_before`.
    Sizes,
    /// What rays are tested against: a buffer with a `Header` of d3d12/rays.rs.
    Scene,
    /// Descriptors in memory, from the one for the slot on.
    Table(crate::dxil::Class),
    /// All descriptors of the current heap.
    Heap(crate::dxil::Class),
    /// What stages hand to each other in memory.
    Memory(Memory),
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Memory {
    /// Numbers of a draw: the size of a vertex, the vertices of an instance, the kind of indices
    /// (none, 16 or 32 bits), the patches of an instance, the vertices of a patch, the size of a
    /// point, the points of a patch, and the size of what is the same for a patch. Sizes are in
    /// units of 4 bytes.
    Info,
    /// Of the program.
    Indices,
    /// How many complete primitives each geometry shader invocation wrote.
    Counts,
    Vertices,
    Points,
    Patches,
    /// How finely Metal divides each patch.
    Factors,
    /// Domain coordinates that a tessellated draw hands to, or takes from, memory.
    Coordinates,
    /// Which patch each input primitive came from. Direct3D keeps the same primitive number for
    /// all primitives of one patch.
    PrimitiveIds,
    /// For `dxil::LOCK_HELPERS`. All shaders share them.
    Locks,
}
impl Kind {
    /// Whether `Sizes` has a number for it.
    pub fn is_sized(self) -> bool {
        matches!(self, Kind::Buffer | Kind::UavBuffer | Kind::Texture | Kind::UavTexture)
    }
}
/// What a shader is translated for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    Usual,
    /// The second output of a pixel shader is mixed with the first one instead of going to a target.
    DualSource,
    /// A vertex shader writes to memory, in the order of the indices.
    Capture,
    /// The part of a hull shader that runs once for a patch.
    Patch,
    /// A domain shader writes to memory, one thread for each tessellated point.
    DomainBuffer,
    /// A domain shader writes its outputs for every corner that Metal's tessellator makes.
    DomainCapture,
}
/// The start of a vertex shader that writes to memory.
pub const CAPTURE_START: &str = "\
    uint at = (in_grid.y * info[1] + in_grid.x) * info[0];
    uint in_vertex = info[2] == 0u ? in_grid.x : info[2] == 1u ? uint(indices[in_grid.x]) : ((const device uint*)indices)[in_grid.x];
";
/// The start of a hull shader phase, which finds its input patch.
pub const HULL_START: &str = "\
    uint patch_global = in_grid.y;
    uint first_vertex = (patch_global / info[3]) * info[1] + (patch_global % info[3]) * info[4];
";
/// A resource that the shader uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Binding {
    pub kind: Kind,
    /// The slot in Direct3D.
    pub slot: u32,
    /// The index in Metal: of a buffer, a texture or a sampler.
    pub index: u32,
    /// Of a texture with two dimensions: whether the shader has declared an array.
    pub is_array: Option<bool>,
}

#[derive(Debug)]
pub struct Translated {
    pub source: String,
    pub bindings: Vec<Binding>,
    pub threads: [u32; 3],
    /// The register and the space of each slot, if the slots have been numbered here.
    pub registers: Option<Vec<(u32, u32)>>,
    /// The size of the outputs in memory, in units of 4 bytes.
    pub stride: u32,
}
/// The name of the translated function.
pub const ENTRY: &str = "translated";
/// In the first token of an instruction: its result is moved into the range from 0 to 1.
const SATURATE: u32 = 1 << 13;

#[derive(Clone, Copy, PartialEq)]
enum Type {
    F,
    I,
    U,
}
use Type::*;
impl Type {
    fn name(self, n: usize) -> String {
        let base = match self {
            F => "float",
            I => "int",
            U => "uint",
        };
        if n == 1 { base.into() } else { format!("{base}{n}") }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Shape {
    Buffer,
    D1,
    D1Array,
    D2,
    D2Array,
    Multi,
    MultiArray,
    D3,
    Cube,
    CubeArray,
}
use Shape::*;
impl Shape {
    /// Of the shapes that are a texture with two dimensions to Metal, whether it is an array of them.
    pub fn wants_array(self) -> Option<bool> {
        match self {
            D1 | D2 => Some(false),
            D1Array | D2Array => Some(true),
            _ => None,
        }
    }
    fn from_token(token: u32) -> Result<Shape> {
        Ok(match token >> 11 & 31 {
            1 => Buffer,
            2 => D1,
            3 => D2,
            4 => Multi,
            5 => D3,
            6 => Cube,
            7 => D1Array,
            8 => D2Array,
            9 => MultiArray,
            10 => CubeArray,
            other => return Err(format!("unknown kind of texture {other}")),
        })
    }
    /// Metal cannot do much with 1D textures, so they are 2D ones with a height of 1.
    pub fn metal(self) -> &'static str {
        match self {
            Buffer => "_buffer",
            D1 | D2 => "2d",
            D1Array | D2Array => "2d_array",
            Multi => "2d_ms",
            MultiArray => "2d_ms_array",
            D3 => "3d",
            Cube => "cube",
            CubeArray => "cube_array",
        }
    }
    pub fn is_array(self) -> bool {
        matches!(self, D1Array | D2Array | MultiArray | CubeArray)
    }
    fn is_1d(self) -> bool {
        matches!(self, D1 | D1Array)
    }
    /// How many numbers a position has, without the index in an array.
    pub fn dimensions(self) -> usize {
        match self {
            Buffer | D1 | D1Array => 1,
            D2 | D2Array | Multi | MultiArray => 2,
            D3 | Cube | CubeArray => 3,
        }
    }
}

/// What a shader resource or an unordered access view is.
#[derive(Clone, Copy)]
enum Resource {
    Typed { shape: Shape, ty: Type, depth: bool },
    Raw,
    Structured { stride: u32 },
}
/// What a geometry shader needs to write emitted vertices and their indices.
#[derive(Clone, Copy)]
struct GeometryInfo {
    registers: u32,
    output: u32,
}

struct Writer {
    stage: Stage,
    role: Role,
    /// The tessellation domain: 2 triangles, 3 quads.
    domain: u32,
    geometry: Option<GeometryInfo>,
    body: String,
    indent: usize,
    next: usize,
    resources: BTreeMap<u32, Resource>,
    uavs: BTreeMap<u32, Resource>,
    /// Sizes and strides of memory shared by a thread group. Raw memory has a stride of 0.
    shared: BTreeMap<u32, (u32, u32)>,
    /// The place of each buffer in the list of sizes.
    sizes: BTreeMap<(Kind, u32), usize>,
    epilogue: String,
    /// For each `switch` around the current place: whether the block of a case is open.
    switches: Vec<bool>,
}

type Result<T = ()> = std::result::Result<T, String>;

const LETTERS: [char; 4] = ['x', 'y', 'z', 'w'];
fn letters(components: &[usize]) -> String {
    components.iter().map(|c| LETTERS[*c]).collect()
}
fn components(mask: u8) -> Vec<usize> {
    (0..4).filter(|i| mask >> i & 1 != 0).collect()
}
/// Repeats a scalar. A constructor with one argument does that.
fn splat(ty: Type, n: usize, scalar: &str) -> String {
    if n == 1 { scalar.into() } else { format!("{}({scalar})", ty.name(n)) }
}

impl Writer {
    fn line(&mut self, text: &str) {
        let _ = writeln!(self.body, "{:1$}{text}", "", self.indent * 4);
    }
    fn temporary(&mut self) -> String {
        self.next += 1;
        format!("t_{}", self.next)
    }

    // --- Operands ---

    fn index(&self, operand: &Operand, i: usize) -> Result<String> {
        let index = operand.index.get(i).ok_or("an operand without an index")?;
        Ok(match &index.relative {
            None => index.offset.to_string(),
            Some(r) => format!("{} + {}", index.offset, self.source(r, U, &[0])?),
        })
    }
    /// The register of an operand, as an expression of type uint4.
    fn register(&self, o: &Operand) -> Result<String> {
        Ok(match o.file {
            File::Temp => format!("r{}", o.register()),
            File::Input if self.stage == Stage::Hull => {
                let cp = self.index(o, 0)?;
                let register = self.index(o, 1)?;
                format!(
                    "((const device uint4*)vertices)[((first_vertex + ({cp})) * info[0] + ({register}) * 4u) / 4u]"
                )
            }
            File::Input if self.stage == Stage::Geometry => {
                let vertex = self.index(o, 0)?;
                let register = self.index(o, 1)?;
                format!("v[{}][{}]", vertex, register)
            }
            File::Other(22) | File::Other(23) | File::Other(24) if self.stage == Stage::Hull => {
                "uint4(in_grid.x)".into()
            }
            File::Other(25) if self.stage == Stage::Hull => {
                let cp = self.index(o, 0)?;
                let register = self.index(o, 1)?;
                format!(
                    "((const device uint4*)vertices)[((first_vertex + ({cp})) * info[0] + ({register}) * 4u) / 4u]"
                )
            }
            File::Other(26) if self.stage == Stage::Hull => {
                let cp = self.index(o, 0)?;
                let register = self.index(o, 1)?;
                format!(
                    "((const device uint4*)points)[((in_grid.y * info[5] + ({cp})) * info[6] + ({register}) * 4u) / 4u]"
                )
            }
            File::Other(27) if self.stage == Stage::Hull => {
                let register = self.index(o, 0)?;
                format!("((const device uint4*)patches)[(in_grid.y * info[7] + ({register}) * 4u) / 4u]")
            }
            File::Other(25) if self.stage == Stage::Domain => {
                let cp = self.index(o, 0)?;
                let register = self.index(o, 1)?;
                format!(
                    "((const device uint4*)points)[((in_patch * info[5] + ({cp})) * info[6] + ({register}) * 4u) / 4u]"
                )
            }
            File::Other(27) if self.stage == Stage::Domain => {
                let register = self.index(o, 0)?;
                format!("((const device uint4*)patches)[(in_patch * info[7] + ({register}) * 4u) / 4u]")
            }
            File::Other(28) if self.stage == Stage::Domain => match self.domain {
                1 => "uint4(as_type<uint2>(in_domain), 0u, 0u)".into(),
                2 => "uint4(as_type<uint3>(in_domain), 0u)".into(),
                3 => "uint4(as_type<uint2>(in_domain), 0u, 0u)".into(),
                other => return Err(format!("the tessellation domain {other} is not supported")),
            },
            File::Input => format!("v[{}]", self.index(o, 0)?),
            File::Output => format!("o[{}]", self.index(o, 0)?),
            File::IndexableTemp => format!("x{}[{}]", o.register(), self.index(o, 1)?),
            File::ConstantBuffer => format!("cb{}[{}]", o.register(), self.index(o, 1)?),
            File::ImmediateConstantBuffer => format!("icb[{}]", self.index(o, 0)?),
            File::OutputDepth | File::OutputDepthGreaterEqual | File::OutputDepthLessEqual => "o_depth".into(),
            File::OutputCoverage => "o_coverage".into(),
            File::InputCoverage => "v_coverage".into(),
            // Direct3D resets the primitive number for each instance.
            File::PrimitiveId if self.stage == Stage::Hull => "uint4(in_grid.y % info[3])".into(),
            File::PrimitiveId if self.stage == Stage::Geometry => "uint4(primitive_ids[in_grid.x])".into(),
            File::PrimitiveId if self.stage == Stage::Domain => "uint4(in_patch % info[3])".into(),
            File::Other(37) if self.stage == Stage::Geometry => "uint4(in_grid.z)".into(),
            File::PrimitiveId => "v_primitive".into(),
            File::ThreadId => "v_thread".into(),
            File::ThreadGroupId => "v_group".into(),
            File::ThreadIdInGroup => "v_thread_in_group".into(),
            File::ThreadIndexInGroup => "v_thread_index".into(),
            other => return Err(format!("an operand of the kind {other:?} is not supported")),
        })
    }
    /// The chosen components of a source, before its swizzle, as a vector of a type.
    fn source(&self, o: &Operand, ty: Type, wanted: &[usize]) -> Result<String> {
        let from: Vec<usize> = wanted.iter().map(|c| o.swizzle[*c] as usize).collect();
        let n = from.len();
        let mut text = if o.file == File::Immediate {
            let numbers: Vec<String> = from.iter().map(|c| format!("{:#x}u", o.immediate[*c])).collect();
            if n == 1 { numbers[0].clone() } else { format!("uint{n}({})", numbers.join(", ")) }
        } else {
            format!("{}.{}", self.register(o)?, letters(&from))
        };
        if ty != U {
            text = format!("as_type<{}>({text})", ty.name(n));
        }
        if o.absolute {
            text = format!("abs({text})");
        }
        if o.negate {
            text = if ty == U { format!("(0u - {text})") } else { format!("(-{text})") };
        }
        Ok(text)
    }
    /// What an instruction moves. It may be a whole number, and as a float that is so small that Metal may make it 0.
    fn bits(&self, o: &Operand, wanted: &[usize]) -> Result<String> {
        if o.negate || o.absolute {
            return Ok(format!("as_type<{}>({})", U.name(wanted.len()), self.source(o, F, wanted)?));
        }
        self.source(o, U, wanted)
    }
    fn moved(&mut self, i: &Instruction, dest: &Operand, bits: &str) -> Result {
        if i.token & SATURATE != 0 {
            let n = components(dest.mask).len();
            return self.result(i, dest, F, &format!("as_type<{}>({bits})", F.name(n)));
        }
        self.store(dest, U, bits)
    }
    /// Writes a value that has as many components as the mask of the destination.
    fn store(&mut self, o: &Operand, ty: Type, value: &str) -> Result {
        if o.file == File::Null {
            return Ok(());
        }
        let to = components(o.mask);
        let value = if ty == U { value.into() } else { format!("as_type<{}>({value})", U.name(to.len())) };
        let text = format!("{}.{} = {value};", self.register(o)?, letters(&to));
        self.line(&text);
        if self.stage == Stage::Hull && self.role == Role::Patch && o.file == File::Output {
            let at = self.index(o, 0)?;
            let mark = match to.len() {
                1 => "~0u",
                2 => "uint2(~0u)",
                3 => "uint3(~0u)",
                _ => "uint4(~0u)",
            };
            self.line(&format!("ow[{at}].{} = {mark};", letters(&to)));
        }
        Ok(())
    }
    /// Writes the current output registers and an index for the vertex, or ends a strip.
    fn geometry_emit(&mut self, i: &Instruction) -> Result {
        let geometry = self.geometry.ok_or("a geometry shader has no output description")?;
        let stream = i.operands.iter().find(|operand| operand.file == File::Other(16)).map_or(0, Operand::register);
        self.line(&format!("if (gs_stream == {stream}u) {{"));
        self.indent += 1;
        if i.op == CUT || i.op == CUT_STREAM {
            self.line("gs_strip = 0u;");
            self.indent -= 1;
            self.line("}");
            return Ok(());
        }
        self.line("gs_slot = gs_base + gs_emitted;");
        for register in 0..geometry.registers {
            let text = format!(
                "((device uint4*)points)[gs_slot * {}u + {register}u] = o[{register}];", geometry.registers
            );
            self.line(&text);
        }
        let lines = emitted(geometry.output).ok_or("this geometry shader output is not supported")?;
        lines.iter().for_each(|text| self.line(text));
        if i.op == EMITTHENCUT || i.op == EMITTHENCUT_STREAM {
            self.line("gs_strip = 0u;");
        }
        self.indent -= 1;
        self.line("}");
        Ok(())
    }
    /// Stores the result of an arithmetic instruction, which may ask for the range from 0 to 1.
    fn result(&mut self, i: &Instruction, o: &Operand, ty: Type, value: &str) -> Result {
        if ty == F && i.token & SATURATE != 0 {
            return self.store(o, F, &format!("saturate({value})"));
        }
        self.store(o, ty, value)
    }

    /// The bits of a number of type double: the first two components after the swizzle, or the last two.
    fn double(&self, o: &Operand, half: usize) -> Result<String> {
        let plain = Operand { absolute: false, negate: false, ..o.clone() };
        let mut text = format!("as_type<ulong>({})", self.source(&plain, U, &[half * 2, half * 2 + 1])?);
        if o.absolute {
            text = format!("f64_abs({text})");
        }
        if o.negate {
            text = format!("f64_neg({text})");
        }
        Ok(text)
    }
    /// Instructions for numbers of type double, see doubles.rs.
    fn doubles(&mut self, i: &Instruction) -> Result {
        let (dest, sources) = i.operands.split_first().ok_or("an instruction without operands")?;
        if dest.file == File::Null {
            return Ok(());
        }
        let is_narrow = matches!(i.op, DEQ | DGE | DLT | DNE | DTOF | DTOI | DTOU);
        let mut parts = Vec::new();
        // Results of 32 bits take the numbers in their order, those of 64 bits the ones at the same place.
        let halves: Vec<usize> = if is_narrow {
            (0..components(dest.mask).len().min(2)).collect()
        } else {
            (0..2).filter(|h| dest.mask >> (h * 2) & 3 != 0).collect()
        };
        for half in halves {
            let d = |n: usize| self.double(sources.get(n).ok_or("too few operands")?, half);
            let single = |ty| self.source(sources.first().ok_or("too few operands")?, ty, &[half]);
            let mut value = match i.op {
                DADD => format!("f64_add({}, {})", d(0)?, d(1)?),
                DMUL => format!("f64_mul({}, {})", d(0)?, d(1)?),
                DDIV => format!("f64_div({}, {})", d(0)?, d(1)?),
                DMAX => format!("f64_max({}, {})", d(0)?, d(1)?),
                DMIN => format!("f64_min({}, {})", d(0)?, d(1)?),
                DFMA => format!("f64_fma({}, {}, {})", d(0)?, d(1)?, d(2)?),
                DRCP => format!("f64_div(0x3ff0000000000000ul, {})", d(0)?),
                DMOV => d(0)?,
                DMOVC => format!("({} != 0u ? {} : {})", single(U)?, d(1)?, d(2)?),
                FTOD => format!("f64_from_float({})", single(F)?),
                ITOD => format!("f64_from_long(long({}))", single(I)?),
                UTOD => format!("f64_from_ulong(ulong({}))", single(U)?),
                DEQ => format!("(f64_eq({}, {}) ? ~0u : 0u)", d(0)?, d(1)?),
                DNE => format!("(f64_eq({}, {}) ? 0u : ~0u)", d(0)?, d(1)?),
                DLT => format!("(f64_lt({}, {}) ? ~0u : 0u)", d(0)?, d(1)?),
                DGE => format!("(f64_le({}, {}) ? ~0u : 0u)", d(1)?, d(0)?),
                DTOF if i.token & SATURATE != 0 => format!("as_type<uint>(saturate(f64_to_float({})))", d(0)?),
                DTOF => format!("as_type<uint>(f64_to_float({}))", d(0)?),
                DTOI => format!("uint(f64_to_int({}))", d(0)?),
                _ => format!("f64_to_uint({})", d(0)?),
            };
            if !is_narrow {
                if i.token & SATURATE != 0 {
                    value = format!("f64_saturate({value})");
                }
                value = format!("as_type<uint2>({value})");
            }
            parts.push(value);
        }
        let value = match &parts[..] {
            [one] if !is_narrow || components(dest.mask).len() == 1 => one.clone(),
            [one] => splat(U, components(dest.mask).len(), one),
            _ => format!("uint{}({})", components(dest.mask).len(), parts.join(", ")),
        };
        self.store(dest, U, &value)
    }
    /// `f` gets the sources, with the components that the destination needs.
    fn compute(&mut self, i: &Instruction, from: Type, to: Type, f: impl Fn(&[String], usize) -> String) -> Result {
        let (dest, sources) = i.operands.split_first().ok_or("an instruction without operands")?;
        if dest.file == File::Null {
            return Ok(());
        }
        let wanted = components(dest.mask);
        let sources: Vec<String> = sources.iter().map(|s| self.source(s, from, &wanted)).collect::<Result<_>>()?;
        self.result(i, dest, to, &f(&sources, wanted.len()))
    }
    fn call(&mut self, i: &Instruction, from: Type, to: Type, function: &str) -> Result {
        self.compute(i, from, to, |s, _| format!("{function}({})", s.join(", ")))
    }
    fn binary(&mut self, i: &Instruction, ty: Type, operator: &str) -> Result {
        self.compute(i, ty, ty, |s, _| format!("{} {operator} {}", s[0], s[1]))
    }
    /// The result is all ones or all zeros.
    fn compare(&mut self, i: &Instruction, ty: Type, operator: &str) -> Result {
        self.compute(i, ty, U, |s, n| {
            let t = U.name(n);
            format!("select({t}(0u), {t}(~0u), {} {operator} {})", s[0], s[1])
        })
    }
    /// For helper functions that only exist for single numbers.
    fn each(&mut self, i: &Instruction, from: Type, to: Type, function: &str) -> Result {
        let (dest, sources) = i.operands.split_first().ok_or("an instruction without operands")?;
        let wanted = components(dest.mask);
        let mut parts = Vec::new();
        for c in &wanted {
            let args: Vec<String> = sources.iter().map(|s| self.source(s, from, &[*c])).collect::<Result<_>>()?;
            parts.push(format!("{function}({})", args.join(", ")));
        }
        let value = if parts.len() == 1 { parts.remove(0) } else { format!("{}({})", to.name(parts.len()), parts.join(", ")) };
        self.result(i, dest, to, &value)
    }
    /// For instructions with two results. All sources are read before the first one is written.
    fn two(&mut self, i: &Instruction, ty: Type, results: [&str; 2]) -> Result {
        let [first, second, sources @ ..] = &i.operands[..] else { return Err("too few operands".into()) };
        let mut names = Vec::new();
        for s in sources {
            let name = self.temporary();
            let text = format!("{} {name} = {};", ty.name(4), self.source(s, ty, &[0, 1, 2, 3])?);
            self.line(&text);
            names.push(name);
        }
        for (dest, formula) in [(first, results[0]), (second, results[1])] {
            if dest.file == File::Null {
                continue;
            }
            // The formula names the sources $0, $1 and so on.
            let value = names.iter().enumerate().fold(formula.to_string(), |f, (n, name)| f.replace(&format!("${n}"), name));
            let value = format!("({value}).{}", letters(&components(dest.mask)));
            self.result(i, dest, ty, &value)?;
        }
        Ok(())
    }
    fn condition(&self, i: &Instruction) -> Result<String> {
        const NOT_ZERO: u32 = 1 << 18;
        let o = i.operands.last().ok_or("a condition without an operand")?;
        Ok(format!("{} {} 0u", self.source(o, U, &[0])?, if i.token & NOT_ZERO != 0 { "!=" } else { "==" }))
    }

    // --- Textures ---

    fn typed(&self, o: &Operand) -> Result<(Shape, Type, bool)> {
        let map = if o.file == File::Uav { &self.uavs } else { &self.resources };
        match map.get(&o.register()) {
            Some(Resource::Typed { shape, ty, depth }) => Ok((*shape, *ty, *depth)),
            _ => Err("a texture was not declared".into()),
        }
    }
    /// The position in a texture for sampling, with the index in an array.
    fn position(&self, o: &Operand, shape: Shape, offset: Option<&str>) -> Result<String> {
        let n = shape.dimensions();
        let mut at = self.source(o, F, &[0, 1, 2][..n])?;
        if shape.is_1d() {
            at = format!("float2({at}, 0.5)");
        }
        if let Some(offset) = offset {
            at = format!("{at} + {offset}");
        }
        if shape.is_array() {
            let _ = write!(at, ", uint(max(rint({}), 0.0))", self.source(o, F, &[n])?);
        }
        Ok(at)
    }
    fn offset(&self, i: &Instruction, shape: Shape) -> String {
        let [x, y, z] = i.offset;
        match shape {
            _ if i.offset == [0; 3] => String::new(),
            D3 => format!(", int3({x}, {y}, {z})"),
            Cube | CubeArray => String::new(),
            _ if shape.is_1d() => format!(", int2({x}, 0)"),
            _ => format!(", int2({x}, {y})"),
        }
    }
    /// Stores what a texture has returned: four components, or one for a depth texture.
    fn texel(&mut self, i: &Instruction, resource: &Operand, ty: Type, scalar: bool, value: &str) -> Result {
        let dest = &i.operands[0];
        let value = if scalar { format!("{}({value}, 0, 0, 1)", ty.name(4)) } else { value.into() };
        let from: Vec<usize> = components(dest.mask).iter().map(|c| resource.swizzle[*c] as usize).collect();
        self.result(i, dest, ty, &format!("{value}.{}", letters(&from)))
    }
    fn sample(&mut self, i: &Instruction) -> Result {
        let [_, at, resource, sampler, extra @ ..] = &i.operands[..] else { return Err("too few operands".into()) };
        let (shape, ty, depth) = self.typed(resource)?;
        let (t, s) = (resource.register(), sampler.register());
        let position = self.position(at, shape, None)?;
        let offset = self.offset(i, shape);
        let number = |w: &Self, n: usize| w.source(extra.get(n).ok_or("too few operands")?, F, &[0]);
        let compares = matches!(i.op, SAMPLE_C | SAMPLE_C_LZ);
        let how = match i.op {
            SAMPLE_L => format!(", level({})", number(self, 0)?),
            SAMPLE_B => format!(", bias({})", number(self, 0)?),
            SAMPLE_C_LZ => ", level(0)".into(),
            SAMPLE_D => {
                let gradient = |n: usize| -> Result<String> {
                    let d = self.source(extra.get(n).ok_or("too few operands")?, F, &[0, 1, 2][..shape.dimensions()])?;
                    Ok(if shape.is_1d() { format!("float2({d}, 0)") } else { d })
                };
                let name = match shape {
                    D3 => "gradient3d",
                    Cube | CubeArray => "gradientcube",
                    _ => "gradient2d",
                };
                format!(", {name}({}, {})", gradient(0)?, gradient(1)?)
            }
            _ => String::new(),
        };
        let value = if compares {
            format!("t{t}.sample_compare(s{s}, {position}, {}{how}{offset})", number(self, 0)?)
        } else {
            format!("t{t}.sample(s{s}, {position}{how}{offset})")
        };
        self.texel(i, resource, ty, depth, &value)
    }
    fn gather(&mut self, i: &Instruction) -> Result {
        let programmable = matches!(i.op, GATHER4_PO | GATHER4_PO_C);
        let compares = matches!(i.op, GATHER4_C | GATHER4_PO_C);
        let mut operands = i.operands.clone();
        // The offset comes after the position. Metal only knows constant ones, so it is added to the position.
        let moved = if programmable { Some(operands.remove(2)) } else { None };
        let [_, at, resource, sampler, extra @ ..] = &operands[..] else { return Err("too few operands".into()) };
        let (shape, ty, depth) = self.typed(resource)?;
        let (t, s) = (resource.register(), sampler.register());
        let moved = match moved {
            Some(o) => Some(format!(
                "float2({}) / float2(t{t}.get_width(), t{t}.get_height())", self.source(&o, I, &[0, 1])?
            )),
            None => None,
        };
        let position = self.position(at, shape, moved.as_deref())?;
        let offset = self.offset(i, shape);
        let value = if compares {
            let reference = self.source(extra.first().ok_or("too few operands")?, F, &[0])?;
            format!("t{t}.gather_compare(s{s}, {position}, {reference}{offset})")
        } else if depth {
            format!("t{t}.gather(s{s}, {position}{offset})")
        } else {
            let component = LETTERS[sampler.swizzle[0] as usize];
            let offset = match shape {
                Cube | CubeArray => String::new(),
                _ if offset.is_empty() => ", int2(0)".into(),
                _ => offset,
            };
            format!("t{t}.gather(s{s}, {position}{offset}, component::{component})")
        };
        self.texel(i, resource, ty, false, &value)
    }
    /// The position of a single texel, with the index in an array.
    fn place(&self, o: &Operand, shape: Shape, offset: [i32; 3]) -> Result<String> {
        let n = shape.dimensions();
        let mut at = self.source(o, I, &[0, 1, 2][..n])?;
        if offset != [0; 3] {
            let numbers: Vec<String> = offset[..n].iter().map(i32::to_string).collect();
            at = format!("({at} + {}({}))", I.name(n), numbers.join(", "));
        }
        let mut text = match n {
            1 if shape == Buffer => format!("uint({at})"),
            1 => format!("uint2({at}, 0)"),
            _ => format!("{}({at})", U.name(n)),
        };
        if shape.is_array() {
            let _ = write!(text, ", {}", self.source(o, U, &[n])?);
        }
        Ok(text)
    }
    fn load(&mut self, i: &Instruction) -> Result {
        let [_, at, resource, extra @ ..] = &i.operands[..] else { return Err("too few operands".into()) };
        let (shape, ty, depth) = self.typed(resource)?;
        let name = format!("{}{}", if resource.file == File::Uav { "u" } else { "t" }, resource.register());
        let place = self.place(at, shape, i.offset)?;
        let value = match shape {
            _ if self.is_words(resource) => {
                let size = self.memory(resource)?.1;
                format!("{}(as_type<{}>({place} < {size} ? {name}[{place}] : 0u), 0, 0, 1)", ty.name(4), ty.name(1))
            }
            Buffer => format!("read_texel({name}, {place}, {name}_lead)"),
            Multi | MultiArray => {
                format!("{name}.read({place}, {})", self.source(extra.first().ok_or("too few operands")?, U, &[0])?)
            }
            _ if resource.file == File::Uav => format!("{name}.read({place})"),
            _ => format!("{name}.read({place}, {})", self.source(at, U, &[3])?),
        };
        self.texel(i, resource, ty, depth, &value)
    }
    /// Whether a buffer of texels is used as plain memory, for atomic functions. Direct3D allows
    /// these only for texels of one 32-bit number.
    fn is_words(&self, o: &Operand) -> bool {
        let slot = o.register();
        o.file == File::Uav && matches!(self.uavs.get(&slot), Some(Resource::Typed { .. }))
            && self.sizes.contains_key(&(Kind::UavBuffer, slot))
    }
    fn store_texel(&mut self, i: &Instruction) -> Result {
        let [resource, at, value] = &i.operands[..] else { return Err("wrong number of operands".into()) };
        let (shape, ty, _) = self.typed(resource)?;
        let name = format!("u{}", resource.register());
        let place = self.place(at, shape, [0; 3])?;
        if self.is_words(resource) {
            let size = self.memory(resource)?.1;
            let value = self.source(value, U, &[0])?;
            self.line(&format!("if ({place} < {size}) {name}[{place}] = {value};"));
            return Ok(());
        }
        let value = self.source(value, ty, &[0, 1, 2, 3])?;
        self.line(&match shape {
            Buffer => format!("if ({place} < {name}.get_width() - {name}_lead) {name}.write({value}, {place} + {name}_lead);"),
            _ => format!("{name}.write({value}, {place});"),
        });
        Ok(())
    }
    fn texture_info(&mut self, i: &Instruction) -> Result {
        let [dest, level, resource] = &i.operands[..] else { return Err("wrong number of operands".into()) };
        let (shape, ..) = self.typed(resource)?;
        let t = format!("{}{}", if resource.file == File::Uav { "u" } else { "t" }, resource.register());
        let level = self.source(level, U, &[0])?;
        let flat = matches!(shape, Multi | MultiArray);
        let size = |what: &str| if flat { format!("{t}.get_{what}()") } else { format!("{t}.get_{what}({level})") };
        let array = if shape.is_array() { format!("{t}.get_array_size()") } else { "0u".into() };
        let levels = if flat { "1u".into() } else { format!("{t}.get_num_mip_levels()") };
        let [x, y, z] = match shape {
            Buffer => return Err("resinfo of a buffer".into()),
            D1 | D1Array => [size("width"), array, "0u".into()],
            D3 => [size("width"), size("height"), size("depth")],
            _ => [size("width"), size("height"), array],
        };
        let info = self.temporary();
        self.line(&format!("uint4 {info} = uint4({x}, {y}, {z}, {levels});"));
        const FLOAT: u32 = 0;
        const RECIPROCAL: u32 = 1;
        let kind = i.token >> 11 & 3;
        let to: Vec<usize> = components(dest.mask).iter().map(|c| resource.swizzle[*c] as usize).collect();
        let to = letters(&to);
        match kind {
            FLOAT => self.store(dest, F, &format!("float4({info}).{to}")),
            RECIPROCAL => {
                let n = if shape.is_1d() { 1 } else { shape.dimensions() };
                let part = |c: usize| {
                    let c_name = LETTERS[c];
                    if c < n { format!("1.0 / float({info}.{c_name})") } else { format!("float({info}.{c_name})") }
                };
                self.store(dest, F, &format!("float4({}, {}, {}, {}).{to}", part(0), part(1), part(2), part(3)))
            }
            _ => self.store(dest, U, &format!("{info}.{to}")),
        }
    }

    // --- Raw and structured buffers, and shared memory ---

    /// The name of the memory, and what the size check compares with.
    fn memory(&self, o: &Operand) -> Result<(String, String)> {
        let n = o.register();
        Ok(match o.file {
            File::Shared => {
                let (size, _) = self.shared.get(&n).ok_or("shared memory was not declared")?;
                (format!("g{n}"), format!("{size}u"))
            }
            File::Uav => (format!("u{n}"), format!("sizes[{}]", self.sizes.get(&(Kind::UavBuffer, n)).ok_or("bad buffer")?)),
            File::Resource => (format!("t{n}"), format!("sizes[{}]", self.sizes.get(&(Kind::Buffer, n)).ok_or("bad buffer")?)),
            _ => return Err("not a buffer".into()),
        })
    }
    fn stride(&self, o: &Operand) -> u32 {
        let n = o.register();
        match o.file {
            File::Shared => self.shared.get(&n).map_or(0, |s| s.1),
            _ => {
                let map = if o.file == File::Uav { &self.uavs } else { &self.resources };
                if let Some(Resource::Structured { stride }) = map.get(&n) { *stride } else { 0 }
            }
        }
    }
    /// An address in units of 4 bytes, from an element and an offset in it, or from one in bytes.
    fn word(&self, memory: &Operand, address: &[Operand]) -> Result<String> {
        Ok(match address {
            [index, offset] => format!(
                "({} * {}u + {}) >> 2", self.source(index, U, &[0])?, self.stride(memory), self.source(offset, U, &[0])?
            ),
            [offset] => format!("{} >> 2", self.source(offset, U, &[0])?),
            _ => return Err("bad address".into()),
        })
    }
    fn load_words(&mut self, i: &Instruction) -> Result {
        let [dest, address @ .., memory] = &i.operands[..] else { return Err("too few operands".into()) };
        let (name, size) = self.memory(memory)?;
        let at = self.temporary();
        let text = format!("uint {at} = {};", self.word(memory, address)?);
        self.line(&text);
        let to = components(dest.mask);
        let words: Vec<String> = to
            .iter()
            .map(|c| memory.swizzle[*c])
            .map(|c| format!("({at} + {c}u < {size} ? {name}[{at} + {c}u] : 0u)"))
            .collect();
        let value = if words.len() == 1 { words[0].clone() } else { format!("uint{}({})", words.len(), words.join(", ")) };
        self.store(dest, U, &value)
    }
    fn store_words(&mut self, i: &Instruction) -> Result {
        let [memory, address @ .., value] = &i.operands[..] else { return Err("too few operands".into()) };
        let (name, size) = self.memory(memory)?;
        let at = self.temporary();
        let text = format!("uint {at} = {};", self.word(memory, address)?);
        self.line(&text);
        for c in components(memory.mask) {
            let text = format!("if ({at} + {c}u < {size}) {name}[{at} + {c}u] = {};", self.source(value, U, &[c])?);
            self.line(&text);
        }
        Ok(())
    }
    fn atomic(&mut self, i: &Instruction) -> Result {
        // The versions with and without a result come in a different order.
        const NAMES: [&str; 10] = ["add", "and", "or", "xor", "exchange", "compare", "imax", "imin", "umax", "umin"];
        const PLAIN: [&str; 9] = ["and", "or", "xor", "compare", "add", "imax", "imin", "umax", "umin"];
        let (dest, operands, name) = if i.op >= IMM_ATOMIC_IADD {
            let (dest, rest) = i.operands.split_first().ok_or("too few operands")?;
            (Some(dest), rest, NAMES[(i.op - IMM_ATOMIC_IADD) as usize])
        } else {
            (None, &i.operands[..], PLAIN[(i.op - ATOMIC_AND) as usize])
        };
        let [memory, address, values @ ..] = operands else { return Err("too few operands".into()) };
        if memory.file == File::Uav {
            if let Some(Resource::Typed { shape, ty, .. }) = self.uavs.get(&memory.register()).copied() {
                if shape != Buffer {
                    return self.atomic_texture(dest, name, memory, address, values, shape, ty);
                }
            }
        }
        let (buffer, size) = self.memory(memory)?;
        let is_typed = memory.file == File::Uav && matches!(self.uavs.get(&memory.register()), Some(Resource::Typed { .. }));
        let word = if is_typed {
            self.source(address, U, &[0])?
        } else if self.stride(memory) != 0 {
            let part = |c| self.source(address, U, &[c]);
            format!("({} * {}u + {}) >> 2", part(0)?, self.stride(memory), part(1)?)
        } else {
            format!("{} >> 2", self.source(address, U, &[0])?)
        };
        let (space, signed) = (if memory.file == File::Shared { "threadgroup" } else { "device" }, name.starts_with('i'));
        let atomic = if signed { "atomic_int" } else { "atomic_uint" };
        let ty = if signed { I } else { U };
        let value = |w: &Self, n: usize| w.source(values.get(n).ok_or("too few operands")?, ty, &[0]);
        let (at, old) = (self.temporary(), self.temporary());
        self.line(&format!("uint {at} = {word}, {old} = 0u;"));
        let pointer = format!("({space} {atomic}*)&{buffer}[{at}]");
        let code = match name {
            "compare" => {
                let (wanted, new) = (value(self, 0)?, value(self, 1)?);
                format!(
                    "{old} = {wanted}; while (!atomic_compare_exchange_weak_explicit({pointer}, &{old}, {new}, \
                     memory_order_relaxed, memory_order_relaxed) && {old} == {wanted}) {{}}"
                )
            }
            "exchange" => format!("{old} = atomic_exchange_explicit({pointer}, {}, memory_order_relaxed);", value(self, 0)?),
            _ => {
                let function = name.strip_prefix(['i', 'u']).unwrap_or(name);
                format!("{old} = uint(atomic_fetch_{function}_explicit({pointer}, {}, memory_order_relaxed));", value(self, 0)?)
            }
        };
        self.line(&format!("if ({at} < {size}) {{ {code} }}"));
        match dest {
            Some(dest) => self.store(dest, U, &splat(U, components(dest.mask).len(), &old)),
            None => Ok(()),
        }
    }
    /// Atomic functions on texels, which only the newer Metal calls provide.
    fn atomic_texture(
        &mut self, dest: Option<&Operand>, name: &str, memory: &Operand, address: &Operand, values: &[Operand],
        shape: Shape, ty: Type,
    ) -> Result {
        if !matches!(shape, D1 | D1Array | D2 | D2Array | D3) {
            return Err("atomic functions on this kind of texture are not supported".into());
        }
        if ty == F {
            return Err("atomic functions on floating-point textures are not supported".into());
        }
        let signed = ty == I;
        let texture = format!("u{}", memory.register());
        let at = self.place(address, shape, [0; 3])?;
        let value = |w: &Self, n: usize| w.source(values.get(n).ok_or("too few operands")?, ty, &[0]);
        let old = self.temporary();
        if name == "compare" {
            let (wanted, replacement) = (value(self, 0)?, value(self, 1)?);
            let expected = self.temporary();
            let vector = if signed { "int4" } else { "uint4" };
            self.line(&format!("{vector} {expected} = {vector}({wanted});"));
            self.line(&format!(
                "while (!{texture}.atomic_compare_exchange_weak({at}, &{expected}, {vector}({replacement})) \
                 && {expected}.x == {wanted}) {{}}"
            ));
            self.line(&format!("uint {old} = uint({expected}.x);"));
        } else {
            let operand = value(self, 0)?;
            let call = if name == "exchange" {
                format!("{texture}.atomic_exchange({at}, {operand})")
            } else {
                let function = match name {
                    "imax" | "umax" => "max",
                    "imin" | "umin" => "min",
                    other => other,
                };
                format!("{texture}.atomic_fetch_{function}({at}, {operand})")
            };
            self.line(&format!("uint {old} = uint({call}.x);"));
        }
        match dest {
            Some(dest) => self.store(dest, U, &splat(U, components(dest.mask).len(), &old)),
            None => Ok(()),
        }
    }

    // --- Instructions ---

    fn open(&mut self, text: &str) {
        self.line(text);
        self.indent += 1;
    }
    fn close(&mut self, text: &str) {
        self.indent = self.indent.saturating_sub(1).max(1);
        self.line(text);
    }
    /// Ends the block of the case before, if there is one. A case needs a block of its own, since
    /// no jump may skip the declaration of a variable. The end of a block still falls through.
    fn end_case(&mut self) {
        if self.switches.last_mut().is_some_and(std::mem::take) {
            self.close("}");
        }
    }
    fn start_case(&mut self, label: &str) {
        self.end_case();
        self.open(label);
        if let Some(open) = self.switches.last_mut() {
            *open = true;
        }
    }
    fn leave(&mut self) {
        let text = self.epilogue.clone();
        for line in text.lines() {
            self.line(line);
        }
    }

    fn instruction(&mut self, i: &Instruction) -> Result {
        match i.op {
            NOP | DCL_RESOURCE..=DCL_GLOBAL_FLAGS | DCL_THREAD_GROUP..=DCL_RESOURCE_STRUCTURED | CUSTOM_DATA
                | HS_DECLS | HS_CONTROL_POINT_PHASE | HS_FORK_PHASE | HS_JOIN_PHASE | DCL_STREAM
                | DCL_INPUT_CONTROL_POINT_COUNT..=DCL_HS_JOIN_PHASE_INSTANCE_COUNT
                | DCL_GS_INSTANCE_COUNT => Ok(()),

            EMIT | EMIT_STREAM | CUT | CUT_STREAM | EMITTHENCUT | EMITTHENCUT_STREAM
                if self.stage == Stage::Geometry => self.geometry_emit(i),

            MOV => {
                let [dest, from] = &i.operands[..] else { return Err("wrong number of operands".into()) };
                let value = self.bits(from, &components(dest.mask))?;
                self.moved(i, dest, &value)
            }
            MOVC => {
                let [dest, test, yes, no] = &i.operands[..] else { return Err("wrong number of operands".into()) };
                let wanted = components(dest.mask);
                let n = wanted.len();
                let value = format!(
                    "select({}, {}, {} != {}(0u))",
                    self.bits(no, &wanted)?, self.bits(yes, &wanted)?, self.source(test, U, &wanted)?, U.name(n)
                );
                self.moved(i, dest, &value)
            }
            SWAPC => {
                let [first, second, test, a, b] = &i.operands[..] else { return Err("wrong number of operands".into()) };
                let all = [0, 1, 2, 3];
                let (t, x, y) = (self.temporary(), self.temporary(), self.temporary());
                let text = format!(
                    "bool4 {t} = {} != uint4(0u); uint4 {x} = {}, {y} = {};",
                    self.source(test, U, &all)?, self.source(a, U, &all)?, self.source(b, U, &all)?
                );
                self.line(&text);
                for (dest, no, yes) in [(first, &x, &y), (second, &y, &x)] {
                    let value = format!("select({no}, {yes}, {t}).{}", letters(&components(dest.mask)));
                    self.store(dest, U, &value)?;
                }
                Ok(())
            }

            ADD => self.binary(i, F, "+"),
            MUL => self.binary(i, F, "*"),
            DIV => self.binary(i, F, "/"),
            MAD => self.compute(i, F, F, |s, _| format!("{} * {} + {}", s[0], s[1], s[2])),
            MIN => self.call(i, F, F, "fmin"),
            MAX => self.call(i, F, F, "fmax"),
            DP2 => self.dot(i, 2),
            DP3 => self.dot(i, 3),
            DP4 => self.dot(i, 4),
            EXP => self.call(i, F, F, "exp2"),
            LOG => self.call(i, F, F, "log2"),
            SQRT => self.call(i, F, F, "sqrt"),
            RSQ => self.call(i, F, F, "rsqrt"),
            RCP => self.compute(i, F, F, |s, _| format!("1.0 / {}", s[0])),
            FRC => self.call(i, F, F, "fract"),
            ROUND_NE => self.call(i, F, F, "rint"),
            ROUND_NI => self.call(i, F, F, "floor"),
            ROUND_PI => self.call(i, F, F, "ceil"),
            ROUND_Z => self.call(i, F, F, "trunc"),
            SINCOS => self.two(i, F, ["sin($0)", "cos($0)"]),
            DERIV_X | DERIV_X_COARSE | DERIV_X_FINE => self.call(i, F, F, "dfdx"),
            DERIV_Y | DERIV_Y_COARSE | DERIV_Y_FINE => self.call(i, F, F, "dfdy"),
            EQ => self.compare(i, F, "=="),
            NE => self.compare(i, F, "!="),
            LT => self.compare(i, F, "<"),
            GE => self.compare(i, F, ">="),

            DADD..=FTOD | DDIV | DFMA | DRCP | DTOI | DTOU | ITOD | UTOD => self.doubles(i),

            // Converting numbers that are too large is not defined in Metal.
            FTOI => self.each(i, F, I, "to_int"),
            FTOU => self.each(i, F, U, "to_uint"),
            ITOF => self.compute(i, I, F, |s, n| format!("{}({})", F.name(n), s[0])),
            UTOF => self.compute(i, U, F, |s, n| format!("{}({})", F.name(n), s[0])),
            F32TOF16 => self.each(i, F, U, "to_half"),
            F16TOF32 => self.each(i, U, F, "from_half"),

            IADD => self.binary(i, U, "+"),
            INEG => self.compute(i, U, U, |s, _| format!("0u - {}", s[0])),
            IMAD | UMAD => self.compute(i, U, U, |s, _| format!("{} * {} + {}", s[0], s[1], s[2])),
            IMAX => self.call(i, I, I, "max"),
            IMIN => self.call(i, I, I, "min"),
            UMAX => self.call(i, U, U, "max"),
            UMIN => self.call(i, U, U, "min"),
            IMUL => self.two(i, I, ["mulhi($0, $1)", "$0 * $1"]),
            UMUL => self.two(i, U, ["mulhi($0, $1)", "$0 * $1"]),
            UDIV => self.two(i, U, [
                "select($0 / max($1, 1u), uint4(~0u), $1 == 0u)", "select($0 % max($1, 1u), uint4(~0u), $1 == 0u)",
            ]),
            UADDC => self.two(i, U, ["$0 + $1", "select(uint4(0u), uint4(1u), $0 + $1 < $0)"]),
            USUBB => self.two(i, U, ["$0 - $1", "select(uint4(0u), uint4(1u), $0 < $1)"]),
            IEQ => self.compare(i, U, "=="),
            INE => self.compare(i, U, "!="),
            ILT => self.compare(i, I, "<"),
            IGE => self.compare(i, I, ">="),
            ULT => self.compare(i, U, "<"),
            UGE => self.compare(i, U, ">="),
            AND => self.binary(i, U, "&"),
            OR => self.binary(i, U, "|"),
            XOR => self.binary(i, U, "^"),
            NOT => self.compute(i, U, U, |s, _| format!("~{}", s[0])),
            ISHL => self.compute(i, U, U, |s, _| format!("{} << ({} & 31u)", s[0], s[1])),
            USHR => self.compute(i, U, U, |s, _| format!("{} >> ({} & 31u)", s[0], s[1])),
            ISHR => self.compute(i, I, I, |s, _| format!("{} >> ({} & 31)", s[0], s[1])),
            COUNTBITS => self.call(i, U, U, "popcount"),
            BFREV => self.call(i, U, U, "reverse_bits"),
            FIRSTBIT_HI => self.each(i, U, U, "first_high"),
            FIRSTBIT_LO => self.each(i, U, U, "first_low"),
            FIRSTBIT_SHI => self.each(i, U, U, "first_high_signed"),
            UBFE => self.each(i, U, U, "take_bits"),
            IBFE => self.each(i, U, U, "take_bits_signed"),
            BFI => self.each(i, U, U, "put_bits"),

            IF => {
                let text = format!("if ({}) {{", self.condition(i)?);
                self.open(&text);
                Ok(())
            }
            ELSE => {
                self.close("} else {");
                self.indent += 1;
                Ok(())
            }
            LOOP => {
                self.open("while (true) {");
                Ok(())
            }
            SWITCH => {
                let text = format!("switch ({}) {{", self.source(i.operands.first().ok_or("switch without a value")?, U, &[0])?);
                self.open(&text);
                self.switches.push(false);
                Ok(())
            }
            CASE => {
                let text = format!("case {:#x}u: {{", i.operands.first().ok_or("case without a value")?.immediate[0]);
                self.start_case(&text);
                Ok(())
            }
            DEFAULT => {
                self.start_case("default: {");
                Ok(())
            }
            ENDSWITCH => {
                self.end_case();
                self.switches.pop();
                self.close("}");
                Ok(())
            }
            ENDIF | ENDLOOP => {
                self.close("}");
                Ok(())
            }
            BREAK => {
                self.line("break;");
                Ok(())
            }
            CONTINUE => {
                self.line("continue;");
                Ok(())
            }
            BREAKC | CONTINUEC | DISCARD => {
                let what = match i.op {
                    BREAKC => "break",
                    CONTINUEC => "continue",
                    _ => "discard_fragment()",
                };
                let text = format!("if ({}) {what};", self.condition(i)?);
                self.line(&text);
                Ok(())
            }
            RET => {
                self.leave();
                Ok(())
            }
            RETC => {
                let text = format!("if ({}) {{", self.condition(i)?);
                self.open(&text);
                self.leave();
                self.close("}");
                Ok(())
            }

            SAMPLE | SAMPLE_C | SAMPLE_C_LZ | SAMPLE_L | SAMPLE_D | SAMPLE_B => self.sample(i),
            GATHER4 | GATHER4_C | GATHER4_PO | GATHER4_PO_C => self.gather(i),
            LD | LD_MS | LD_UAV_TYPED => self.load(i),
            STORE_UAV_TYPED => self.store_texel(i),
            RESINFO => self.texture_info(i),
            LOD => {
                let [_, at, resource, sampler] = &i.operands[..] else { return Err("wrong number of operands".into()) };
                let (shape, ..) = self.typed(resource)?;
                let at = self.source(at, F, &[0, 1, 2][..shape.dimensions()])?;
                let at = if shape.is_1d() { format!("float2({at}, 0.5)") } else { at };
                let (t, s) = (resource.register(), sampler.register());
                let value =
                    format!("float4(t{t}.calculate_clamped_lod(s{s}, {at}), t{t}.calculate_unclamped_lod(s{s}, {at}), 0, 0)");
                self.texel(i, resource, F, false, &value)
            }
            SAMPLE_INFO => {
                let [dest, resource] = &i.operands[..] else { return Err("wrong number of operands".into()) };
                let count = match resource.file {
                    File::Rasterizer => "get_num_samples()".into(),
                    _ => format!("t{}.get_num_samples()", resource.register()),
                };
                const UINT: u32 = 1 << 11;
                let from: Vec<usize> = components(dest.mask).iter().map(|c| resource.swizzle[*c] as usize).collect();
                let ty = if i.token & UINT != 0 { U } else { F };
                self.store(dest, ty, &format!("{}({count}, 0, 0, 0).{}", ty.name(4), letters(&from)))
            }
            BUFINFO => {
                let [dest, buffer] = &i.operands[..] else { return Err("wrong number of operands".into()) };
                let map = if buffer.file == File::Uav { &self.uavs } else { &self.resources };
                let count = match map.get(&buffer.register()) {
                    _ if self.is_words(buffer) => self.memory(buffer)?.1,
                    Some(Resource::Typed { .. }) => {
                        let name = format!("{}{}", if buffer.file == File::Uav { "u" } else { "t" }, buffer.register());
                        format!("texels_in({name}, {name}_lead)")
                    }
                    Some(Resource::Structured { stride }) => format!("{} * 4 / {stride}u", self.memory(buffer)?.1),
                    _ => format!("{} * 4", self.memory(buffer)?.1),
                };
                self.store(dest, U, &splat(U, components(dest.mask).len(), &count))
            }

            LD_RAW | LD_STRUCTURED => self.load_words(i),
            STORE_RAW | STORE_STRUCTURED => self.store_words(i),
            ATOMIC_AND..=ATOMIC_UMIN | IMM_ATOMIC_IADD..=IMM_ATOMIC_UMIN => self.atomic(i),
            IMM_ATOMIC_ALLOC | IMM_ATOMIC_CONSUME => {
                let [dest, uav] = &i.operands[..] else { return Err("wrong number of operands".into()) };
                let counter = format!("(device atomic_uint*)c{}", uav.register());
                let value = if i.op == IMM_ATOMIC_ALLOC {
                    format!("atomic_fetch_add_explicit({counter}, 1u, memory_order_relaxed)")
                } else {
                    format!("(atomic_fetch_sub_explicit({counter}, 1u, memory_order_relaxed) - 1u)")
                };
                let old = self.temporary();
                self.line(&format!("uint {old} = {value};"));
                self.store(dest, U, &splat(U, components(dest.mask).len(), &old))
            }
            SYNC => {
                const WAITS_FOR_THREADS: u32 = 1 << 11;
                if i.token & WAITS_FOR_THREADS != 0 && self.stage == Stage::Compute {
                    self.line("threadgroup_barrier(mem_flags::mem_threadgroup | mem_flags::mem_device | mem_flags::mem_texture);");
                }
                Ok(())
            }
            other => Err(format!("shader instruction {other} is not supported")),
        }
    }
    fn dot(&mut self, i: &Instruction, n: usize) -> Result {
        let [dest, a, b] = &i.operands[..] else { return Err("wrong number of operands".into()) };
        let all = &[0, 1, 2, 3][..n];
        let value = format!("dot({}, {})", self.source(a, F, all)?, self.source(b, F, all)?);
        self.result(i, dest, F, &splat(F, components(dest.mask).len(), &value))
    }
}

pub const HELPERS: &str = "\
#include <metal_stdlib>
#include <metal_atomic>
using namespace metal;
template <typename T> static uint texels_in(T t, uint lead) {
    uint count = t.get_width() - (lead & 0x7fffffffu);
    return lead >> 31 ? count / 3u : count;
}
template <typename E, access A> static vec<E, 4> read_texel(texture_buffer<E, A> t, uint at, uint lead) {
    if (at >= texels_in(t, lead)) return vec<E, 4>(0);
    uint first = lead & 0x7fffffffu;
    if (!(lead >> 31)) return t.read(at + first);
    first += at * 3u;
    return vec<E, 4>(t.read(first).x, t.read(first + 1u).x, t.read(first + 2u).x, E(1));
}
static int to_int(float x) { return isnan(x) ? 0 : x >= 2147483648.0 ? 0x7fffffff : x <= -2147483648.0 ? int(0x80000000) : int(x); }
static uint to_uint(float x) { return !(x > 0.0) ? 0u : x >= 4294967296.0 ? ~0u : uint(x); }
static uint to_half(float x) { return as_type<uint>(half2(half(x), 0.0h)); }
static float from_half(uint x) { return float(as_type<half2>(x).x); }
static uint first_high(uint x) { return x == 0u ? ~0u : clz(x); }
static uint first_low(uint x) { return x == 0u ? ~0u : ctz(x); }
static uint first_high_signed(uint x) { return first_high(int(x) < 0 ? ~x : x); }
static uint take_bits(uint width, uint offset, uint x) {
    width &= 31u; offset &= 31u;
    if (width == 0u) return 0u;
    return width + offset < 32u ? (x << (32u - width - offset)) >> (32u - width) : x >> offset;
}
static uint take_bits_signed(uint width, uint offset, uint x) {
    width &= 31u; offset &= 31u;
    if (width == 0u) return 0u;
    return uint(width + offset < 32u ? int(x << (32u - width - offset)) >> (32u - width) : int(x) >> offset);
}
static uint put_bits(uint width, uint offset, uint x, uint old) {
    width &= 31u; offset &= 31u;
    uint mask = ((1u << width) - 1u) << offset;
    return ((x << offset) & mask) | (old & ~mask);
}
";

/// The name of a value that goes from the vertex shader to the pixel shader.
fn link_name(e: &Element) -> String {
    link_text(&e.name, e.index)
}
/// Direct3D does not distinguish large and small letters here.
pub fn link_text(name: &str, index: u32) -> String {
    let name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect();
    format!("{name}_{index}")
}
fn component_type(c: Component) -> Type {
    match c {
        Component::Uint => U,
        Component::Int => I,
        Component::Float => F,
    }
}
fn to_bits(ty: Type, value: &str, n: usize) -> String {
    if ty == U { value.into() } else { format!("as_type<{}>({value})", U.name(n)) }
}

/// What a vertex shader gets in a register. The bits of `packed` are the registers with a number that
/// has 10, 10, 10 and 2 bits for the parts.
pub fn attribute(register: u32, ty: &str, packed: u32) -> String {
    if packed >> register & 1 == 0 {
        return format!("in.a{register}");
    }
    format!("{ty}4(uint4(in.a{register}.x) >> uint4(0u, 10u, 20u, 30u) & uint4(1023u, 1023u, 1023u, 3u))")
}
/// The fields of a vertex output structure, and how to fill them from its registers.
fn vertex_output_fields(outputs: &[Element], value: impl Fn(u32) -> String) -> (String, String) {
    let mut fields = String::new();
    let mut finish = String::new();
    let mut clip = Vec::new();
    for e in outputs.iter().filter(|e| e.register != u32::MAX) {
        let register = value(e.register);
        let first = LETTERS[e.mask.trailing_zeros().min(3) as usize];
        match e.system {
            system::POSITION => {
                let _ = writeln!(fields, "    float4 position [[position, invariant]];");
                let _ = writeln!(finish, "out.position = as_type<float4>({register});");
                continue;
            }
            system::TARGET_ARRAY_INDEX => {
                let _ = writeln!(fields, "    uint array_index [[render_target_array_index]];");
                let _ = writeln!(finish, "out.array_index = {register}.{first};");
                continue;
            }
            system::VIEWPORT_INDEX => {
                let _ = writeln!(fields, "    uint viewport [[viewport_array_index]];");
                let _ = writeln!(finish, "out.viewport = {register}.{first};");
                continue;
            }
            system::CLIP_DISTANCE => {
                clip.extend(components(e.mask).iter().map(|c| format!("as_type<float>({register}.{})", LETTERS[*c])));
            }
            _ => {}
        }
        let ty = component_type(e.component);
        let value = if ty == U { register } else { format!("as_type<{}>({register})", ty.name(4)) };
        let name = link_name(e);
        let _ = writeln!(fields, "    {} {name} [[user({name})]];", ty.name(4));
        let _ = writeln!(finish, "out.{name} = {value};");
    }
    if !clip.is_empty() {
        let _ = writeln!(fields, "    float clip [[clip_distance]] [{}];", clip.len());
        for (n, value) in clip.iter().enumerate() {
            let _ = writeln!(finish, "out.clip[{n}] = {value};");
        }
    }
    (fields, finish)
}
/// The memory that geometry shaders use, and how it is declared.
pub const GEOMETRY_MEMORY: &[(Memory, &str)] = &[
    (Memory::Info, "constant uint* info"),
    (Memory::Vertices, "const device uint* vertices"),
    (Memory::Points, "device uint* points"),
    (Memory::Indices, "device uint* indices"),
    (Memory::Counts, "device uint* counts"),
    (Memory::PrimitiveIds, "const device uint* primitive_ids"),
];
/// What follows after a geometry shader has written the vertex `gs_slot`: the indices of points, lines or triangles.
pub fn emitted(output: u32) -> Option<&'static [&'static str]> {
    Some(match output {
        1 => &[
            "indices[gs_index_base + gs_index_slot] = gs_slot;",
            "gs_index_slot += 1u;",
            "gs_emitted += 1u;",
        ],
        2 => &[
            "gs_strip += 1u;",
            "if (gs_strip == 2u) {",
            "    indices[gs_index_base + gs_index_slot] = gs_slot - 1u;",
            "    indices[gs_index_base + gs_index_slot + 1u] = gs_slot;",
            "    gs_index_slot += 2u;",
            "    gs_strip = 0u;",
            "}",
            "gs_emitted += 1u;",
        ],
        3 => &[
            "gs_strip += 1u;",
            "if (gs_strip >= 2u) {",
            "    indices[gs_index_base + gs_index_slot] = gs_slot - 1u;",
            "    indices[gs_index_base + gs_index_slot + 1u] = gs_slot;",
            "    gs_index_slot += 2u;",
            "}",
            "gs_emitted += 1u;",
        ],
        4 => &[
            "gs_strip += 1u;",
            "if (gs_strip == 3u) {",
            "    indices[gs_index_base + gs_index_slot] = gs_slot - 2u;",
            "    indices[gs_index_base + gs_index_slot + 1u] = gs_slot - 1u;",
            "    indices[gs_index_base + gs_index_slot + 2u] = gs_slot;",
            "    gs_index_slot += 3u;",
            "    gs_strip = 0u;",
            "}",
            "gs_emitted += 1u;",
        ],
        5 => &[
            "gs_strip += 1u;",
            "if (gs_strip >= 3u) {",
            "    uint gs_tri = gs_strip - 3u;",
            "    uint gs_a = gs_slot - 2u;",
            "    uint gs_b = gs_slot - 1u;",
            "    uint gs_c = gs_slot;",
            "    if (gs_tri & 1u) { uint gs_t = gs_b; gs_b = gs_c; gs_c = gs_t; }",
            "    indices[gs_index_base + gs_index_slot] = gs_a;",
            "    indices[gs_index_base + gs_index_slot + 1u] = gs_b;",
            "    indices[gs_index_base + gs_index_slot + 2u] = gs_c;",
            "    gs_index_slot += 3u;",
            "}",
            "gs_emitted += 1u;",
        ],
        _ => return None,
    })
}
/// Where a geometry shader finds its vertices in `v` and puts its own ones. `info` starts with the size of a vertex, the
/// vertices of an instance, its primitives and the vertices from one primitive to the next. Then comes the place of each
/// component of the input registers, and the stream.
pub fn geometry_start(gs: crate::dxbc::Gs, input_registers: u32, geometry_inputs: u32, region: u32) -> String {
    let mut start = String::new();
    let _ = writeln!(start, "    uint gs_invocation = (in_grid.y * info[2] + in_grid.x) * {}u + in_grid.z;",
        gs.instances);
    let _ = writeln!(start, "    uint gs_stream = info[{}u];", 4 + input_registers * 4);
    let _ = writeln!(start, "    uint gs_first = in_grid.x * info[3];");
    let _ = writeln!(start, "    uint gs_captured = in_grid.y * info[1] + gs_first;");
    let _ = writeln!(start, "    uint gs_at = gs_captured * info[0];");
    for r in 0..input_registers {
        let _ = writeln!(start, "    uint4 gs_map_{r} = ((constant uint4*)info)[{}u];", r + 1);
    }
    // Every other triangle of a strip has its last two vertices the other way round, so that all face the same side.
    let _ = writeln!(start, "    bool gs_turned = {} && info[3] == 1u && (in_grid.x & 1u) != 0u;", geometry_inputs == 3);
    for c in 0..geometry_inputs {
        let from = if c == 0 { "0u".into() } else { format!("(gs_turned ? {}u : {c}u) * info[0]", 3 - c.min(3)) };
        for r in 0..input_registers {
            for component in 0..4 {
                let letter = LETTERS[component];
                let _ = writeln!(start,
                    "    v[{c}][{r}].{letter} = gs_map_{r}.{letter} == 0xffffffffu ? 0u : vertices[gs_at + {from} + gs_map_{r}.{letter}];");
            }
        }
    }
    let _ = writeln!(start, "    uint gs_base = 1u + gs_invocation * {}u;", gs.most);
    let _ = writeln!(start, "    uint gs_index_base = gs_invocation * {region}u;");
    let _ = writeln!(start, "    uint gs_emitted = 0u;");
    let _ = writeln!(start, "    uint gs_strip = 0u;");
    let _ = writeln!(start, "    uint gs_index_slot = 0u;");
    let _ = writeln!(start, "    uint gs_slot = 0u;");
    start
}
/// The vertex function that reads a shader's output registers from a captured buffer.
pub fn output_vertex(shader: &Shader, vertices_per_instance: Option<u32>) -> Result<String> {
    let registers = shader.outputs.iter().filter(|e| e.register != u32::MAX).map(|e| e.register + 1).max().unwrap_or(0);
    if registers == 0 {
        return Err("a shader has no outputs".into());
    }
    let outputs: Vec<Element> = if shader.stage == Stage::Geometry && shader.outputs.iter().any(|e| e.stream != 0) {
        shader.outputs.iter().filter(|e| e.stream == 0).cloned().collect()
    } else {
        shader.outputs.clone()
    };
    let at = match vertices_per_instance {
        Some(count) => format!("(vid + iid * {count}u) * {registers}u"),
        None => format!("vid * {registers}u"),
    };
    let (fields, finish) = vertex_output_fields(&outputs, |register| {
        format!("((const device uint4*)vertices)[{at} + {register}u]")
    });
    let instance = if vertices_per_instance.is_some() { ", uint iid [[instance_id]]" } else { "" };
    Ok(format!(
        "{HELPERS}struct Out {{\n{fields}}};\nvertex Out {ENTRY}(const device uint* vertices [[buffer(0)]], uint vid [[vertex_id]]{instance}) {{\n    Out out;\n{finish}    return out;\n}}\n"
    ))
}
/// `packed` are the registers of vertices that `attribute` takes apart, or the samples that a pixel shader leaves out.
pub fn translate(shader: &Shader, role: Role, packed: u32) -> Result<Translated> {
    let hull = shader.stage == Stage::Hull;
    let domain = shader.stage == Stage::Domain;
    if hull && shader.tess.is_none() || domain && shader.tess.is_none() {
        return Err("a tessellation shader has no patch description".into());
    }
    if role == Role::Patch && !hull {
        return Err("only a hull shader has a patch constant phase".into());
    }
    if role == Role::Capture && shader.stage != Stage::Vertex {
        return Err("stream output from this stage is not supported".into());
    }
    if role == Role::DomainBuffer {
        if shader.stage != Stage::Domain {
            return Err("only a domain shader evaluates tessellated points".into());
        }
        if shader.tess.is_some_and(|t| !matches!(t.domain, 1 | 2 | 3)) {
            return Err("tessellated points need a line, triangle or quad domain".into());
        }
    }
    if role == Role::DomainCapture {
        if shader.stage != Stage::Domain {
            return Err("only a domain shader captures tessellated points".into());
        }
        if shader.tess.is_some_and(|t| !matches!(t.domain, 2 | 3)) {
            return Err("Metal tessellates only triangle and quad patches".into());
        }
    }
    let capture = role == Role::Capture;
    let domain_buffer = role == Role::DomainBuffer;
    let domain_capture = role == Role::DomainCapture;
    if domain && !domain_buffer && !domain_capture && shader.tess.is_some_and(|t| t.domain == 1) {
        return Err("tessellated lines do not run as a patch".into());
    }
    let dual_source = role == Role::DualSource;
    let mut w = Writer {
        stage: shader.stage,
        role,
        domain: shader.tess.map_or(0, |t| t.domain),
        geometry: None,
        body: String::new(),
        indent: 1,
        next: 0,
        resources: BTreeMap::new(),
        uavs: BTreeMap::new(),
        shared: BTreeMap::new(),
        sizes: BTreeMap::new(),
        epilogue: String::new(),
        switches: Vec::new(),
    };
    let mut bindings = Vec::new();
    let mut parameters: Vec<String> = Vec::new();
    let mut globals = String::new();
    let mut start = String::new();
    let mut threads = [1; 3];
    let mut early_tests = false;

    // Textures that are compared, or read as depth anyway, need another type.
    let compared: Vec<u32> = shader.code.iter()
        .filter(|i| matches!(i.op, SAMPLE_C | SAMPLE_C_LZ | GATHER4_C | GATHER4_PO_C))
        .filter_map(|i| i.operands.iter().find(|o| o.file == File::Resource).map(Operand::register))
        .collect();
    let uses = |ops: &[u32], file: File, slot: u32| {
        shader.code.iter().any(|i| ops.contains(&i.op) && i.operands.iter().any(|o| o.file == file && o.register() == slot))
    };
    let atomics: Vec<u32> = (ATOMIC_AND..=ATOMIC_UMIN).chain(IMM_ATOMIC_IADD..=IMM_ATOMIC_UMIN).collect();

    // --- Declarations ---

    let (mut buffers, mut textures, mut samplers) = (0, 0, 0);
    let mut take = |next: &mut u32, kind, slot| {
        *next += 1;
        bindings.push(Binding { kind, slot, index: *next - 1, is_array: None });
        *next - 1
    };
    struct Declared<'a> {
        operand: &'a Operand,
        token: u32,
        system: u32,
    }
    let mut declared_inputs = Vec::new();
    let mut declared_outputs = Vec::new();
    for i in &shader.code {
        let slot = i.operands.first().map_or(0, Operand::register);
        let number = |n: usize| i.rest.get(n).copied().ok_or("a declaration is cut off");
        match i.op {
            DCL_TEMPS => {
                for n in 0..number(0)? {
                    let _ = writeln!(start, "    uint4 r{n} = 0u;");
                }
            }
            DCL_INDEXABLE_TEMP => {
                let _ = writeln!(start, "    uint4 x{}[{}] = {{}};", number(0)?, number(1)?);
            }
            CUSTOM_DATA => {
                const IMMEDIATE_CONSTANT_BUFFER: u32 = 3;
                if i.token >> 11 == IMMEDIATE_CONSTANT_BUFFER {
                    let rows: Vec<String> = i.rest.chunks_exact(4)
                        .map(|r| format!("{{{:#x}u, {:#x}u, {:#x}u, {:#x}u}}", r[0], r[1], r[2], r[3]))
                        .collect();
                    let _ = writeln!(globals, "constant uint4 icb[] = {{{}}};", rows.join(", "));
                }
            }
            DCL_GLOBAL_FLAGS => {
                const FORCE_EARLY_TESTS: u32 = 1 << 13;
                early_tests = i.token & FORCE_EARLY_TESTS != 0;
            }
            DCL_THREAD_GROUP => threads = [number(0)?, number(1)?, number(2)?],
            DCL_CONSTANT_BUFFER => {
                let at = take(&mut buffers, Kind::Constants, slot);
                parameters.push(format!("constant uint4* cb{slot} [[buffer({at})]]"));
            }
            DCL_SAMPLER => {
                let at = take(&mut samplers, Kind::Sampler, slot);
                parameters.push(format!("sampler s{slot} [[sampler({at})]]"));
            }
            DCL_RESOURCE | DCL_UAV_TYPED => {
                let is_uav = i.op == DCL_UAV_TYPED;
                let shape = Shape::from_token(i.token)?;
                const SINT: u32 = 3;
                const UINT: u32 = 4;
                let ty = match number(0)? & 15 {
                    SINT => I,
                    UINT => U,
                    _ => F,
                };
                let depth = !is_uav && compared.contains(&slot);
                let resource = Resource::Typed { shape, ty, depth };
                if !is_uav {
                    w.resources.insert(slot, resource);
                    let at = take(&mut textures, Kind::Texture, slot);
                    let (class, access) = match shape {
                        _ if depth => ("depth", ""),
                        Buffer => ("texture", ", access::read"),
                        _ => ("texture", ""),
                    };
                    parameters.push(format!("{class}{}<{}{access}> t{slot} [[texture({at})]]", shape.metal(), ty.name(1)));
                    continue;
                }
                w.uavs.insert(slot, resource);
                if uses(&atomics, File::Uav, slot) {
                    if shape != Buffer {
                        // Atomic functions of Metal work on the texture itself.
                        if !matches!(shape, D1 | D1Array | D2 | D2Array | D3) || ty == F {
                            return Err("atomic functions on this kind of texture are not supported".into());
                        }
                        let at = take(&mut textures, Kind::UavTexture, slot);
                        parameters.push(format!(
                            "texture{}<{}, access::read_write> u{slot} [[texture({at})]]", shape.metal(), ty.name(1)
                        ));
                        continue;
                    }
                    // A buffer of texels is plain memory to Metal.
                    let at = take(&mut buffers, Kind::UavBuffer, slot);
                    parameters.push(format!("device uint* u{slot} [[buffer({at})]]"));
                    continue;
                }
                let access = match (uses(&[LD_UAV_TYPED], File::Uav, slot), uses(&[STORE_UAV_TYPED], File::Uav, slot)) {
                    (true, false) => "read",
                    (true, true) => "read_write",
                    _ => "write",
                };
                let at = take(&mut textures, Kind::UavTexture, slot);
                parameters.push(format!("texture{}<{}, access::{access}> u{slot} [[texture({at})]]", shape.metal(), ty.name(1)));
            }
            DCL_RESOURCE_RAW | DCL_RESOURCE_STRUCTURED => {
                let resource =
                    if i.op == DCL_RESOURCE_RAW { Resource::Raw } else { Resource::Structured { stride: number(0)?.max(4) } };
                w.resources.insert(slot, resource);
                let at = take(&mut buffers, Kind::Buffer, slot);
                parameters.push(format!("const device uint* t{slot} [[buffer({at})]]"));
            }
            DCL_UAV_RAW | DCL_UAV_STRUCTURED => {
                let resource =
                    if i.op == DCL_UAV_RAW { Resource::Raw } else { Resource::Structured { stride: number(0)?.max(4) } };
                w.uavs.insert(slot, resource);
                let at = take(&mut buffers, Kind::UavBuffer, slot);
                parameters.push(format!("device uint* u{slot} [[buffer({at})]]"));
                if uses(&[IMM_ATOMIC_ALLOC, IMM_ATOMIC_CONSUME], File::Uav, slot) {
                    let at = take(&mut buffers, Kind::Counter, slot);
                    parameters.push(format!("device uint* c{slot} [[buffer({at})]]"));
                }
            }
            DCL_SHARED_RAW | DCL_SHARED_STRUCTURED => {
                let (bytes, stride) =
                    if i.op == DCL_SHARED_RAW { (number(0)?, 0) } else { (number(0)? * number(1)?, number(0)?) };
                w.shared.insert(slot, (bytes / 4, stride));
                let _ = writeln!(start, "    threadgroup uint g{slot}[{}];", (bytes / 4).max(1));
            }
            DCL_GS_INSTANCE_COUNT => {}
            DCL_INPUT..=DCL_INPUT_PS_SIV if !hull && !domain && shader.stage != Stage::Geometry => {
                let operand = i.operands.first().ok_or("a declaration without an operand")?;
                declared_inputs.push(Declared { operand, token: i.token, system: i.rest.first().copied().unwrap_or(0) });
            }
            101..=DCL_OUTPUT_SIV => declared_outputs.push(i.operands.first().ok_or("a declaration without an operand")?),
            _ => {}
        }
    }
    for b in &mut bindings {
        let map = match b.kind {
            Kind::Texture => &w.resources,
            Kind::UavTexture => &w.uavs,
            _ => continue,
        };
        if let Some(Resource::Typed { shape, .. }) = map.get(&b.slot) {
            b.is_array = shape.wants_array();
        }
    }
    let order = bindings.iter().filter(|b| b.kind.is_sized()).enumerate();
    let is_buffer = |b: &Binding| matches!(b.kind, Kind::Buffer | Kind::UavBuffer);
    w.sizes = order.clone().filter(|(_, b)| is_buffer(b)).map(|(n, b)| ((b.kind, b.slot), n)).collect();
    let mut leads = String::new();
    for (n, b) in order.filter(|(_, b)| !is_buffer(b)) {
        let (letter, map) = if b.kind == Kind::Texture { ("t", &w.resources) } else { ("u", &w.uavs) };
        if matches!(map.get(&b.slot), Some(Resource::Typed { shape: Buffer, .. })) {
            let _ = writeln!(leads, "    uint {letter}{}_lead = sizes[{n}];", b.slot);
        }
    }
    start.push_str(&leads);
    if !w.sizes.is_empty() || !leads.is_empty() {
        bindings.push(Binding { kind: Kind::Sizes, slot: 0, index: buffers, is_array: None });
        parameters.push(format!("constant uint* sizes [[buffer({buffers})]]"));
        buffers += 1;
    }
    let memory: &[(Memory, &str)] = if capture {
        &[
            (Memory::Info, "constant uint* info"),
            (Memory::Vertices, "device uint* vertices"),
            (Memory::Indices, "const device ushort* indices"),
        ]
    } else if domain_buffer {
        &[
            (Memory::Info, "constant uint* info"),
            (Memory::Points, "const device uint* points"),
            (Memory::Patches, "const device uint* patches"),
            (Memory::Vertices, "device uint* vertices"),
            (Memory::Coordinates, "const device uint4* coordinates"),
        ]
    } else if domain_capture {
        &[
            (Memory::Info, "constant uint* info"),
            (Memory::Points, "const device uint* points"),
            (Memory::Patches, "const device uint* patches"),
            (Memory::Vertices, "device uint* vertices"),
            (Memory::Counts, "device atomic_uint* counts"),
            (Memory::Coordinates, "device uint4* keys"),
        ]
    } else if hull && role == Role::Patch {
        &[
            (Memory::Info, "constant uint* info"),
            (Memory::Vertices, "const device uint* vertices"),
            (Memory::Points, "const device uint* points"),
            (Memory::Patches, "device uint* patches"),
            (Memory::Factors, "device half* factors"),
        ]
    } else if hull {
        &[
            (Memory::Info, "constant uint* info"),
            (Memory::Vertices, "const device uint* vertices"),
            (Memory::Points, "device uint* points"),
        ]
    } else if domain {
        &[
            (Memory::Info, "constant uint* info"),
            (Memory::Points, "const device uint* points"),
            (Memory::Patches, "const device uint* patches"),
        ]
    } else if shader.stage == Stage::Geometry {
        GEOMETRY_MEMORY
    } else {
        &[]
    };
    for (each, text) in memory {
        bindings.push(Binding { kind: Kind::Memory(*each), slot: 0, index: buffers, is_array: None });
        parameters.push(format!("{text} [[buffer({buffers})]]"));
        buffers += 1;
    }
    const METAL_BUFFERS: u32 = 31;
    if buffers > METAL_BUFFERS || samplers > 16 || textures > 128 {
        return Err("the shader uses more resources than Metal allows".into());
    }

    // --- Inputs ---

    let mut fields = String::new(); // of the input structure
    let input_registers = shader.inputs.iter().filter(|e| e.register != u32::MAX).map(|e| e.register + 1).max().unwrap_or(0);
    let geometry_inputs = if shader.stage == Stage::Geometry {
        shader.gs.ok_or("a geometry shader has no declarations")?
            .input_vertices().ok_or("this geometry shader input primitive is not supported")?
    } else {
        0
    };
    if shader.stage == Stage::Geometry {
        if input_registers == 0 {
            return Err("a geometry shader has no input registers".into());
        }
        let _ = writeln!(start, "    uint4 v[{geometry_inputs}][{input_registers}] = {{}};");
    } else if input_registers > 0 {
        let _ = writeln!(start, "    uint4 v[{input_registers}] = {{}};");
    }
    let builtin = |list: &mut Vec<String>, name: &str, ty: &str, attribute: &str| {
        let text = format!("{ty} {name} [[{attribute}]]");
        if !list.contains(&text) {
            list.push(text);
        }
    };
    for d in &declared_inputs {
        let file = d.operand.file;
        let special = match file {
            File::PrimitiveId => Some(("v_primitive", "uint", "primitive_id")),
            File::InputCoverage => Some(("v_coverage", "uint", "sample_mask")),
            File::ThreadId => Some(("v_thread", "uint3", "thread_position_in_grid")),
            File::ThreadGroupId => Some(("v_group", "uint3", "threadgroup_position_in_grid")),
            File::ThreadIdInGroup => Some(("v_thread_in_group", "uint3", "thread_position_in_threadgroup")),
            File::ThreadIndexInGroup => Some(("v_thread_index", "uint", "thread_index_in_threadgroup")),
            _ => None,
        };
        if let Some((name, ty, attribute)) = special {
            builtin(&mut parameters, &format!("in_{name}"), ty, attribute);
            let value = if ty == "uint3" { format!("uint4(in_{name}, 0u)") } else { format!("uint4(in_{name})") };
            let _ = writeln!(start, "    uint4 {name} = {value};");
            continue;
        }
        if file != File::Input {
            continue;
        }
        let register = d.operand.register();
        for e in shader.inputs.iter().filter(|e| e.register == register && e.mask & d.operand.mask != 0) {
            let system = if d.system != 0 { d.system } else { e.system };
            let ty = component_type(e.component);
            let to = components(e.mask);
            let to = letters(&to);
            let mut set = |value: &str| {
                let _ = writeln!(start, "    v[{register}].{to} = ({value}).{to};");
            };
            let is_vertex = shader.stage == Stage::Vertex;
            match system {
                system::VERTEX_ID if capture => set("uint4(in_vertex + info[4])"),
                system::INSTANCE_ID if capture => set("uint4(in_grid.y + info[3])"),
                system::INSTANCE_ID if domain_buffer => set("uint4(in_instance)"),
                system::VERTEX_ID if is_vertex => {
                    // Metal adds the first vertex, Direct3D does not.
                    builtin(&mut parameters, "in_vertex", "uint", "vertex_id");
                    builtin(&mut parameters, "in_base_vertex", "uint", "base_vertex");
                    set("uint4(in_vertex - in_base_vertex)");
                }
                system::INSTANCE_ID if is_vertex => {
                    builtin(&mut parameters, "in_instance", "uint", "instance_id");
                    builtin(&mut parameters, "in_base_instance", "uint", "base_instance");
                    set("uint4(in_instance - in_base_instance)");
                }
                _ if is_vertex => {
                    let name = format!("a{register}");
                    if !fields.contains(&format!(" {name} ")) {
                        let _ = writeln!(fields, "    {} {name} [[attribute({register})]];", ty.name(4));
                    }
                    set(&to_bits(ty, &attribute(register, &ty.name(1), packed), 4));
                }
                system::POSITION => {
                    builtin(&mut parameters, "in_position", "float4", "position");
                    // Metal gives the reciprocal of w.
                    set("as_type<uint4>(float4(in_position.xyz, 1.0 / in_position.w))");
                }
                system::IS_FRONT_FACE => {
                    builtin(&mut parameters, "in_front", "bool", "front_facing");
                    set("uint4(in_front ? ~0u : 0u)");
                }
                system::SAMPLE_INDEX => {
                    builtin(&mut parameters, "in_sample", "uint", "sample_id");
                    set("uint4(in_sample)");
                }
                system::PRIMITIVE_ID => {
                    builtin(&mut parameters, "in_primitive", "uint", "primitive_id");
                    set("uint4(in_primitive)");
                }
                system::TARGET_ARRAY_INDEX => {
                    builtin(&mut parameters, "in_array_index", "uint", "render_target_array_index");
                    set("uint4(in_array_index)");
                }
                system::VIEWPORT_INDEX => {
                    builtin(&mut parameters, "in_viewport", "uint", "viewport_array_index");
                    set("uint4(in_viewport)");
                }
                _ => {
                    let how = match d.token >> 11 & 15 {
                        _ if ty != F => "flat",
                        1 => "flat",
                        3 => "centroid_perspective",
                        4 => "center_no_perspective",
                        5 => "centroid_no_perspective",
                        6 => "sample_perspective",
                        7 => "sample_no_perspective",
                        _ => "center_perspective",
                    };
                    let name = link_name(e);
                    if !fields.contains(&format!(" {name} ")) {
                        let _ = writeln!(fields, "    {} {name} [[user({name}), {how}]];", ty.name(4));
                    }
                    set(&to_bits(ty, &format!("in.{name}"), 4));
                }
            }
        }
    }
    if shader.stage == Stage::Geometry {
        let gs = shader.gs.ok_or("a geometry shader has no declarations")?;
        let region = gs.index_region().ok_or("this geometry shader output is not supported")?;
        parameters.push("uint3 in_grid [[thread_position_in_grid]]".into());
        start.push_str(&geometry_start(gs, input_registers, geometry_inputs, region));
    }
    if !fields.is_empty() {
        let _ = writeln!(globals, "struct In {{\n{fields}}};");
        parameters.insert(0, "In in [[stage_in]]".into());
    }

    // --- Outputs ---

    // A shader joined with a geometry shader may write to registers that nobody needs.
    let written = declared_outputs.iter().filter(|o| o.file == File::Output).map(|o| o.register());
    let registers = if shader.stage == Stage::Geometry {
        shader.outputs.iter().map(|e| e.register).filter(|r| *r != u32::MAX).max().map_or(0, |r| r + 1)
    } else {
        shader.outputs.iter().map(|e| e.register).filter(|r| *r != u32::MAX).chain(written).max().map_or(0, |r| r + 1)
    };
    if shader.stage == Stage::Geometry {
        let gs = shader.gs.ok_or("a geometry shader has no declarations")?;
        w.geometry = Some(GeometryInfo { registers, output: gs.output });
    }
    if registers > 0 {
        let _ = writeln!(start, "    uint4 o[{registers}] = {{}};");
        if hull && role == Role::Patch {
            // Instances of a fork phase write different patch constants. Remember what this
            // instance wrote, since the others are left at zero here.
            let _ = writeln!(start, "    uint4 ow[{registers}] = {{}};");
        }
    }
    let mut fields = String::new(); // of the output structure
    let mut finish = String::new();
    let mut output = |ty: &str, name: &str, attribute: &str, value: &str| {
        let _ = writeln!(fields, "    {ty} {name} [[{attribute}]];");
        let _ = writeln!(finish, "out.{name} = {value};");
    };
    let mut has_output = false;
    if capture || domain_buffer || domain_capture {
        let mut stores = String::new();
        for e in shader.outputs.iter().filter(|e| e.register != u32::MAX) {
            if domain_capture {
                // The generated vertex shader reads whole registers, including components that
                // the output signature leaves unused.
                for c in 0..4 {
                    let _ = writeln!(stores, "vertices[at + {}u] = o[{}].{};", e.register * 4 + c,
                        e.register, LETTERS[c as usize]);
                }
            } else {
                for c in components(e.mask) {
                    let _ = writeln!(stores, "vertices[at + {}u] = o[{}].{};", e.register * 4 + c as u32,
                        e.register, LETTERS[c]);
                }
            }
        }
        w.epilogue = format!("{{ {stores}return; }}\n");
    } else if hull {
        let mut stores = String::new();
        let tess = shader.tess.unwrap_or_default();
        if role == Role::Patch {
            let mut factor_stores = String::new();
            for i in &shader.code {
                if i.op != DCL_OUTPUT_SIV {
                    continue;
                }
                let Some(operand) = i.operands.first() else { continue };
                if operand.file != File::Output {
                    continue;
                }
                let register = operand.register();
                let code = i.rest.first().copied().unwrap_or(0);
                let slot = match (tess.domain, code) {
                    (1, 22) => Some(0),
                    (1, 21) => Some(1),
                    (2, 17) => Some(0),
                    (2, 18) => Some(1),
                    (2, 19) => Some(2),
                    (2, 20) => Some(3),
                    (3, 11) => Some(0),
                    (3, 12) => Some(1),
                    (3, 13) => Some(2),
                    (3, 14) => Some(3),
                    (3, 15) => Some(4),
                    (3, 16) => Some(5),
                    _ => None,
                };
                if let Some(slot) = slot {
                    let bits = components(operand.mask);
                    if bits.len() != 1 {
                        return Err("a tessellation factor is not one component".into());
                    }
                    let all = match tess.domain {
                        1 => 2,
                        2 => 4,
                        _ => 6,
                    };
                    let _ = writeln!(factor_stores,
                        "if (ow[{register}].{}) factors[patch_global * {all}u + {slot}u] = half(as_type<float>(o[{register}].{}));",
                        LETTERS[bits[0]], LETTERS[bits[0]]);
                }
            }
            let _ = writeln!(stores, "uint at = patch_global * info[7];");
            for register in 0..registers as u32 {
                for c in 0..4 {
                    let _ = writeln!(stores, "if (ow[{register}].{} & 0x{:x}u) patches[at + {}u] = o[{register}].{};",
                        LETTERS[c], 1u32 << c, register * 4 + c as u32, LETTERS[c]);
                }
            }
            stores.push_str(&factor_stores);
        } else {
            let _ = writeln!(stores, "uint at = (patch_global * info[5] + in_grid.x) * info[6];");
            for e in shader.outputs.iter().filter(|e| e.register != u32::MAX) {
                for c in components(e.mask) {
                    let _ = writeln!(stores, "points[at + {}u] = o[{}].{};", e.register * 4 + c as u32,
                        e.register, LETTERS[c]);
                }
            }
        }
        w.epilogue = format!("{{ {stores}return; }}\n");
    } else {
        if matches!(shader.stage, Stage::Vertex | Stage::Domain) {
            let (f, fin) = vertex_output_fields(&shader.outputs, |register| format!("o[{register}]"));
            fields.push_str(&f);
            finish.push_str(&fin);
    } else if shader.stage == Stage::Pixel {
        for e in shader.outputs.iter().filter(|e| e.register < 8) {
            let ty = component_type(e.component);
            let register = format!("o[{}]", e.register);
            let value = if ty == U { register } else { format!("as_type<{}>({register})", ty.name(4)) };
            let place = match (dual_source, e.register) {
                (true, n @ 0..=1) => format!("color(0), index({n})"),
                (true, _) => continue,
                (false, n) => format!("color({n})"),
            };
            output(&ty.name(4), &format!("color{}", e.register), &place, &value);
        }
        for o in &declared_outputs {
            let how = match o.file {
                File::OutputDepth => "any",
                File::OutputDepthGreaterEqual => "greater",
                File::OutputDepthLessEqual => "less",
                File::OutputCoverage => {
                    let _ = writeln!(start, "    uint4 o_coverage = ~0u;");
                    output("uint", "coverage", "sample_mask", &format!("o_coverage.x & 0x{:x}u", !packed));
                    continue;
                }
                _ => continue,
            };
            let _ = writeln!(start, "    uint4 o_depth = 0u;");
            output("float", "depth", &format!("depth({how})"), "as_type<float>(o_depth.x)");
        }
        if packed != 0 && !declared_outputs.iter().any(|o| o.file == File::OutputCoverage) {
            output("uint", "coverage", "sample_mask", &format!("0x{:x}u", !packed));
        }
    }
        has_output = !fields.is_empty();
        if has_output {
            let _ = writeln!(globals, "struct Out {{\n{fields}}};");
            w.epilogue = format!("{{ Out out;\n{finish}return out; }}\n");
        } else {
            w.epilogue = "return;\n".into();
        }
    }
    if shader.stage == Stage::Geometry {
        w.epilogue = "counts[gs_invocation] = gs_index_slot;\n".into();
    }

    // --- Code ---

    if capture {
        start.insert_str(0, CAPTURE_START);
        parameters.push("uint2 in_grid [[thread_position_in_grid]]".into());
    } else if domain_buffer {
        start.insert_str(0, "    uint at = in_grid * info[0];\n");
        start.insert_str(0, "    uint in_instance = as_type<uint>(coordinates[in_grid].w);\n");
        if w.domain == 2 {
            start.insert_str(0, "    float3 in_domain = float3(in_xy, 1.0 - in_xy.x - in_xy.y);\n");
            start.insert_str(0, "    float2 in_xy = as_type<float2>(coordinates[in_grid].xy);\n");
        } else {
            start.insert_str(0, "    float2 in_domain = as_type<float2>(coordinates[in_grid].xy);\n");
        }
        start.insert_str(0, "    uint in_patch = coordinates[in_grid].z;\n");
        start.insert_str(0, "    if (coordinates[in_grid].z == ~0u) return;\n");
        parameters.push("uint in_grid [[thread_position_in_grid]]".into());
    } else if domain_capture {
        let ty = if w.domain == 3 { "float2" } else { "float3" };
        parameters.push("uint in_patch [[patch_id]]".into());
        parameters.push(format!("{ty} in_domain [[position_in_patch]]"));
        start.insert_str(0, "    uint at = slot * info[0];\n");
        start.insert_str(0, "    keys[slot] = uint4(uint(rint(in_domain.x * 65536.0)), uint(rint(in_domain.y * 65536.0)), in_patch, 0u);\n");
        start.insert_str(0, "    uint slot = min(atomic_fetch_add_explicit(counts, 1u, memory_order_relaxed), info[2] - 1u);\n");
    } else if hull {
        start.insert_str(0, HULL_START);
        parameters.push("uint2 in_grid [[thread_position_in_grid]]".into());
    } else if domain {
        let ty = if w.domain == 3 { "float2" } else { "float3" };
        parameters.push("uint in_patch [[patch_id]]".into());
        parameters.push(format!("{ty} in_domain [[position_in_patch]]"));
    }
    for i in &shader.code {
        w.instruction(i)?;
    }
    let (kind, result) = if capture || hull || domain_buffer {
        ("kernel".to_string(), "void")
    } else {
        match shader.stage {
            Stage::Vertex => ("vertex".to_string(), if has_output { "Out" } else { "void" }),
            Stage::Domain => {
                let tess = shader.tess.unwrap_or_default();
                let domain = if tess.domain == 3 { "quad" } else { "triangle" };
                let inputs = if tess.input_count != 0 {
                    tess.input_count
                } else if tess.domain == 3 {
                    4
                } else {
                    3
                };
                (format!("[[patch({domain}, {inputs})]] vertex"), if has_output { "Out" } else { "void" })
            }
            Stage::Pixel => ("fragment".to_string(), if has_output { "Out" } else { "void" }),
            Stage::Compute => ("kernel".to_string(), "void"),
            Stage::Geometry => ("kernel".to_string(), "void"),
            other => return Err(format!("{other:?} shaders are not supported")),
        }
    };
    let early = if early_tests && shader.stage == Stage::Pixel { "[[early_fragment_tests]] " } else { "" };
    let source = format!(
        "{HELPERS}{}{globals}{early}{kind} {result} {ENTRY}({}) {{\n{start}{}}}\n", crate::doubles::needed(&w.body), parameters.join(", "), w.body
    );
    let stride = if capture || hull || domain_buffer || domain_capture {
        shader.outputs.iter().filter(|e| e.register != u32::MAX).map(|e| (e.register + 1) * 4).max().unwrap_or(4)
    } else {
        0
    };
    Ok(Translated { source, bindings, threads, registers: None, stride })
}
