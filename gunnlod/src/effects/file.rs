//! Reads compiled effects of the targets fx_4_0 and fx_4_1.
//!
//! The part FX10 of the container begins with counts. After them come data of all kinds without an order: names, types,
//! shaders and values. Then follow tables of numbers that point into the data: constant buffers with their variables,
//! objects, the same for what belongs to a pool, and techniques. This form was found by compiling small effects.
use super::expression::Expression;
use super::passes::{Assignment, Pass, Technique, Value};
use super::variables::{class, converted, scalar, Member, Store};
use super::*;
use crate::calls::ten;
use crate::context::{GEOMETRY, PIXEL, VERTEX};
use crate::dxbc;
use crate::resource::{bind, create, CreateShaderResourceView, Desc, Dimension};
use crate::state::{BlendDesc, TargetBlend};
use std::collections::HashMap;

type Result<T> = std::result::Result<T, String>;

const VERSION_4_1: u32 = 0xfeff_1011;
const VERSIONS: [u32; 2] = [0xfeff_1001, VERSION_4_1];
/// More would not be an effect but a broken file.
const MOST: u32 = 1 << 16;

mod kind {
    pub const TEXT: u32 = 1;
    pub const BLEND: u32 = 2;
    pub const DEPTH: u32 = 3;
    pub const RASTER: u32 = 4;
    pub const PIXEL_SHADER: u32 = 5;
    pub const VERTEX_SHADER: u32 = 6;
    pub const GEOMETRY_SHADER: u32 = 7;
    /// A geometry shader with outputs to buffers.
    pub const STREAMS: u32 = 8;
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

fn word(data: &[u8], at: usize) -> Result<u32> {
    let bytes = data.get(at..at.wrapping_add(4)).ok_or("the data is cut off")?;
    Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
}
struct Reader<'a> {
    core: &'a mut Core,
    /// Of the core. It stays where it is.
    data: &'a [u8],
    tables: &'a [u8],
    at: usize,
    version: u32,
    types: HashMap<u32, *const Type>,
    /// What the last sampler says about its texture: the name and the element.
    texture: Option<(u32, u32)>,
}
impl Reader<'_> {
    fn next(&mut self) -> Result<u32> {
        self.at += 4;
        word(self.tables, self.at - 4)
    }
    fn words<const N: usize>(&mut self) -> Result<[u32; N]> {
        let mut all = [0; N];
        for one in &mut all {
            *one = self.next()?;
        }
        Ok(all)
    }
    fn count(&mut self) -> Result<u32> {
        self.next().and_then(|n| if n < MOST { Ok(n) } else { Err("a table is too long".into()) })
    }
    /// Null if there is none.
    fn name(&self, at: u32) -> Result<*const c_char> {
        if at == 0 {
            return Ok(std::ptr::null());
        }
        let text = self.data.get(at as usize..).and_then(|t| CStr::from_bytes_until_nul(t).ok());
        text.map(CStr::as_ptr).ok_or_else(|| "a name has no end".into())
    }
    fn text(&self, at: u32) -> Result<&'static CStr> {
        let name = self.name(at)?;
        // It lives as long as the core, and is only used while that is read.
        Ok(if name.is_null() { c"" } else { unsafe { CStr::from_ptr(name) } })
    }
    /// Something with its size in front of it.
    fn block(&self, at: u32) -> Result<&'static [u8]> {
        let at = at as usize;
        let size = word(self.data, at)? as usize;
        let bytes = self.data.get(at + 4..(at + 4).saturating_add(size)).ok_or("a block is cut off")?;
        Ok(unsafe { std::slice::from_raw_parts(bytes.as_ptr(), size) })
    }

    // --- Types ---

    fn kind(&mut self, at: u32, depth: u32) -> Result<*const Type> {
        const NUMBER: u32 = 1;
        const OBJECT: u32 = 2;
        const STRUCTURE: u32 = 3;
        const DEEPEST: u32 = 16;
        if let Some(known) = self.types.get(&at) {
            return Ok(*known);
        }
        if depth > DEEPEST {
            return Err("types lie too deep in each other".into());
        }
        let field = |i: u32| word(self.data, (at + i * 4) as usize);
        let (form, more) = (field(1)?, field(6)?);
        let mut t = Type {
            name: self.name(field(0)?)?, elements: field(2)?, unpacked: field(3)?, stride: field(4)?, packed: field(5)?, ..Type::EMPTY
        };
        if t.elements > MOST || t.unpacked > 1 << 24 || t.stride > 1 << 24 {
            return Err("a type is too large".into());
        }
        match form {
            NUMBER => {
                const VECTOR: u32 = 2;
                const MATRIX: u32 = 3;
                let has_columns = more >> 14 & 1 != 0;
                (t.scalar, t.rows, t.columns) = (more >> 3 & 31, more >> 8 & 7, more >> 11 & 7);
                t.class = match more & 7 {
                    MATRIX if has_columns => class::MATRIX_COLUMNS,
                    MATRIX => class::MATRIX_ROWS,
                    VECTOR => class::VECTOR,
                    _ => class::SCALAR,
                };
                t.kind = match t.scalar {
                    scalar::FLOAT => 3,
                    scalar::INT => 2,
                    scalar::UINT => 19,
                    scalar::BOOL => 1,
                    other => return Err(format!("values of the unknown kind {other}")),
                };
            }
            OBJECT => {
                (t.class, t.object) = (class::OBJECT, more);
                // From the numbers of the compiler to D3D10_SHADER_VARIABLE_TYPE
                const KINDS: [u32; 24] = [
                    0, 4, 24, 23, 22, 15, 16, 21, 21, 5, 6, 28, 7, 29, 32, 33, 8, 9, 0, 30, 31, 10, 25, 34,
                ];
                t.kind = KINDS.get(more as usize).copied().unwrap_or(0);
                if t.kind == 0 {
                    return Err(format!("objects of the unknown kind {more}"));
                }
            }
            STRUCTURE => {
                t.class = class::STRUCTURE;
                if more > MOST {
                    return Err("a structure has too many parts".into());
                }
                for i in 0..more {
                    let member = |n: u32| word(self.data, (at + 28 + i * 16 + n * 4) as usize);
                    let (name, semantic, offset, kind) = (member(0)?, member(1)?, member(2)?, member(3)?);
                    let kind = self.kind(kind, depth + 1)?;
                    t.members.push(Member { name: self.name(name)?, semantic: self.name(semantic)?, offset, kind });
                }
            }
            other => return Err(format!("a type of the unknown form {other}")),
        }
        if t.elements > 0 {
            let members = t.members.iter().map(|m| Member { ..*m }).collect();
            let rest = (t.elements - 1) * t.stride;
            let one = Type { elements: 0, members, packed: t.packed / t.elements, unpacked: t.unpacked.saturating_sub(rest), ..t };
            t = Type { element: self.keep_type(one), members: t.members, ..t };
        }
        let made = self.keep_type(t);
        self.types.insert(at, made);
        Ok(made)
    }
    fn keep_type(&mut self, t: Type) -> *const Type {
        self.core.types.push(t.finished());
        &**self.core.types.last().unwrap()
    }
    fn keep(&mut self, v: Box<Variable>) -> *const Variable {
        self.core.own.push(v);
        &**self.core.own.last().unwrap()
    }

    // --- Variables ---

    fn annotations(&mut self) -> Result<Vec<Box<Variable>>> {
        const IS_ANNOTATION: u32 = 2;
        let mut list = Vec::new();
        for _ in 0..self.count()? {
            let [name, kind] = self.words()?;
            let (name, kind) = (self.name(name)?, self.kind(kind, 0)?);
            let t = unsafe { &*kind };
            let store = if t.object == kind::TEXT {
                self.texts(t.elements)?
            } else {
                let at = self.next()?;
                let mut bytes = vec![0; t.unpacked as usize];
                self.first_value(t, at, &mut bytes)?;
                Store::Numbers(Numbers::new(bytes), 0)
            };
            let mut made = Variable::new(name, std::ptr::null(), kind, store);
            made.flags = IS_ANNOTATION;
            list.push(made);
        }
        Ok(list)
    }
    /// First values lie in the file without gaps, and matrices always row after row.
    fn first_value(&self, t: &Type, at: u32, out: &mut [u8]) -> Result<()> {
        let from = self.data.get(at as usize..).and_then(|d| d.get(..t.packed as usize)).ok_or("a value is cut off")?;
        unpack(t, from, out).ok_or_else(|| "a value does not fit".into())
    }
    fn texts(&mut self, elements: u32) -> Result<Store> {
        let all = (0..elements.max(1)).map(|_| {
            let at = self.next()?;
            Ok(Mutex::new(Slot::Text(self.name(at)?)))
        }).collect::<Result<Vec<_>>>()?;
        Ok(Store::Objects(all.into(), 0))
    }
    /// Those of a pool have neither values nor annotations here. They are found by their names.
    fn buffer(&mut self, pool: Option<&Core>) -> Result<()> {
        const HAS_REGISTER: u32 = 4;
        let [name, size, flags, count, register] = self.words()?;
        if size > 1 << 20 || count > MOST {
            return Err("a constant buffer is too large".into());
        }
        let is_texture = flags & 1 != 0;
        if let Some(pool) = pool {
            let text = self.text(name)?;
            let found = pool.find_buffer(text).ok_or_else(|| format!("the pool has no buffer {text:?}"))?;
            self.core.buffers.push(found);
        }
        let numbers = Numbers::new(vec![0; size as usize]);
        let annotations = if pool.is_none() { self.annotations()? } else { Vec::new() };
        let mut members = Vec::new();
        for _ in 0..count {
            let [name, kind, semantic, offset, value, flags] = self.words()?;
            if let Some(pool) = pool {
                let text = self.text(name)?;
                self.core.variables.push(pool.find(text).ok_or_else(|| format!("the pool has no variable {text:?}"))?);
                continue;
            }
            let kind = self.kind(kind, 0)?;
            if value != 0 {
                let mut bytes = numbers.bytes.lock().unwrap();
                let place = bytes.get_mut(offset as usize..).ok_or("a variable is outside of its buffer")?;
                self.first_value(unsafe { &*kind }, value, place)?;
            }
            let (name, semantic) = (self.name(name)?, self.name(semantic)?);
            let mut made = Variable::new(name, semantic, kind, Store::Numbers(numbers.clone(), offset as usize));
            (made.offset, made.flags) = (offset, flags);
            made.annotations = self.annotations()?;
            members.push(self.keep(made));
        }
        if pool.is_some() {
            return Ok(());
        }
        let (resource, view) = unsafe { graphics_buffer(&self.core.device, size, is_texture) };
        let kind = self.keep_type(Type {
            name: if is_texture { c"tbuffer" } else { c"cbuffer" }.as_ptr(), class: class::OBJECT, kind: if is_texture { 27 } else { 26 },
            packed: size, unpacked: size, stride: size, ..Type::EMPTY
        });
        let constants = Constants { numbers, resource, view, is_texture, other: Mutex::default(), members: members.clone() };
        let mut made = Variable::new(self.name(name)?, std::ptr::null(), kind, Store::Constants(Box::new(constants)));
        made.annotations = annotations;
        if register != u32::MAX {
            (made.flags, made.register) = (HAS_REGISTER, register);
        }
        let made = self.keep(made);
        self.core.buffers.push(made);
        for member in members {
            // Nobody else has them yet.
            unsafe { (*(member as *mut Variable)).buffer = made };
            self.core.variables.push(member);
        }
        Ok(())
    }
    fn object(&mut self, pool: Option<&Core>) -> Result<()> {
        const HAS_REGISTER: u32 = 4;
        let [name, kind, semantic, register] = self.words()?;
        if let Some(pool) = pool {
            let text = self.text(name)?;
            self.core.variables.push(pool.find(text).ok_or_else(|| format!("the pool has no variable {text:?}"))?);
            return Ok(());
        }
        let kind = self.kind(kind, 0)?;
        let t = unsafe { &*kind };
        let mut slots = Vec::new();
        let mut textures = Vec::new();
        for i in 0..t.elements.max(1) as usize {
            self.texture = None;
            slots.push(Mutex::new(match t.object {
                kind::TEXT => {
                    let at = self.next()?;
                    Slot::Text(self.name(at)?)
                }
                kind::BLEND | kind::DEPTH | kind::RASTER | kind::SAMPLER => self.state(t.object)?,
                kind::PIXEL_SHADER | kind::VERTEX_SHADER | kind::GEOMETRY_SHADER => {
                    let at = self.next()?;
                    self.shader(t.object, at, 0, false)?
                }
                kind::STREAMS => {
                    let [at, streams] = self.words()?;
                    self.shader(kind::GEOMETRY_SHADER, at, streams, false)?
                }
                _ => Slot::Empty,
            }));
            if let Some((name, element)) = self.texture.filter(|(name, _)| *name != 0) {
                textures.push((i, self.name(name)?, element));
            }
        }
        let mut made = Variable::new(self.name(name)?, self.name(semantic)?, kind, Store::Objects(slots.into(), 0));
        if register != u32::MAX {
            (made.flags, made.register) = (HAS_REGISTER, register);
        }
        made.annotations = self.annotations()?;
        let made = self.keep(made);
        self.core.variables.push(made);
        self.core.textures.extend(textures.into_iter().map(|(i, name, element)| (made, i, name, element)));
        Ok(())
    }

    // --- Shaders and states ---

    fn shader(&mut self, object: u32, at: u32, streams: u32, is_inline: bool) -> Result<Slot> {
        let code = if at == 0 { &[] } else { self.block(at)? };
        if code.is_empty() {
            return Ok(Slot::Empty);
        }
        let stage = match object {
            kind::VERTEX_SHADER => VERTEX,
            kind::PIXEL_SHADER => PIXEL,
            _ => GEOMETRY,
        };
        let streams = self.name(streams)?;
        let device = &self.core.device;
        let object = unsafe { ten::new_shader(device, stage, code, if streams.is_null() { c"" } else { CStr::from_ptr(streams) }) };
        if object.is_none() {
            once("a shader of an effect cannot be made".into());
        }
        // Shaders without names, which a compiler may strip, cannot be connected.
        let about = Reflection::new(code, true).map_err(|e| once(format!("a shader of an effect cannot be described: {e}"))).ok();
        let signatures = about.as_ref().map(Reflection::signatures).unwrap_or_default();
        let inputs = dxbc::part(code, b"ISGN").map_or(Vec::new(), |part| crate::reflect::container(&[(b"ISGN", part)]));
        let code = (code.as_ptr(), code.len());
        let made = Arc::new(EffectShader { stage, object, code, inputs, streams, is_inline, signatures, about, links: OnceLock::new() });
        self.core.shaders.push(made.clone());
        Ok(Slot::Shader(made))
    }
    /// The kinds and bits of numbers in the data.
    fn numbers(&self, at: u32) -> Result<Vec<(u32, u32)>> {
        let at = at as usize;
        let count = word(self.data, at)?.min(16) as usize;
        (0..count).map(|i| Ok((word(self.data, at + 4 + i * 8)?, word(self.data, at + 8 + i * 8)?))).collect()
    }
    /// A blend state or another one with a description, which begins as the usual one.
    fn state(&mut self, object: u32) -> Result<Slot> {
        let mut blend = BlendDesc { alpha_to_coverage: 0, independent: 1, targets: [TargetBlend { mask: 15, ..TargetBlend::DEFAULT }; 8] };
        let mut depth = DepthDesc::DEFAULT;
        let mut raster = RasterDesc::DEFAULT;
        let mut sampler = SamplerDesc { filter: 0, anisotropy: 16, border: [0.0; 4], ..SamplerDesc::DEFAULT };
        for _ in 0..self.count()? {
            let [setting, index, form, at] = self.words()?;
            const TEXTURE: u32 = 55;
            if setting == TEXTURE {
                self.texture = match form {
                    form::VARIABLE => Some((at, 0)),
                    form::ELEMENT => Some((word(self.data, at as usize)?, word(self.data, at as usize + 4)?)),
                    _ => None,
                };
                continue;
            }
            if form != form::NUMBERS {
                return Err(format!("the state {setting} has a value of the form {form}"));
            }
            let all = self.numbers(at)?;
            let (kind, bits) = all.first().copied().ok_or("a state without a value")?;
            let (u, f) = (converted(bits, kind, scalar::UINT), f32::from_bits(converted(bits, kind, scalar::FLOAT)));
            let i = index as usize & 7;
            // Before Direct3D 10.1 all targets had the same factors.
            let targets = if self.version == VERSION_4_1 { i..i + 1 } else { 0..8 };
            let of_targets = &mut blend.targets[targets];
            match setting {
                12 => raster.fill = u,
                13 => raster.cull = u,
                14 => raster.front_counter_clockwise = u as i32,
                15 => raster.bias = converted(bits, kind, scalar::INT) as i32,
                16 => raster.bias_clamp = f,
                17 => raster.slope_bias = f,
                18 => raster.depth_clip = u as i32,
                19 => raster.scissor = u as i32,
                20 => raster.multisample = u as i32,
                21 => raster.smooth_lines = u as i32,
                22 => depth.enabled = u as i32,
                23 => depth.writes = u,
                24 => depth.compare = u,
                25 => depth.stencil = u as i32,
                26 => depth.read_mask = u as u8,
                27 => depth.write_mask = u as u8,
                28..=35 => depth.faces[(setting as usize - 28) / 4][(setting as usize - 28) % 4] = u,
                36 => blend.alpha_to_coverage = u as i32,
                37 => blend.targets[i].enabled = u as i32,
                38..=40 => of_targets.iter_mut().for_each(|t| t.color[setting as usize - 38] = u),
                41..=43 => of_targets.iter_mut().for_each(|t| t.alpha[setting as usize - 41] = u),
                44 => blend.targets[i].mask = u as u8,
                45 => sampler.filter = u,
                46..=48 => sampler.address[setting as usize - 46] = u,
                49 => sampler.bias = f,
                50 => sampler.anisotropy = u,
                51 => sampler.compare = u,
                52 => for (to, (kind, bits)) in sampler.border.iter_mut().zip(&all) {
                    *to = f32::from_bits(converted(*bits, *kind, scalar::FLOAT));
                },
                53 => sampler.min_lod = f,
                54 => sampler.max_lod = f,
                other => return Err(format!("the unknown state {other}")),
            }
        }
        let device = &self.core.device;
        let failed = |_| "a state is not possible".to_string();
        unsafe {
            Ok(match object {
                kind::BLEND => Slot::Blend(ten::new_blend(device, &blend).map_err(failed)?, ten::blend_desc_10(&blend)),
                kind::DEPTH => Slot::Depth(ten::new_depth(device, &depth).map_err(failed)?, depth),
                kind::RASTER => Slot::Raster(ten::new_raster(device, &raster).map_err(failed)?, raster),
                _ => Slot::Sampler(ten::new_sampler(device, &sampler).map_err(failed)?, sampler),
            })
        }
    }

    // --- Techniques ---

    fn variable(&self, name: u32) -> Result<*const Variable> {
        let text = self.text(name)?;
        self.core.find(text).ok_or_else(|| format!("a pass needs the unknown variable {text:?}"))
    }
    fn expression(&self, at: u32) -> Result<Expression<*const Variable>> {
        Expression::read(self.block(at)?, |name| self.core.find(name))
    }
    fn assignment(&mut self) -> Result<Assignment> {
        let [setting, index, form, at] = self.words()?;
        let pair = |r: &Self| Ok::<_, String>((word(r.data, at as usize)?, word(r.data, at as usize + 4)?));
        let value = match form {
            form::NUMBERS => Value::Numbers(self.numbers(at)?),
            form::VARIABLE => Value::Variable(self.variable(at)?, 0),
            form::ELEMENT => {
                let (name, i) = pair(self)?;
                Value::Variable(self.variable(name)?, i)
            }
            form::CALCULATED_ELEMENT => {
                let (name, expression) = pair(self)?;
                Value::Indexed(self.variable(name)?, self.expression(expression)?)
            }
            form::CALCULATED => Value::Calculated(self.expression(at)?),
            form::SHADER => {
                let (code, streams) = pair(self)?;
                const KINDS: [(u32, &CStr); 3] = [
                    (kind::VERTEX_SHADER, c"VertexShader"), (kind::PIXEL_SHADER, c"PixelShader"), (kind::GEOMETRY_SHADER, c"GeometryShader"),
                ];
                let (object, name) = *KINDS.get((setting as usize).wrapping_sub(6)).ok_or("a shader in a wrong place")?;
                let shader = self.shader(object, code, streams, true)?;
                let kind = [16, 15, 21][setting as usize - 6];
                let kind = self.keep_type(Type { name: name.as_ptr(), class: class::OBJECT, kind, object, ..Type::EMPTY });
                let slots: Slots = vec![Mutex::new(shader)].into();
                let variable = Variable::new(c"$Anonymous".as_ptr(), std::ptr::null(), kind, Store::Objects(slots, 0));
                Value::Variable(self.keep(variable), 0)
            }
            other => return Err(format!("a pass has a value of the unknown form {other}")),
        };
        Ok(Assignment { setting, index, value })
    }
    fn technique(&mut self) -> Result<()> {
        let (name, count) = (self.next()?, self.count()?);
        let mut technique = Technique::new(self.name(name)?, true);
        technique.annotations = self.annotations()?;
        let core: *const Core = self.core;
        for _ in 0..count {
            let (name, count) = (self.next()?, self.count()?);
            let mut pass = Pass::new(core, self.name(name)?);
            pass.annotations = self.annotations()?;
            for _ in 0..count {
                pass.assignments.push(self.assignment()?);
            }
            technique.passes.push(pass);
        }
        self.core.techniques.push(technique);
        Ok(())
    }
}

