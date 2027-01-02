//! Reads compiled shaders of Direct3D 10 and 11 (shader models 4 and 5).
//!
//! The file is a container with parts. The code is a list of 32-bit tokens, described in
//! Microsoft's d3d11TokenizedProgramFormat.hpp.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Pixel,
    Vertex,
    Geometry,
    Hull,
    Domain,
    Compute,
    /// These two exist only from model 6.5 on.
    Mesh,
    Amplification,
    /// All kinds for ray tracing. They come in libraries.
    Rays,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Component {
    Uint,
    Int,
    Float,
}

/// Numbers of system values, as in signatures and in declarations.
pub mod system {
    pub const POSITION: u32 = 1;
    pub const CLIP_DISTANCE: u32 = 2;
    pub const TARGET_ARRAY_INDEX: u32 = 4;
    pub const VIEWPORT_INDEX: u32 = 5;
    pub const VERTEX_ID: u32 = 6;
    pub const PRIMITIVE_ID: u32 = 7;
    pub const INSTANCE_ID: u32 = 8;
    pub const IS_FRONT_FACE: u32 = 9;
    pub const SAMPLE_INDEX: u32 = 10;
}

/// A value that comes in or goes out.
#[derive(Clone, Debug)]
pub struct Element {
    pub name: String,
    pub index: u32,
    pub system: u32,
    pub component: Component,
    /// The output stream of a geometry shader element.
    pub stream: u32,
    /// u32::MAX for special ones such as the depth.
    pub register: u32,
    /// One bit for each component of the register.
    pub mask: u8,
}