/// Spreads values to the places that they have in a constant buffer.
fn unpack(t: &Type, from: &[u8], out: &mut [u8]) -> Option<()> {
    const REGISTER: usize = 16;
    if t.elements > 0 {
        let one = unsafe { &*t.element };
        for i in 0..t.elements as usize {
            unpack(one, from.get(i * one.packed as usize..)?, out.get_mut(i * t.stride as usize..)?)?;
        }
        return Some(());
    }
    if t.class == class::STRUCTURE {
        let mut at = 0;
        for m in &t.members {
            let part = unsafe { &*m.kind };
            unpack(part, from.get(at..)?, out.get_mut(m.offset as usize..)?)?;
            at += part.packed as usize;
        }
        return Some(());
    }
    for row in 0..t.rows as usize {
        for column in 0..t.columns as usize {
            let (register, part) = if t.class == class::MATRIX_COLUMNS { (column, row) } else { (row, column) };
            let (to, at) = (register * REGISTER + part * 4, (row * t.columns as usize + column) * 4);
            out.get_mut(to..to + 4)?.copy_from_slice(from.get(at..at + 4)?);
        }
    }
    Some(())
}
/// A buffer for constants, or one that shaders read like a texture.
unsafe fn graphics_buffer(device: &Ref<Device>, size: u32, is_texture: bool) -> (Option<Ref<Resource>>, Option<Ref<View>>) {
    const VECTOR: u32 = 16;
    const FLOATS: u32 = 2;
    const BUFFER: u32 = 1;
    if size == 0 {
        return (None, None);
    }
    let desc = Desc {
        dimension: Dimension::Buffer, width: size.next_multiple_of(VECTOR), height: 1, depth: 1, mips: 1, array: 1, format: 0,
        samples: 1, quality: 0, usage: 0, bind: if is_texture { bind::SHADER_RESOURCE } else { bind::CONSTANT_BUFFER }, cpu: 0,
        misc: 0, stride: 0,
    };
    let none = narrow::List::from(std::ptr::null::<crate::resource::Data>());
    let buffer = made::<Resource>(|out| create(device, desc, none, out)).ok();
    let view = buffer.as_ref().filter(|_| is_texture).and_then(|buffer| {
        let desc = [FLOATS, BUFFER, 0, size.div_ceil(VECTOR), 0, 0];
        made::<View>(|out| CreateShaderResourceView(from_address(device.address()), from_address(buffer.address()), desc.as_ptr(), out)).ok()
    });
    (buffer, view)
}
/// Connects what a shader needs with the variables of the same names.
fn link(core: &Core, shader: &EffectShader) {
    const CONSTANTS: u32 = 0;
    const TEXTURE_BUFFER: u32 = 1;
    const SAMPLER: u32 = 3;
    let mut links = Vec::new();
    for need in shader.about.iter().flat_map(Reflection::needs) {
        let whole = unsafe { CStr::from_ptr(need.name) }.to_string_lossy().into_owned();
        if matches!(need.kind, CONSTANTS | TEXTURE_BUFFER) {
            match core.find_buffer(unsafe { CStr::from_ptr(need.name) }) {
                Some(buffer) => links.push(Link { register: need.register as usize, from: Source::Constants(buffer) }),
                None => once(format!("an effect does not have the buffer {whole}")),
            }
            continue;
        }
        // Elements of arrays are listed like `Textures[2]`.
        let (name, first) = match whole.split_once('[') {
            Some((name, rest)) => (name, rest.trim_end_matches(']').parse().unwrap_or(0)),
            None => (&whole[..], 0),
        };
        let found = std::ffi::CString::new(name).ok().and_then(|name| core.find(&name));
        let Some((slots, start)) = found.and_then(|v| unsafe { &*v }.slots()) else {
            once(format!("an effect does not have the variable {whole}"));
            continue;
        };
        for i in 0..need.count as usize {
            // `tex2D` only knows a sampler, so the shader gives its name to the texture as well.
            let texture = found.filter(|_| need.kind != SAMPLER).and_then(|v| core.texture_of(v, first + i));
            if let Some((texture, element)) = texture {
                if let Some((slots, start)) = unsafe { &*texture }.slots() {
                    let from = Source::View(slots.clone(), start + element as usize);
                    links.push(Link { register: need.register as usize + i, from });
                }
                continue;
            }
            let (place, slots) = (start + first + i, slots.clone());
            if place >= slots.len() {
                break;
            }
            let from = if need.kind == SAMPLER { Source::Sampler(slots, place) } else { Source::View(slots, place) };
            links.push(Link { register: need.register as usize + i, from });
        }
    }
    let _ = shader.links.set(links);
}

pub(super) fn read(data: &[u8], device: &Ref<Device>, pool: Option<Ref<Effect>>) -> Result<Box<Core>> {
    const COUNTS: usize = 19;
    dxbc::container_size(data)?;
    let all = dxbc::part(data, b"FX10").ok_or("the file has no part FX10")?;
    let head = (0..COUNTS).map(|i| word(all, i * 4)).collect::<Result<Vec<_>>>()?;
    let [version, buffers, _, objects, shared_buffers, shared_numbers, shared_objects, techniques, size, ..] = head[..] else { unreachable!() };
    if !VERSIONS.contains(&version) {
        return Err(format!("the unknown version {version:#x}"));
    }
    let rest = &all[COUNTS * 4..];
    let own: Box<[u8]> = rest.get(..size as usize).ok_or("the data is cut off")?.into();
    if (shared_buffers, shared_objects) != (0, 0) && pool.is_none() {
        return Err("it needs a pool".into());
    }
    // It moves into the box, but the bytes stay where they are.
    let bytes: &[u8] = unsafe { std::slice::from_raw_parts(own.as_ptr(), own.len()) };
    let mut core = Box::new(Core {
        device: device.clone(), _data: own, buffers: Vec::new(), variables: Vec::new(), techniques: Vec::new(),
        shared: [shared_buffers as usize, (shared_numbers + shared_objects) as usize], own: Vec::new(), types: Vec::new(),
        shaders: Vec::new(), textures: Vec::new(), pool: pool.clone(),
    });
    let tables = &rest[size as usize..];
    let mut r = Reader { core: &mut core, data: bytes, tables, at: 0, version, types: HashMap::new(), texture: None };
    for _ in 0..buffers.min(MOST) {
        r.buffer(None)?;
    }
    for _ in 0..objects.min(MOST) {
        r.object(None)?;
    }
    if let Some(pool) = &pool {
        for _ in 0..shared_buffers.min(MOST) {
            r.buffer(Some(&pool.core))?;
        }
        for _ in 0..shared_objects.min(MOST) {
            r.object(Some(&pool.core))?;
        }
    }
    for _ in 0..techniques.min(MOST) {
        r.technique()?;
    }
    core.shaders.iter().for_each(|s| link(&core, s));
    Ok(core)
}