#[derive(Clone, Debug)]
pub struct Shader {
    pub stage: Stage,
    pub inputs: Vec<Element>,
    pub outputs: Vec<Element>,
    /// Patch constants from the PCSG signature.
    pub patch: Vec<Element>,
    pub tess: Option<Tess>,
    /// How a geometry shader takes primitives and gives them back.
    pub gs: Option<Gs>,
    /// Which part of a hull shader this is.
    pub hull_phase: Option<HullPhase>,
    pub code: Vec<Instruction>,
    pub registers: Registers,
}
impl Shader {
    /// Whether something must be calculated exactly as written: an instruction is `precise`, or the whole shader is strict.
    pub fn is_exact(&self) -> bool {
        use crate::op::*;
        const PRECISE: u32 = 0xf << 19;
        const MAY_REORDER: u32 = 1 << 11;
        let calculates = |op| matches!(op, ADD | DIV | DP2 | DP3 | DP4 | EXP | FRC | LOG | MAD | MIN | MAX | MUL | SQRT | RSQ | SINCOS | RCP);
        !self.code.iter().any(|i| i.op == DCL_GLOBAL_FLAGS && i.token & MAY_REORDER != 0)
            || self.code.iter().any(|i| calculates(i.op) && i.token & PRECISE != 0)
    }
}
/// The tessellation that a hull or domain shader uses.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tess {
    /// D3D11_SB_TESSELLATOR_DOMAIN: 1 lines, 2 triangles, 3 quads.
    pub domain: u32,
    /// The partition mode, from 1 to 4.
    pub partition: u32,
    /// Points, lines, clockwise and counter-clockwise triangles, from 1 to 4.
    pub primitive: u32,
    pub input_count: u32,
    pub output_count: u32,
    pub most: f32,
}
/// A geometry shader's declarations.
#[derive(Clone, Copy, Debug)]
pub struct Gs {
    /// D3D10_SB_PRIMITIVE: 1 points, 2 lines, 3 triangles, 6 lines with adjacency, 7 triangles with adjacency.
    pub input: u32,
    /// D3D10_SB_PRIMITIVE_TOPOLOGY: 1 points, 2 lines, 3 line strips, 4 triangles, 5 triangle strips.
    pub output: u32,
    /// The most vertices that one invocation may write.
    pub most: u32,
    /// The number of times the shader runs for each input primitive.
    pub instances: u32,
}
impl Default for Gs {
    fn default() -> Self {
        Gs { input: 0, output: 0, most: 0, instances: 1 }
    }
}
impl Gs {
    /// The vertices of one input primitive, including its adjacent vertices.
    pub fn input_vertices(self) -> Option<u32> {
        match self.input {
            1 => Some(1),
            2 => Some(2),
            3 => Some(3),
            6 => Some(4),
            7 => Some(6),
            _ => None,
        }
    }
    /// How many generated indices one invocation can need for its output.
    pub fn index_region(self) -> Option<u32> {
        let most = self.most;
        let region = match self.output {
            1 => most,
            2 => most / 2 * 2,
            3 => most.saturating_sub(1) * 2,
            4 => most / 3 * 3,
            5 => most.saturating_sub(2) * 3,
            _ => return None,
        };
        (most > 0 && most <= 1024).then_some(region)
    }
    /// The vertices of one output primitive.
    pub fn output_vertices(self) -> Option<u32> {
        match self.output {
            1 => Some(1),
            2 | 3 => Some(2),
            4 | 5 => Some(3),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HullPhase {
    Control,
    Fork(u32),
    Join(u32),
}

/// The register and the space of each slot, if they are different from the slot and 0.
#[derive(Clone, Debug, Default)]
pub struct Registers(std::collections::BTreeMap<u32, (u32, u32)>);
impl Registers {
    pub fn of(&self, slot: u32) -> (u32, u32) {
        self.0.get(&slot).copied().unwrap_or((slot, 0))
    }
}

#[derive(Clone, Debug)]
pub struct Instruction {
    pub op: u32,
    /// The whole first token, for the flags in its middle.
    pub token: u32,
    /// Added to the coordinates of texture functions.
    pub offset: [i32; 3],
    pub operands: Vec<Operand>,
    /// Tokens after the operands, or the contents of custom data.
    pub rest: Vec<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum File {
    Temp,
    Input,
    Output,
    IndexableTemp,
    Immediate,
    Sampler,
    Resource,
    ConstantBuffer,
    ImmediateConstantBuffer,
    PrimitiveId,
    OutputDepth,
    Null,
    Rasterizer,
    OutputCoverage,
    Uav,
    Shared,
    ThreadId,
    ThreadGroupId,
    ThreadIdInGroup,
    InputCoverage,
    ThreadIndexInGroup,
    OutputDepthGreaterEqual,
    OutputDepthLessEqual,
    Other(u32),
}

#[derive(Clone, Debug)]
pub struct Index {
    pub offset: u32,
    pub relative: Option<Box<Operand>>,
}

#[derive(Clone, Debug)]
pub struct Operand {
    pub file: File,
    /// 0, 1 or 4.
    pub components: u8,
    /// Which components a destination writes.
    pub mask: u8,
    /// Where each component of a source comes from.
    pub swizzle: [u8; 4],
    pub index: Vec<Index>,
    pub negate: bool,
    pub absolute: bool,
    pub immediate: [u32; 4],
}
impl Operand {
    pub fn register(&self) -> u32 {
        self.index.first().map_or(0, |i| i.offset)
    }
}

type Result<T> = std::result::Result<T, String>;

fn word(data: &[u8], at: usize) -> Result<u32> {
    let bytes = data.get(at..at.wrapping_add(4)).ok_or("the shader is cut off")?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}

/// The size that a container says it has.
pub fn container_size(header: &[u8]) -> Result<usize> {
    if header.get(..4) != Some(b"DXBC") {
        return Err("not a compiled shader".into());
    }
    Ok(word(header, 24)? as usize)
}

/// The parts of a container with their names.
pub fn parts(data: &[u8]) -> Result<Vec<(&[u8], &[u8])>> {
    container_size(data)?;
    let count = word(data, 28)? as usize;
    if count > 64 {
        return Err("too many parts in a shader".into());
    }
    let part = |i: usize| {
        let at = word(data, 32 + i * 4)? as usize;
        let len = word(data, at + 4)? as usize;
        let body = data.get(at + 8..(at + 8).saturating_add(len)).ok_or("a part of the shader is cut off")?;
        Ok((&data[at..at + 4], body))
    };
    (0..count).map(part).collect()
}

/// The contents of one part.
pub fn part<'a>(data: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    parts(data).ok()?.into_iter().find(|(n, _)| n == name).map(|(_, body)| body)
}

/// `size` is that of an element. Later forms have more fields at the start or at the end.
fn signature(data: &[u8], size: usize, first: usize) -> Result<Vec<Element>> {
    let count = word(data, 0)? as usize;
    if count > 1024 {
        return Err("the signature is too long".into());
    }
    let element = |i: usize| {
        let field = |n: usize| word(data, 8 + i * size + first + n * 4);
        let name = data.get(field(0)? as usize..).ok_or("bad name in a signature")?;
        let len = name.iter().position(|c| *c == 0).ok_or("bad name in a signature")?;
        Ok(Element {
            name: String::from_utf8_lossy(&name[..len]).to_uppercase(),
            index: field(1)?,
            system: field(2)?,
            component: match field(3)? {
                1 => Component::Uint,
                2 => Component::Int,
                _ => Component::Float,
            },
            stream: if first == 0 { 0 } else { word(data, 8 + i * size)? },
            register: field(4)?,
            mask: field(5)? as u8 & 15,
        })
    };
    (0..count).map(element).collect()
}

/// The inputs of a shader, which an input layout is checked against.
pub fn inputs(data: &[u8]) -> Result<Vec<Element>> {
    for (name, body) in parts(data)? {
        match name {
            b"ISGN" => return signature(body, 24, 0),
            b"ISG1" => return signature(body, 32, 4),
            _ => {}
        }
    }
    Err("the shader has no input signature".into())
}

pub fn parse(data: &[u8]) -> Result<Shader> {
    let mut outputs = Vec::new();
    let mut patch = Vec::new();
    let mut code = None;
    for (name, body) in parts(data)? {
        match name {
            b"OSGN" => outputs = signature(body, 24, 0)?,
            b"OSG5" => outputs = signature(body, 28, 4)?,
            b"OSG1" => outputs = signature(body, 32, 4)?,
            b"PCSG" => patch = signature(body, 24, 0)?,
            b"PCS1" => patch = signature(body, 32, 4)?,
            b"SHDR" | b"SHEX" => code = Some(body),
            b"DXIL" => return Err("shader model 6 is not supported".into()),
            _ => {}
        }
    }
    let tokens: Vec<u32> =
        code.ok_or("the shader has no code")?.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
    let version = *tokens.first().ok_or("the shader is empty")?;
    let stage = match version >> 16 {
        0 => Stage::Pixel,
        1 => Stage::Vertex,
        2 => Stage::Geometry,
        3 => Stage::Hull,
        4 => Stage::Domain,
        5 => Stage::Compute,
        other => return Err(format!("unknown kind of shader {other}")),
    };
    let len = tokens.get(1).map_or(0, |n| *n as usize).min(tokens.len());
    let mut code = Vec::new();
    let mut at = 2;
    while at < len {
        let (instruction, next) = instruction(&tokens[..len], at)?;
        code.push(instruction);
        at = next;
    }
    let mut tess = None;
    if matches!(stage, Stage::Hull | Stage::Domain) {
        let mut found = Tess { most: 64.0, ..Tess::default() };
        for i in &code {
            match i.op {
                crate::op::DCL_INPUT_CONTROL_POINT_COUNT => found.input_count = i.token >> 11 & 0x3f,
                crate::op::DCL_OUTPUT_CONTROL_POINT_COUNT => found.output_count = i.token >> 11 & 0x3f,
                crate::op::DCL_TESS_DOMAIN => found.domain = i.token >> 11 & 3,
                crate::op::DCL_TESS_PARTITIONING => found.partition = i.token >> 11 & 7,
                crate::op::DCL_TESS_OUTPUT_PRIMITIVE => found.primitive = i.token >> 11 & 7,
                crate::op::DCL_HS_MAX_TESSFACTOR if !i.rest.is_empty() => found.most = f32::from_bits(i.rest[0]),
                _ => {}
            }
        }
        tess = Some(found);
    }
    let mut gs = None;
    if stage == Stage::Geometry {
        let mut found = Gs::default();
        for i in &code {
            match i.op {
                crate::op::DCL_GS_INPUT => found.input = i.token >> 11 & 0x3f,
                crate::op::DCL_GS_OUTPUT => found.output = i.token >> 11 & 0x7f,
                crate::op::DCL_GS_MOST_VERTICES if !i.rest.is_empty() => found.most = i.rest[0],
                crate::op::DCL_GS_INSTANCE_COUNT if !i.rest.is_empty() => found.instances = i.rest[0],
                _ => {}
            }
        }
        gs = Some(found);
    }
    const MODEL_5_1: u32 = 0x51;
    let registers = if version & 0xff == MODEL_5_1 { number_resources(&mut code)? } else { Registers::default() };
    Ok(Shader { stage, inputs: inputs(data).unwrap_or_default(), outputs, patch, tess, gs, hull_phase: None, code, registers })
}
/// The control point phase of a shader that has none, which means that the points stay as they are.
fn copy_points(shader: &Shader) -> Vec<Instruction> {
    use crate::op::*;
    const POINT_NUMBER: u32 = 22;
    let operand = |file, mask, index| Operand {
        file, components: 4, mask, swizzle: [0, 1, 2, 3], index, negate: false, absolute: false, immediate: [0; 4],
    };
    let at = |offset| Index { offset, relative: None };
    let point = Operand { components: 1, swizzle: [0; 4], ..operand(File::Other(POINT_NUMBER), 1, Vec::new()) };
    let instruction = |op, operands| Instruction { op, token: op, offset: [0; 3], operands, rest: Vec::new() };
    let mut code = Vec::new();
    for e in &shader.outputs {
        const DCL_OUTPUT: u32 = 101;
        let to = operand(File::Output, e.mask, vec![at(e.register)]);
        code.push(instruction(DCL_OUTPUT, vec![to.clone()]));
    }
    for e in &shader.outputs {
        let from = vec![Index { offset: 0, relative: Some(Box::new(point.clone())) }, at(e.register)];
        code.push(instruction(MOV, vec![operand(File::Output, e.mask, vec![at(e.register)]), operand(File::Input, 0, from)]));
    }
    code.push(instruction(RET, Vec::new()));
    code
}
/// Splits a hull shader into its control point phase and its patch constant phases.
pub fn hull_phases(shader: &Shader) -> Result<Vec<Shader>> {
    use crate::op::*;
    if shader.stage != Stage::Hull {
        return Err("only a hull shader has phases".into());
    }
    let mut preamble = Vec::new();
    let mut phases: Vec<(HullPhase, Vec<Instruction>)> = Vec::new();
    for i in &shader.code {
        match i.op {
            HS_DECLS | DCL_INPUT_CONTROL_POINT_COUNT..=DCL_HS_MAX_TESSFACTOR => {}
            HS_CONTROL_POINT_PHASE => {
                phases.push((HullPhase::Control, Vec::new()));
            }
            HS_FORK_PHASE => {
                phases.push((HullPhase::Fork(0), Vec::new()));
            }
            HS_JOIN_PHASE => {
                phases.push((HullPhase::Join(0), Vec::new()));
            }
            DCL_HS_FORK_PHASE_INSTANCE_COUNT | DCL_HS_JOIN_PHASE_INSTANCE_COUNT => {
                let count = i.rest.first().copied().unwrap_or(0);
                if let Some((phase, _)) = phases.last_mut() {
                    *phase = match *phase {
                        HullPhase::Fork(_) => HullPhase::Fork(count),
                        HullPhase::Join(_) => HullPhase::Join(count),
                        other => other,
                    };
                }
            }
            _ => match phases.last_mut() {
                Some((_, code)) => code.push(i.clone()),
                None => preamble.push(i.clone()),
            },
        }
    }
    if !phases.iter().any(|(kind, _)| *kind == HullPhase::Control) {
        phases.insert(0, (HullPhase::Control, copy_points(shader)));
    }
    let mut result = Vec::new();
    for (kind, phase) in phases {
        let mut code = preamble.clone();
        code.extend(phase);
        let mut split = shader.clone();
        split.code = code;
        split.hull_phase = Some(kind);
        if matches!(kind, HullPhase::Fork(_) | HullPhase::Join(_)) {
            split.outputs = shader.patch.clone();
        }
        result.push(split);
    }
    Ok(result)
}

/// In shader model 5.1 a declaration names a range of registers in a space, and instructions
/// use a register of a range. Here every register that is used gets a slot, so that the rest of
/// the code looks like in model 5.0.
fn number_resources(code: &mut Vec<Instruction>) -> Result<Registers> {
    use super::op::*;
    let is_resource = |file| matches!(file, File::ConstantBuffer | File::Resource | File::Sampler | File::Uav);
    let is_declaration = |op| {
        matches!(op, DCL_RESOURCE | DCL_CONSTANT_BUFFER | DCL_SAMPLER | DCL_UAV_TYPED..=DCL_UAV_STRUCTURED
            | DCL_RESOURCE_RAW | DCL_RESOURCE_STRUCTURED)
    };
    /// Kind, range and register. The place in the list is the slot.
    type Used = Vec<(File, u32, u32)>;
    fn number(o: &mut Operand, used: &mut Used, is_resource: &impl Fn(File) -> bool) -> Result<()> {
        if is_resource(o.file) && o.index.len() >= 2 {
            if o.index[1].relative.is_some() {
                return Err("choosing a resource with a calculated number is not supported".into());
            }
            let what = (o.file, o.index[0].offset, o.index[1].offset);
            let slot = used.iter().position(|u| *u == what).unwrap_or_else(|| {
                used.push(what);
                used.len() - 1
            });
            o.index.remove(0);
            o.index[0].offset = slot as u32;
        }
        o.index.iter_mut().flat_map(|i| &mut i.relative).try_for_each(|r| number(r, used, is_resource))
    }
    let mut used = Used::new();
    for i in code.iter_mut().filter(|i| !is_declaration(i.op)) {
        i.operands.iter_mut().try_for_each(|o| number(o, &mut used, &is_resource))?;
    }
    let mut registers = Registers::default();
    for i in std::mem::take(code) {
        if !is_declaration(i.op) {
            code.push(i);
            continue;
        }
        let operand = i.operands.first().ok_or("a declaration without an operand")?;
        let space = *i.rest.last().ok_or("a declaration without a space")?;
        for (slot, (file, range, register)) in used.iter().enumerate() {
            if (*file, *range) == (operand.file, operand.register()) {
                registers.0.insert(slot as u32, (*register, space));
                let mut copy = i.clone();
                copy.operands[0].index = vec![Index { offset: slot as u32, relative: None }];
                code.push(copy);
            }
        }
    }
    Ok(registers)
}

/// Joins a geometry shader that only copies each triangle, perhaps to another layer, with the
/// vertex shader before it. Such shaders exist because a vertex shader could not choose the layer
/// in Direct3D 11. The result is the vertex shader with the names of the other one's outputs.
pub fn join(vertex: &Shader, geometry: &Shader) -> Result<Shader> {
    use super::op::*;
    const TRIANGLES: u32 = 3;
    const TRIANGLE_STRIP: u32 = 5;
    let refuse = |why: &str| Err(format!("geometry shaders that {why} are not supported"));
    let mut vertices = 0;
    let mut has_cut = false;
    // For each output register and component: the input register, once for each vertex.
    let mut sources: [std::collections::BTreeMap<(u32, usize), u32>; 3] = Default::default();
    for i in &geometry.code {
        match i.op {
            DCL_GS_INPUT if i.token >> 11 & 0x3f == TRIANGLES => {}
            DCL_GS_OUTPUT if i.token >> 11 & 0x7f == TRIANGLE_STRIP => {}
            DCL_GS_INPUT | DCL_GS_OUTPUT => return refuse("change the kind of primitive"),
            DCL_GLOBAL_FLAGS | DCL_GS_MOST_VERTICES | DCL_STREAM | DCL_INPUT..=DCL_OUTPUT_SIV | DCL_TEMPS | NOP | RET => {}
            EMIT | EMIT_STREAM => vertices += 1,
            CUT | CUT_STREAM if vertices == 3 => has_cut = true,
            MOV if vertices < 3 && !has_cut => {
                let [to, from] = &i.operands[..] else { return refuse("calculate") };
                let whole = |o: &Operand| o.index.iter().all(|x| x.relative.is_none()) && !o.negate && !o.absolute;
                let same_vertex = from.index.len() == 2 && from.index[0].offset == vertices as u32;
                const SATURATE: u32 = 1 << 13;
                if to.file != File::Output || from.file != File::Input || !whole(to) || !whole(from) || !same_vertex
                    || i.token & SATURATE != 0
                {
                    return refuse("calculate");
                }
                for c in (0..4).filter(|c| to.mask >> c & 1 != 0) {
                    if from.swizzle[c] as usize != c {
                        return refuse("reorder components");
                    }
                    sources[vertices].insert((to.register(), c), from.index[1].offset);
                }
            }
            _ => return refuse("calculate"),
        }
    }
    if vertices != 3 {
        return refuse("add or remove vertices");
    }
    if sources[0] != sources[1] || sources[0] != sources[2] {
        return refuse("treat vertices differently");
    }
    let outputs = geometry.outputs.iter().map(|e| {
        let mut from = (0..4).filter(|c| e.mask >> c & 1 != 0).map(|c| sources[0].get(&(e.register, c)).copied());
        let register = from.next().flatten().ok_or("a geometry shader leaves an output open")?;
        if from.any(|other| other != Some(register)) {
            return Err("geometry shaders that mix registers are not supported".to_string());
        }
        Ok(Element { register, ..e.clone() })
    });
    Ok(Shader { outputs: outputs.collect::<Result<_>>()?, ..vertex.clone() })
}

/// How many operands follow. The other tokens of declarations go to `rest`.
fn operand_count(op: u32) -> Option<usize> {
    use super::op::*;
    Some(match op {
        DCL_TEMPS | DCL_INDEXABLE_TEMP | DCL_GLOBAL_FLAGS | DCL_THREAD_GROUP | 92..=94 | 113..=116 | 147..=154
        | DCL_GS_INSTANCE_COUNT => 0,
        DCL_RESOURCE..=DCL_INDEX_RANGE
        | DCL_INPUT..=DCL_OUTPUT_SIV
        | DCL_UAV_TYPED..=DCL_RESOURCE_STRUCTURED
        | 143 => 1,
        _ => return None, // all that there are
    })
}

fn instruction(tokens: &[u32], start: usize) -> Result<(Instruction, usize)> {
    const CUT_OFF: &str = "an instruction is cut off";
    let token = tokens[start];
    let op = token & 0x7ff;
    if op == super::op::CUSTOM_DATA {
        let len = *tokens.get(start + 1).ok_or(CUT_OFF)? as usize;
        let rest = tokens.get(start + 2..start.saturating_add(len.max(2))).ok_or(CUT_OFF)?.to_vec();
        return Ok((Instruction { op, token, offset: [0; 3], operands: Vec::new(), rest }, start + len.max(2)));
    }
    let len = (token >> 24 & 0x7f) as usize;
    if len == 0 {
        return Err("an instruction without a length".into());
    }
    let tokens = tokens.get(start..start + len).ok_or(CUT_OFF)?;
    let mut at = 1;
    let mut offset = [0; 3];
    let mut extended = token >> 31 != 0;
    while extended {
        let t = *tokens.get(at).ok_or(CUT_OFF)?;
        at += 1;
        const SAMPLE_CONTROLS: u32 = 1;
        if t & 0x3f == SAMPLE_CONTROLS {
            // Three signed numbers of four bits.
            offset = [9, 13, 17].map(|shift| (t << (28 - shift)) as i32 >> 28);
        }
        extended = t >> 31 != 0;
    }
    let mut operands = Vec::new();
    let limit = operand_count(op).unwrap_or(usize::MAX);
    while at < len && operands.len() < limit {
        operands.push(operand(tokens, &mut at)?);
    }
    Ok((Instruction { op, token, offset, operands, rest: tokens[at..].to_vec() }, start + len))
}

fn operand(tokens: &[u32], at: &mut usize) -> Result<Operand> {
    fn take(tokens: &[u32], at: &mut usize) -> Result<u32> {
        *at += 1;
        Ok(tokens.get(*at - 1).copied().ok_or("an operand is cut off")?)
    }
    let mut next = || take(tokens, at);
    let token = next()?;
    let mut result = Operand {
        file: file(token >> 12 & 0xff),
        components: 0,
        mask: 0,
        swizzle: [0, 1, 2, 3],
        index: Vec::new(),
        negate: false,
        absolute: false,
        immediate: [0; 4],
    };
    match token & 3 {
        0 => {}
        1 => (result.components, result.mask, result.swizzle) = (1, 1, [0; 4]),
        2 => {
            result.components = 4;
            let field = token >> 4;
            match token >> 2 & 3 {
                0 => result.mask = field as u8 & 15,
                1 => result.swizzle = [0, 2, 4, 6].map(|shift| (field >> shift) as u8 & 3),
                2 => result.swizzle = [field as u8 & 3; 4],
                _ => return Err("bad operand".into()),
            }
        }
        _ => return Err("an operand with an unknown size".into()),
    }
    let mut extended = token >> 31 != 0;
    while extended {
        let t = next()?;
        const MODIFIER: u32 = 1;
        if t & 0x3f == MODIFIER {
            result.negate = t >> 6 & 1 != 0;
            result.absolute = t >> 7 & 1 != 0;
        }
        extended = t >> 31 != 0;
    }
    if result.file == File::Immediate {
        if result.components == 4 {
            result.immediate = [next()?, next()?, next()?, next()?];
        } else {
            result.immediate = [next()?; 4];
        }
        result.swizzle = [0, 1, 2, 3];
    }
    for i in 0..token >> 20 & 3 {
        let kind = token >> (22 + i * 3) & 7;
        let offset = match kind {
            0 | 3 => take(tokens, at)?,
            1 | 4 => (take(tokens, at)?, take(tokens, at)?).1, // the high half comes first
            2 => 0,
            _ => return Err("bad index of an operand".into()),
        };
        let relative = if kind >= 2 { Some(Box::new(operand(tokens, at)?)) } else { None };
        result.index.push(Index { offset, relative });
    }
    Ok(result)
}

fn file(number: u32) -> File {
    match number {
        0 => File::Temp,
        1 => File::Input,
        2 => File::Output,
        3 => File::IndexableTemp,
        4 => File::Immediate,
        6 => File::Sampler,
        7 => File::Resource,
        8 => File::ConstantBuffer,
        9 => File::ImmediateConstantBuffer,
        11 => File::PrimitiveId,
        12 => File::OutputDepth,
        13 => File::Null,
        14 => File::Rasterizer,
        15 => File::OutputCoverage,
        30 => File::Uav,
        31 => File::Shared,
        32 => File::ThreadId,
        33 => File::ThreadGroupId,
        34 => File::ThreadIdInGroup,
        35 => File::InputCoverage,
        36 => File::ThreadIndexInGroup,
        38 => File::OutputDepthGreaterEqual,
        39 => File::OutputDepthLessEqual,
        other => File::Other(other),
    }
}
