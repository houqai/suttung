//! Reads the words of a shader. What a name in front of a `(` or a `<` means depends on the types that are known so far,
//! so types are looked up here already. Whether expressions make sense is only found out when code is made of them.
use super::text::{error, strength, whole_number, Kind, Spot, Word};
use super::tree::*;
use super::Result;
use std::collections::HashMap;
use std::rc::Rc;

pub struct Parser {
    words: Vec<Word>,
    at: usize,
    types: Vec<HashMap<Rc<str>, Type>>,
    /// Constants that can be sizes of arrays.
    constants: HashMap<Rc<str>, i64>,
    by_rows: bool,
    program: Program,
    /// How many types without a name there are.
    unnamed: u32,
}
/// Words in front of a type.
#[derive(Default, Clone)]
struct Modifiers {
    is_static: bool,
    is_const: bool,
    is_uniform: bool,
    is_shared_memory: bool,
    is_shared: bool,
    is_coherent: bool,
    by_rows: Option<bool>,
    direction: Option<Direction>,
    interpolation: u32,
    primitive: u32,
}

/// The names of states that are the same in all effects.
const STATES: [(&str, &str); 24] = [
    ("BlendState", "BlendState"), ("DepthStencilState", "DepthStencilState"), ("RasterizerState", "RasterizerState"),
    ("VertexShader", "VertexShader"), ("PixelShader", "PixelShader"), ("GeometryShader", "GeometryShader"),
    ("HullShader", "HullShader"), ("DomainShader", "DomainShader"), ("ComputeShader", "ComputeShader"),
    ("RenderTargetView", "RenderTargetView"), ("DepthStencilView", "DepthStencilView"), ("texture", "texture"),
    ("Texture", "texture"), ("vertexshader", "VertexShader"), ("pixelshader", "PixelShader"), ("texture1D", "texture1D"),
    ("texture2D", "texture2D"), ("texture3D", "texture3D"), ("textureCUBE", "textureCUBE"), ("textureCube", "textureCUBE"),
    ("geometryshader", "GeometryShader"), ("blendstate", "BlendState"), ("rasterizerstate", "RasterizerState"),
    ("depthstencilstate", "DepthStencilState"),
];

fn simple_type(name: &str, by_rows: bool) -> Option<Type> {
    let sampler = |o| Some(Type::Object(o));
    match name {
        "void" => return Some(Type::Void),
        "string" | "String" => return Some(Type::Text),
        "sampler" | "SamplerState" | "sampler1D" | "sampler2D" | "sampler3D" | "samplerCUBE" | "sampler_state" | "samplerstate"
        | "samplerRECT" => return sampler(Object::Sampler),
        "SamplerComparisonState" | "samplercomparisonstate" => return sampler(Object::Comparer),
        "ByteAddressBuffer" => return sampler(Object::Bytes { is_writable: false, is_coherent: false }),
        "RWByteAddressBuffer" | "RasterizerOrderedByteAddressBuffer" => {
            return sampler(Object::Bytes { is_writable: true, is_coherent: false });
        }
        "vector" => return Some(Type::vector(Base::Float, 4)),
        "matrix" => return Some(matrix(Base::Float, 4, 4, by_rows)),
        "dword" | "DWORD" => return Some(Type::UINT),
        "FLOAT" => return Some(Type::FLOAT),
        "VECTOR" => return Some(Type::vector(Base::Float, 4)),
        "MATRIX" => return Some(matrix(Base::Float, 4, 4, by_rows)),
        _ => {}
    }
    const BASES: [(&str, Base); 12] = [
        ("min16float", Base::Float), ("min10float", Base::Float), ("min16int", Base::Int), ("min12int", Base::Int),
        ("min16uint", Base::Uint), ("float", Base::Float), ("half", Base::Float), ("uint", Base::Uint), ("int", Base::Int),
        ("bool", Base::Bool), ("fixed", Base::Float), ("dword", Base::Uint),
    ];
    let (rest, base) = BASES.iter().find_map(|(n, b)| Some((name.strip_prefix(n)?, *b)))?;
    let size = |c: u8| (b'1'..=b'4').contains(&c).then(|| u32::from(c - b'0'));
    match *rest.as_bytes() {
        [] => Some(Type::Num(Num::scalar(base))),
        [n] => Some(Type::vector(base, size(n)?)),
        [r, b'x', c] => Some(matrix(base, size(r)?, size(c)?, by_rows)),
        _ => None,
    }
}
fn matrix(base: Base, rows: u32, columns: u32, by_rows: bool) -> Type {
    Type::Num(Num { base, form: Form::Matrix, rows, columns, by_rows })
}
/// Names of types with something between `<` and `>`.
fn is_generic(name: &str) -> bool {
    shape_of(name).is_some()
        || matches!(name, "vector" | "matrix" | "StructuredBuffer" | "RWStructuredBuffer" | "AppendStructuredBuffer" | "ConsumeStructuredBuffer"
            | "RasterizerOrderedStructuredBuffer" | "PointStream" | "LineStream" | "TriangleStream" | "InputPatch" | "OutputPatch"
            | "ConstantBuffer" | "TextureBuffer")
}
fn shape_of(name: &str) -> Option<(Shape, bool)> {
    let (name, is_writable) = match name.strip_prefix("RW").or_else(|| name.strip_prefix("RasterizerOrdered")) {
        Some(rest) => (rest, true),
        None => (name, false),
    };
    let shape = match name {
        "Buffer" => Shape::Buffer,
        "Texture1D" => Shape::D1,
        "Texture2D" => Shape::D2,
        "Texture2DMS" => Shape::D2Samples,
        "Texture3D" => Shape::D3,
        "TextureCube" => Shape::Cube,
        "Texture1DArray" => Shape::D1Array,
        "Texture2DArray" => Shape::D2Array,
        "Texture2DMSArray" => Shape::D2SamplesArray,
        "TextureCubeArray" => Shape::CubeArray,
        _ => return None,
    };
    Some((shape, is_writable))
}

pub fn parse(words: Vec<Word>, by_rows: bool) -> Result<Program> {
    let mut parser = Parser {
        words, at: 0, types: vec![HashMap::new()], constants: HashMap::new(), by_rows, program: Program::default(), unnamed: 0,
    };
    parser.program.buffers.push(Buffer {
        name: "$Globals".into(), is_texture: false, register: Register::default(), is_shared: false,
        variables: Vec::new(),
    });
    while !matches!(parser.word().kind, Kind::End) {
        parser.outside(None, false)?;
    }
    Ok(parser.program)
}

impl Parser {
    // --- Words ---

    fn word(&self) -> &Word {
        &self.words[self.at]
    }
    fn ahead(&self, n: usize) -> &Word {
        &self.words[(self.at + n).min(self.words.len() - 1)]
    }
    fn spot(&self) -> Spot {
        self.word().spot
    }
    fn step(&mut self) {
        if self.at + 1 < self.words.len() {
            self.at += 1;
        }
    }
    fn is(&self, sign: &str) -> bool {
        self.word().is(sign)
    }
    fn is_name(&self, name: &str) -> bool {
        self.word().name() == Some(name)
    }
    fn eat(&mut self, sign: &str) -> bool {
        let found = self.is(sign);
        if found {
            self.step();
        }
        found
    }
    fn eat_name(&mut self, name: &str) -> bool {
        let found = self.is_name(name);
        if found {
            self.step();
        }
        found
    }
    fn unexpected<T>(&self) -> Result<T> {
        let what = match &self.word().kind {
            Kind::End => "end of file".into(),
            Kind::Name(n) | Kind::Number(n) => format!("token '{n}'"),
            Kind::Text(_) => "string".into(),
            Kind::Sign(s) => format!("token '{s}'"),
        };
        error(self.spot(), format!("syntax error: unexpected {what}"))
    }
    fn need(&mut self, sign: &str) -> Result<()> {
        if self.eat(sign) { Ok(()) } else { self.unexpected() }
    }
    fn name(&mut self) -> Result<Rc<str>> {
        let Kind::Name(name) = self.word().kind.clone() else { return self.unexpected() };
        self.step();
        Ok(name)
    }
    /// `>>` counts as two of `>` at the end of types in each other.
    fn close_angle(&mut self) -> Result<()> {
        if self.is(">>") {
            let at = self.at;
            self.words[at].kind = Kind::Sign(">");
            return Ok(());
        }
        self.need(">")
    }

    // --- Types ---

    fn known(&self, name: &str) -> Option<Type> {
        self.types.iter().rev().find_map(|t| t.get(name).cloned())
    }
    /// Whether the word `n` after this one begins a type.
    fn is_type_at(&self, n: usize) -> bool {
        let Some(name) = self.ahead(n).name() else { return false };
        // A variable can have the name of a texture of old effects.
        let is_state = STATES.iter().any(|(s, _)| *s == name) && self.ahead(n + 1).name().is_some();
        self.known(name).is_some() || simple_type(name, false).is_some() || is_generic(name) || is_state
            || matches!(name, "struct" | "unsigned" | "class" | "snorm" | "unorm")
    }
    fn modifiers(&mut self) -> Modifiers {
        let mut m = Modifiers::default();
        loop {
            let Some(name) = self.word().name() else { return m };
            use interpolation::*;
            match name {
                "static" => m.is_static = true,
                "const" => m.is_const = true,
                "uniform" => m.is_uniform = true,
                "groupshared" => m.is_shared_memory = true,
                "shared" => m.is_shared = true,
                "globallycoherent" => m.is_coherent = true,
                "extern" | "volatile" | "precise" | "inline" | "unorm" | "snorm" => {}
                "row_major" => m.by_rows = Some(true),
                "column_major" => m.by_rows = Some(false),
                "in" if m.direction == Some(Direction::Out) => m.direction = Some(Direction::Both),
                "in" => m.direction = Some(Direction::In),
                "out" if m.direction == Some(Direction::In) => m.direction = Some(Direction::Both),
                "out" => m.direction = Some(Direction::Out),
                "inout" => m.direction = Some(Direction::Both),
                "nointerpolation" => m.interpolation = FLAT,
                "linear" => m.interpolation = m.interpolation.max(LINEAR),
                "centroid" => m.interpolation = if m.interpolation == NO_PERSPECTIVE { NO_PERSPECTIVE_CENTROID } else { CENTROID },
                "noperspective" => {
                    m.interpolation = match m.interpolation {
                        CENTROID => NO_PERSPECTIVE_CENTROID,
                        SAMPLE => NO_PERSPECTIVE_SAMPLE,
                        _ => NO_PERSPECTIVE,
                    }
                }
                // Also a name that people use for variables.
                "sample" if self.is_type_at(1) || self.ahead(1).name().is_some_and(|n| n == "noperspective") => {
                    m.interpolation = if m.interpolation == NO_PERSPECTIVE { NO_PERSPECTIVE_SAMPLE } else { SAMPLE };
                }
                "point" if self.is_type_at(1) => m.primitive = 1,
                "line" if self.is_type_at(1) => m.primitive = 2,
                "triangle" if self.is_type_at(1) => m.primitive = 3,
                "lineadj" if self.is_type_at(1) => m.primitive = 6,
                "triangleadj" if self.is_type_at(1) => m.primitive = 7,
                _ => return m,
            }
            self.step();
        }
    }
    /// A type without what stands behind the name of a variable. The second value is 1 for InputPatch and 2 for OutputPatch.
    fn read_type(&mut self, m: &Modifiers) -> Result<(Type, u32)> {
        let spot = self.spot();
        let by_rows = m.by_rows.unwrap_or(self.by_rows);
        while self.is_name("unorm") || self.is_name("snorm") {
            self.step();
        }
        if self.is_name("struct") || self.is_name("class") {
            return Ok((self.read_struct()?, 0));
        }
        if self.eat_name("unsigned") {
            self.eat_name("int");
            return Ok((Type::UINT, 0));
        }
        let name = self.name()?;
        if let Some(known) = self.known(&name) {
            return Ok((ordered(known, m.by_rows), 0));
        }
        let has_angle = self.is("<");
        if let Some((shape, is_writable)) = shape_of(&name) {
            let mut element = Num::vector(Base::Float, 4);
            let mut samples = 0;
            if self.eat("<") {
                while self.is_name("unorm") || self.is_name("snorm") {
                    self.step();
                }
                let inner = self.read_type(&Modifiers::default())?.0;
                element = match inner {
                    Type::Num(n) if n.count() <= 4 => n,
                    // A structure of numbers of one kind that fit into a texel.
                    other => {
                        let mut bases = Vec::new();
                        other.bases(&mut bases);
                        match bases[..] {
                            [Some(base), ..] if bases.len() <= 4 => Num::vector(base, bases.len() as u32),
                            _ => return error(spot, format!("'{}' cannot be the element of a texture", other.name())),
                        }
                    }
                };
                if self.eat(",") {
                    samples = self.constant()? as u32;
                }
                self.close_angle()?;
            }
            return Ok((Type::Object(Object::Texture { shape, is_writable, is_coherent: m.is_coherent, element, samples }), 0));
        }
        if has_angle && is_generic(&name) {
            self.step();
            let inner = self.read_type(&Modifiers::default())?.0;
            let access = match &*name {
                "StructuredBuffer" => Some(Access::Read),
                "RWStructuredBuffer" | "RasterizerOrderedStructuredBuffer" => Some(Access::Write),
                "AppendStructuredBuffer" => Some(Access::Append),
                "ConsumeStructuredBuffer" => Some(Access::Consume),
                _ => None,
            };
            let mut patch = 0;
            let ty = if let Some(access) = access {
                Type::Object(Object::Structured { element: Rc::new(inner), access, is_coherent: m.is_coherent })
            } else {
                let Type::Num(n) = inner else {
                    let ty = match &*name {
                        "PointStream" => Type::Object(Object::Stream(1, Rc::new(inner))),
                        "LineStream" => Type::Object(Object::Stream(3, Rc::new(inner))),
                        "TriangleStream" => Type::Object(Object::Stream(5, Rc::new(inner))),
                        "InputPatch" | "OutputPatch" => {
                            patch = if &*name == "InputPatch" { 1 } else { 2 };
                            self.need(",")?;
                            Type::Array(Rc::new(inner), self.constant()? as u32)
                        }
                        // The caller looks at the name again.
                        "ConstantBuffer" | "TextureBuffer" => inner,
                        _ => return self.unexpected(),
                    };
                    self.close_angle()?;
                    return Ok((ty, patch));
                };
                match &*name {
                    "vector" => {
                        self.need(",")?;
                        Type::vector(n.base, self.size()?)
                    }
                    "matrix" => {
                        self.need(",")?;
                        let rows = self.size()?;
                        self.need(",")?;
                        matrix(n.base, rows, self.size()?, by_rows)
                    }
                    _ => return self.unexpected(),
                }
            };
            self.close_angle()?;
            return Ok((ty, patch));
        }
        if let Some(mut found) = simple_type(&name, by_rows) {
            if let Type::Object(Object::Bytes { is_coherent, .. }) = &mut found {
                *is_coherent = m.is_coherent;
            }
            return Ok((found, 0));
        }
        if let Some((_, state)) = STATES.iter().find(|(s, _)| **s == *name) {
            return Ok((Type::Object(Object::Of(state)), 0));
        }
        if name.starts_with("double") {
            return error(spot, "numbers of 64 bits are not supported by this compiler");
        }
        error(spot, format!("unrecognized identifier '{name}'"))
    }
    /// From 1 to 4.
    fn size(&mut self) -> Result<u32> {
        let spot = self.spot();
        match self.constant()? {
            n @ 1..=4 => Ok(n as u32),
            _ => error(spot, "vectors and matrices have from 1 to 4 parts"),
        }
    }
    /// A whole number that is known now, and ends before a `,` or a `>`.
    fn constant(&mut self) -> Result<i64> {
        let spot = self.spot();
        let e = self.binary(8)?;
        self.value_of(&e).map_or_else(|| error(spot, "a constant number is needed here"), Ok)
    }
    fn value_of(&self, e: &Expr) -> Option<i64> {
        Some(match &e.what {
            What::Number(Base::Float, bits) => f32::from_bits(*bits) as i64,
            What::Number(Base::Int, bits) => i64::from(*bits as i32),
            What::Number(_, bits) => i64::from(*bits),
            What::Name(n) => *self.constants.get(n)?,
            What::Unary("-", a) => -self.value_of(a)?,
            What::Unary("!", a) => (self.value_of(a)? == 0) as i64,
            What::Unary("~", a) => !self.value_of(a)?,
            What::Binary(sign, a, b) => super::text::combine(sign, self.value_of(a)?, self.value_of(b)?),
            What::Choose(c, a, b) => if self.value_of(c)? != 0 { self.value_of(a)? } else { self.value_of(b)? },
            What::Cast(Type::Num(n), a) if n.count() == 1 => self.value_of(a)?,
            What::Construct(Type::Num(n), list) if n.count() == 1 && list.len() == 1 => self.value_of(&list[0])?,
            _ => return None,
        })
    }
    /// `[3][4]` behind a name. An empty pair gets its size from the value.
    fn arrays(&mut self, ty: Type) -> Result<(Type, bool)> {
        let mut sizes = Vec::new();
        let mut is_open = false;
        while self.eat("[") {
            if self.eat("]") {
                sizes.push(0);
                is_open = true;
                continue;
            }
            let spot = self.spot();
            let e = self.expr()?;
            match self.value_of(&e) {
                Some(n) if n > 0 && n <= 0x1_0000 => sizes.push(n as u32),
                _ => return error(spot, "array dimensions must be literal scalar expressions"),
            }
            self.need("]")?;
        }
        Ok((sizes.into_iter().rev().fold(ty, |t, n| Type::Array(Rc::new(t), n)), is_open))
    }
    fn semantic(&mut self) -> Result<Semantic> {
        Ok(Semantic::new(&self.name()?))
    }
    fn read_struct(&mut self) -> Result<Type> {
        self.step();
        let name = match self.word().name() {
            Some(_) => self.name()?,
            None => {
                self.unnamed += 1;
                "<unnamed>".into()
            }
        };
        let (mut members, mut methods) = (Vec::new(), Vec::new());
        if self.eat(":") {
            let spot = self.spot();
            let parent = self.name()?;
            let Some(Type::Struct(parent)) = self.known(&parent) else {
                return error(spot, format!("'{parent}' is not a structure"));
            };
            members.extend(parent.members.iter().cloned());
            methods.extend(parent.methods.iter().cloned());
        }
        self.need("{")?;
        while !self.eat("}") {
            let m = self.modifiers();
            let ty = self.read_type(&m)?.0;
            if self.ahead(1).is("(") {
                let function = self.function(ty, Vec::new())?;
                methods.push(Rc::new(function));
                self.eat(";");
                continue;
            }
            loop {
                let name = self.name()?;
                let ty = self.arrays(ty.clone())?.0;
                let semantic = if self.eat(":") { Some(self.semantic()?) } else { None };
                members.push(Member { name, ty, semantic, interpolation: m.interpolation });
                if !self.eat(",") {
                    break;
                }
            }
            self.need(";")?;
        }
        let ty = Type::Struct(Rc::new(Struct { name: name.to_string(), members, methods }));
        if &*name != "<unnamed>" {
            self.types.last_mut().unwrap().insert(name, ty.clone());
        }
        Ok(ty)
    }

    // --- Outside of functions ---

    fn attributes(&mut self) -> Result<Vec<Attribute>> {
        let mut all = Vec::new();
        while self.is("[") {
            self.step();
            let is_double = self.eat("[");
            loop {
                let mut name = self.name()?.to_string();
                while self.eat("::") {
                    name = self.name()?.to_string();
                }
                let arguments = if self.eat("(") { self.list(")")? } else { Vec::new() };
                all.push(Attribute { name: name.to_ascii_lowercase(), arguments });
                if !self.eat(",") {
                    break;
                }
            }
            self.need("]")?;
            if is_double {
                self.need("]")?;
            }
        }
        Ok(all)
    }
    /// One declaration. `buffer` is that around it.
    fn outside(&mut self, buffer: Option<usize>, is_shared: bool) -> Result<()> {
        if self.eat(";") {
            return Ok(());
        }
        let spot = self.spot();
        match self.word().name() {
            Some("#pragma row_major" | "#pragma column_major") => {
                self.by_rows = self.is_name("#pragma row_major");
                self.step();
                return Ok(());
            }
            Some("typedef") => {
                self.step();
                let m = self.modifiers();
                let ty = self.read_type(&m)?.0;
                loop {
                    let name = self.name()?;
                    let ty = self.arrays(ty.clone())?.0;
                    self.types.last_mut().unwrap().insert(name, ty);
                    if !self.eat(",") {
                        break;
                    }
                }
                return self.need(";");
            }
            Some("cbuffer" | "tbuffer" | "CBUFFER" | "TBUFFER") if buffer.is_none() => return self.buffer(is_shared),
            Some("shared") if matches!(self.ahead(1).name(), Some("cbuffer" | "tbuffer")) => {
                self.step();
                return self.buffer(true);
            }
            Some("ConstantBuffer" | "TextureBuffer") if self.ahead(1).is("<") => return self.buffer_object(),
            Some("technique" | "Technique" | "TECHNIQUE" | "technique9") => return self.technique(9),
            Some("technique10" | "Technique10") => return self.technique(10),
            Some("technique11" | "Technique11") => return self.technique(11),
            Some("interface" | "namespace") => {
                return error(spot, "interfaces and namespaces are not supported by this compiler");
            }
            _ => {}
        }
        let attributes = self.attributes()?;
        let m = self.modifiers();
        let has_struct = self.is_name("struct") || self.is_name("class");
        let (ty, _) = self.read_type(&m)?;
        if has_struct && self.eat(";") {
            return Ok(());
        }
        // Some write `const` or `static` behind the type.
        let later = self.modifiers();
        let m = Modifiers { is_static: m.is_static || later.is_static, is_const: m.is_const || later.is_const, ..m };
        if self.ahead(1).is("(") {
            let function = self.function(ty, attributes)?;
            self.program.functions.push(Rc::new(function));
            return Ok(());
        }
        for mut variable in self.variables(ty, &m)? {
            let is_plain = !variable.is_static && !variable.is_shared_memory;
            if variable.is_const && !variable.is_static && variable.value.is_some() {
                // It is still something that the program could set, but its value can be a size.
                self.note_constant(&variable);
            }
            variable.is_shared |= is_shared;
            let has_numbers = !variable.ty.has_objects() && !matches!(variable.ty.innermost().0, Type::Text);
            let place = (is_plain && has_numbers).then(|| buffer.unwrap_or(0));
            let number = self.program.globals.len();
            if let Some(b) = place {
                self.program.buffers[b].variables.push(number);
            }
            self.program.globals.push(Global { variable: Rc::new(variable), buffer: place });
        }
        Ok(())
    }
    fn note_constant(&mut self, v: &Variable) {
        if let (Some(value), Some(n)) = (&v.value, v.ty.num()) {
            if let Some(value) = self.value_of(value).filter(|_| n.count() == 1) {
                self.constants.insert(v.name.clone(), value);
            }
        }
    }
    fn buffer(&mut self, is_shared: bool) -> Result<()> {
        let is_texture = self.word().name().is_some_and(|n| n.eq_ignore_ascii_case("tbuffer"));
        self.step();
        let name = self.name()?;
        let mut register = Register::default();
        while self.eat(":") {
            self.place(&mut register, &mut None, &mut None)?;
        }
        let number = self.program.buffers.len();
        self.program.buffers.push(Buffer { name, is_texture, register, is_shared, variables: Vec::new() });
        self.need("{")?;
        while !self.eat("}") {
            self.outside(Some(number), is_shared)?;
        }
        self.eat(";");
        Ok(())
    }
    fn buffer_object(&mut self) -> Result<()> {
        let is_texture = self.is_name("TextureBuffer");
        let (ty, _) = self.read_type(&Modifiers::default())?;
        for variable in self.variables(ty, &Modifiers::default())? {
            let number = self.program.globals.len();
            self.program.buffers.push(Buffer {
                name: variable.name.clone(), is_texture, register: variable.register.clone(), is_shared: false, variables: vec![number],
            });
            let buffer = Some(self.program.buffers.len() - 1);
            let variable = Rc::new(Variable { register: Register::default(), ..variable });
            self.program.globals.push(Global { variable, buffer });
        }
        Ok(())
    }
    /// What stands behind a `:`.
    fn place(&mut self, register: &mut Register, pack: &mut Option<u32>, semantic: &mut Option<Semantic>) -> Result<()> {
        let spot = self.spot();
        let name = self.name()?;
        let is_register = &*name == "register";
        if !is_register && &*name != "packoffset" {
            *semantic = Some(Semantic::new(&name));
            return Ok(());
        }
        self.need("(")?;
        let mut all = vec![self.name()?];
        let mut component = 0;
        if !is_register && self.eat(".") {
            let c = self.name()?;
            component = "xyzw".find(&*c).or_else(|| "rgba".find(&*c)).unwrap_or(0) as u32;
        }
        // `register(t0[2])`
        let mut more = 0;
        while !self.eat(")") {
            if self.eat("[") {
                more = self.constant()? as u32;
                self.need("]")?;
            } else if self.eat(",") {
                all.push(self.name()?);
            } else {
                return self.unexpected();
            }
        }
        // `register(ps_2_0, s3)` is only for one kind of shader.
        for one in &all {
            if let Some(space) = one.strip_prefix("space") {
                register.space = space.parse().unwrap_or(0);
                continue;
            }
            let letter = one.chars().next().unwrap_or(' ').to_ascii_lowercase();
            let Ok(number) = one.get(1..).unwrap_or("").parse::<u32>() else {
                if one.contains('_') {
                    continue;
                }
                return error(spot, format!("invalid register specification '{one}'"));
            };
            if is_register {
                register.place = Some((letter, number + more));
            } else {
                *pack = Some(number * 16 + component * 4);
            }
        }
        Ok(())
    }
    /// The names behind a type, up to the `;`.
    fn variables(&mut self, ty: Type, m: &Modifiers) -> Result<Vec<Variable>> {
        let mut all = Vec::new();
        loop {
            let spot = self.spot();
            let name = self.name()?;
            let (mut ty, is_open) = self.arrays(ty.clone())?;
            let (mut register, mut pack_offset, mut semantic) = (Register::default(), None, None);
            while self.eat(":") {
                self.place(&mut register, &mut pack_offset, &mut semantic)?;
            }
            let annotations = if self.is("<") { self.annotations()? } else { Vec::new() };
            let value = if self.eat("=") {
                Some(self.initial(&ty)?)
            } else if self.is("{") {
                Some(self.state_list(&ty)?)
            } else {
                None
            };
            if is_open {
                let n = match value.as_ref().map(|v| &v.what) {
                    Some(What::List(list)) => {
                        let Type::Array(inner, _) = &ty else { unreachable!() };
                        // Either one value for each element, or all numbers in a row.
                        let inner_count = inner.count().max(1);
                        let is_flat = list.len() > 1 && inner_count > 1 && list.iter().all(|e| matches!(e.what, What::Number(..)));
                        if is_flat { list.len() / inner_count } else { list.len() }
                    }
                    // The function around it says how many there are.
                    _ => 0,
                };
                if let Type::Array(inner, _) = ty {
                    ty = Type::Array(inner, n as u32);
                }
            }
            let variable = Variable {
                name, ty, spot, value, semantic, register, pack_offset, is_static: m.is_static, is_const: m.is_const,
                is_shared_memory: m.is_shared_memory, is_shared: m.is_shared, annotations,
            };
            if m.is_const {
                self.note_constant(&variable);
            } else {
                self.constants.remove(&variable.name);
            }
            all.push(variable);
            if !self.eat(",") {
                break;
            }
        }
        self.need(";")?;
        Ok(all)
    }
    fn initial(&mut self, ty: &Type) -> Result<Expr> {
        if self.is("{") {
            let spot = self.spot();
            // Objects of effects have settings here.
            if matches!(ty.innermost().0, Type::Object(_)) && self.ahead(1).name().is_some() && (self.ahead(2).is("=") || self.ahead(2).is("[")) {
                return self.state_list(ty);
            }
            self.step();
            return Ok(Expr { spot, what: What::List(self.inner_list()?) });
        }
        if self.is_name("sampler_state") {
            self.step();
            return self.state_list(ty);
        }
        self.assignment()
    }
    fn inner_list(&mut self) -> Result<Vec<Expr>> {
        let mut all = Vec::new();
        while !self.eat("}") {
            let spot = self.spot();
            if self.eat("{") {
                all.push(Expr { spot, what: What::List(self.inner_list()?) });
            } else {
                all.push(self.assignment()?);
            }
            if !self.eat(",") && !self.is("}") {
                return self.unexpected();
            }
        }
        Ok(all)
    }
    fn annotations(&mut self) -> Result<Vec<Rc<Variable>>> {
        self.need("<")?;
        let mut all = Vec::new();
        while !self.eat(">") {
            let m = self.modifiers();
            let ty = self.read_type(&m)?.0;
            all.extend(self.variables(ty, &m)?.into_iter().map(Rc::new));
        }
        Ok(all)
    }
    fn parameter(&mut self) -> Result<Parameter> {
        let m = self.modifiers();
        let (ty, patch) = self.read_type(&m)?;
        let later = self.modifiers();
        // A declaration does not have to name its parameters.
        let name = if self.word().name().is_some() { self.name()? } else { "".into() };
        let ty = self.arrays(ty)?.0;
        let (mut register, mut semantic) = (Register::default(), None);
        while self.eat(":") {
            self.place(&mut register, &mut None, &mut semantic)?;
        }
        let value = if self.eat("=") { Some(self.assignment()?) } else { None };
        Ok(Parameter {
            name, ty, direction: m.direction.unwrap_or(Direction::In), semantic, interpolation: m.interpolation.max(later.interpolation),
            is_uniform: m.is_uniform, value, primitive: m.primitive, patch, register,
        })
    }
    fn function(&mut self, returns: Type, attributes: Vec<Attribute>) -> Result<Function> {
        let spot = self.spot();
        let name = self.name()?;
        self.need("(")?;
        let mut parameters = Vec::new();
        if self.is_name("void") && self.ahead(1).is(")") {
            self.step();
        }
        while !self.eat(")") {
            parameters.push(self.parameter()?);
            if !self.eat(",") && !self.is(")") {
                return self.unexpected();
            }
        }
        let mut semantic = None;
        while self.eat(":") {
            self.place(&mut Register::default(), &mut None, &mut semantic)?;
        }
        let body = if self.eat(";") {
            None
        } else {
            self.need("{")?;
            Some(self.statements()?)
        };
        Ok(Function { name, returns, semantic, parameters, body, attributes, spot })
    }

    // --- Effects ---

    /// `{ A = 1; B[2] = x; f(a, b); }`, or several of these for an array.
    fn state_list(&mut self, ty: &Type) -> Result<Expr> {
        let spot = self.spot();
        self.need("{")?;
        if matches!(ty, Type::Array(..)) {
            let mut all = Vec::new();
            while !self.eat("}") {
                if self.is("{") {
                    all.push(self.state_list(&Type::Void)?);
                } else if self.eat_name("sampler_state") {
                    all.push(self.state_list(&Type::Void)?);
                } else {
                    all.push(self.assignment()?);
                }
                if !self.eat(",") && !self.is("}") {
                    return self.unexpected();
                }
            }
            return Ok(Expr { spot, what: What::List(all) });
        }
        Ok(Expr { spot, what: What::State(Rc::new(self.settings()?)) })
    }
    fn settings(&mut self) -> Result<Vec<Setting>> {
        let mut all = Vec::new();
        while !self.eat("}") {
            if self.eat(";") {
                continue;
            }
            let spot = self.spot();
            let name = self.name()?;
            if self.eat("(") {
                let value = self.list(")")?;
                self.need(";")?;
                all.push(Setting { name, index: None, value, spot, is_call: true });
                continue;
            }
            let index = if self.eat("[") {
                let n = self.constant()? as u32;
                self.need("]")?;
                Some(n)
            } else {
                None
            };
            self.need("=")?;
            let spot = self.spot();
            let value = if self.eat("{") {
                self.inner_list()?
            } else if self.eat("<") {
                // The old way to name a texture
                let name = self.name()?;
                let mut texture = Expr { spot, what: What::Name(name) };
                if self.eat("[") {
                    let index = Expr { spot, what: What::Number(Base::Uint, self.constant()? as u32) };
                    self.need("]")?;
                    texture = Expr { spot, what: What::Index(Box::new(texture), Box::new(index)) };
                }
                self.need(">")?;
                vec![texture]
            } else {
                vec![self.expr()?]
            };
            if !self.eat(";") && !self.is("}") {
                return self.unexpected();
            }
            all.push(Setting { name, index, value, spot, is_call: false });
        }
        Ok(all)
    }
    fn technique(&mut self, version: u32) -> Result<()> {
        self.step();
        let name = if self.word().name().is_some() { Some(self.name()?) } else { None };
        let annotations = if self.is("<") { self.annotations()? } else { Vec::new() };
        self.need("{")?;
        let mut passes = Vec::new();
        while !self.eat("}") {
            if !(self.eat_name("pass") || self.eat_name("Pass")) {
                return self.unexpected();
            }
            let name = if self.word().name().is_some() { Some(self.name()?) } else { None };
            let annotations = if self.is("<") { self.annotations()? } else { Vec::new() };
            self.need("{")?;
            passes.push(Pass { name, annotations, settings: self.settings()? });
        }
        self.eat(";");
        self.program.techniques.push(Technique { name, annotations, passes, version });
        Ok(())
    }

    // --- Statements ---

    /// Up to the `}`.
    fn statements(&mut self) -> Result<Vec<Statement>> {
        self.types.push(HashMap::new());
        let mut all = Vec::new();
        while !self.eat("}") {
            if matches!(self.word().kind, Kind::End) {
                return self.unexpected();
            }
            all.push(self.statement()?);
        }
        self.types.pop();
        Ok(all)
    }
    fn is_declaration(&self) -> bool {
        let Some(name) = self.word().name() else { return false };
        if matches!(name, "static" | "const" | "uniform" | "precise" | "row_major" | "column_major" | "struct" | "volatile" | "linear") {
            return true;
        }
        // `float3(...)` is an expression, and `float3 x` is not.
        self.is_type_at(0) && (self.ahead(1).name().is_some() || self.ahead(1).is("<"))
    }
    fn statement(&mut self) -> Result<Statement> {
        let spot = self.spot();
        let attributes = self.attributes()?;
        let what = self.does()?;
        Ok(Statement { spot, what, attributes })
    }
    fn does(&mut self) -> Result<Does> {
        if self.eat(";") {
            return Ok(Does::Nothing);
        }
        if self.eat("{") {
            return Ok(Does::Block(self.statements()?));
        }
        let word = self.word().name().unwrap_or("").to_owned();
        match &*word {
            "typedef" => {
                self.outside(None, false)?;
                return Ok(Does::Nothing);
            }
            "if" => {
                self.step();
                self.need("(")?;
                let condition = self.expr()?;
                self.need(")")?;
                let then = Box::new(self.statement()?);
                let other = if self.eat_name("else") { Some(Box::new(self.statement()?)) } else { None };
                return Ok(Does::If(condition, then, other));
            }
            "for" => {
                self.step();
                self.need("(")?;
                self.types.push(HashMap::new());
                let start = if self.eat(";") { None } else { Some(Box::new(self.statement()?)) };
                let condition = if self.is(";") { None } else { Some(self.expr()?) };
                self.need(";")?;
                let step = if self.is(")") { None } else { Some(self.expr()?) };
                self.need(")")?;
                let body = Box::new(self.statement()?);
                self.types.pop();
                return Ok(Does::Loop(start, condition, step, body, false));
            }
            "while" => {
                self.step();
                self.need("(")?;
                let condition = self.expr()?;
                self.need(")")?;
                return Ok(Does::Loop(None, Some(condition), None, Box::new(self.statement()?), false));
            }
            "do" => {
                self.step();
                let body = Box::new(self.statement()?);
                if !self.eat_name("while") {
                    return self.unexpected();
                }
                self.need("(")?;
                let condition = self.expr()?;
                self.need(")")?;
                self.need(";")?;
                return Ok(Does::Loop(None, Some(condition), None, body, true));
            }
            "switch" => return self.switch(),
            "return" => {
                self.step();
                let value = if self.is(";") { None } else { Some(self.expr()?) };
                self.need(";")?;
                return Ok(Does::Return(value));
            }
            "break" | "continue" | "discard" => {
                self.step();
                self.need(";")?;
                return Ok(match &*word {
                    "break" => Does::Break,
                    "continue" => Does::Continue,
                    _ => Does::Discard,
                });
            }
            _ => {}
        }
        if self.is_declaration() {
            let has_struct = self.is_name("struct");
            let m = self.modifiers();
            let ty = self.read_type(&m)?.0;
            if has_struct && self.eat(";") {
                return Ok(Does::Nothing);
            }
            return Ok(Does::Declare(self.variables(ty, &m)?.into_iter().map(Rc::new).collect()));
        }
        let e = self.expr()?;
        self.need(";")?;
        Ok(Does::Expr(e))
    }
    fn switch(&mut self) -> Result<Does> {
        self.step();
        self.need("(")?;
        let value = self.expr()?;
        self.need(")")?;
        self.need("{")?;
        let mut cases: Vec<Case> = Vec::new();
        while !self.eat("}") {
            let value = if self.eat_name("case") {
                Some(self.choose()?)
            } else if self.eat_name("default") {
                None
            } else if let Some(case) = cases.last_mut() {
                let mut body = std::mem::take(&mut case.body);
                body.push(self.statement()?);
                cases.last_mut().unwrap().body = body;
                continue;
            } else {
                return self.unexpected();
            };
            self.need(":")?;
            match cases.last_mut() {
                Some(case) if case.body.is_empty() => case.values.push(value),
                _ => cases.push(Case { values: vec![value], body: Vec::new() }),
            }
        }
        Ok(Does::Switch(value, cases))
    }

    // --- Expressions ---

    fn list(&mut self, end: &str) -> Result<Vec<Expr>> {
        let mut all = Vec::new();
        while !self.eat(end) {
            all.push(self.assignment()?);
            if !self.eat(",") && !self.is(end) {
                return self.unexpected();
            }
        }
        Ok(all)
    }
    fn expr(&mut self) -> Result<Expr> {
        let mut left = self.assignment()?;
        while self.is(",") {
            let spot = self.spot();
            self.step();
            let right = self.assignment()?;
            left = Expr { spot, what: What::Comma(Box::new(left), Box::new(right)) };
        }
        Ok(left)
    }
    fn assignment(&mut self) -> Result<Expr> {
        let left = self.choose()?;
        let Kind::Sign(sign) = self.word().kind else { return Ok(left) };
        let operator = match sign {
            "=" => "",
            "+=" => "+",
            "-=" => "-",
            "*=" => "*",
            "/=" => "/",
            "%=" => "%",
            "&=" => "&",
            "|=" => "|",
            "^=" => "^",
            "<<=" => "<<",
            ">>=" => ">>",
            _ => return Ok(left),
        };
        let spot = self.spot();
        self.step();
        let right = self.assignment()?;
        Ok(Expr { spot, what: What::Assign(operator, Box::new(left), Box::new(right)) })
    }
    fn choose(&mut self) -> Result<Expr> {
        let condition = self.binary(0)?;
        let spot = self.spot();
        if !self.eat("?") {
            return Ok(condition);
        }
        let yes = self.assignment()?;
        self.need(":")?;
        let no = self.assignment()?;
        Ok(Expr { spot, what: What::Choose(Box::new(condition), Box::new(yes), Box::new(no)) })
    }
    fn binary(&mut self, least: u32) -> Result<Expr> {
        let mut left = self.unary()?;
        loop {
            let Kind::Sign(sign) = self.word().kind else { return Ok(left) };
            let strength = strength(sign);
            if strength <= least {
                return Ok(left);
            }
            let spot = self.spot();
            self.step();
            let right = self.binary(strength)?;
            left = Expr { spot, what: What::Binary(sign, Box::new(left), Box::new(right)) };
        }
    }
    fn unary(&mut self) -> Result<Expr> {
        let spot = self.spot();
        let Kind::Sign(sign) = self.word().kind else { return self.postfix() };
        match sign {
            "-" | "!" | "~" => {
                self.step();
                let inner = self.unary()?;
                // A number with its sign is one number.
                if let (What::Number(base, bits), "-") = (&inner.what, sign) {
                    let bits = if *base == Base::Float { bits ^ 1 << 31 } else { bits.wrapping_neg() };
                    return Ok(Expr { spot, what: What::Number(*base, bits) });
                }
                Ok(Expr { spot, what: What::Unary(sign, Box::new(inner)) })
            }
            "+" => {
                self.step();
                self.unary()
            }
            "++" | "--" => {
                self.step();
                let inner = self.unary()?;
                Ok(Expr { spot, what: What::Step(&sign[..1], false, Box::new(inner)) })
            }
            "(" if self.is_cast() => {
                self.step();
                let m = self.modifiers();
                let ty = self.read_type(&m)?.0;
                let ty = self.arrays(ty)?.0;
                self.need(")")?;
                let inner = self.unary()?;
                Ok(Expr { spot, what: What::Cast(ty, Box::new(inner)) })
            }
            _ => self.postfix(),
        }
    }
    /// Whether the `(` here begins a cast.
    fn is_cast(&self) -> bool {
        if matches!(self.ahead(1).name(), Some("const" | "row_major" | "column_major" | "struct")) {
            return true;
        }
        self.is_type_at(1) && (self.ahead(2).is(")") || self.ahead(2).is("[") || self.ahead(2).is("<"))
            || self.ahead(1).name() == Some("unsigned")
    }
    fn postfix(&mut self) -> Result<Expr> {
        let mut e = self.primary()?;
        loop {
            let spot = self.spot();
            let what = if self.eat(".") {
                let name = self.name()?;
                if self.eat("(") {
                    What::Method(Box::new(e), name, self.list(")")?)
                } else {
                    What::Member(Box::new(e), name)
                }
            } else if self.eat("[") {
                let index = self.expr()?;
                self.need("]")?;
                What::Index(Box::new(e), Box::new(index))
            } else if self.eat("++") {
                What::Step("+", true, Box::new(e))
            } else if self.eat("--") {
                What::Step("-", true, Box::new(e))
            } else {
                return Ok(e);
            };
            e = Expr { spot, what };
        }
    }
    fn primary(&mut self) -> Result<Expr> {
        let spot = self.spot();
        let made = |what| Ok(Expr { spot, what });
        match self.word().kind.clone() {
            Kind::Number(text) => {
                self.step();
                let Some((base, bits)) = number(&text) else { return error(spot, format!("invalid number '{text}'")) };
                made(What::Number(base, bits))
            }
            Kind::Text(first) => {
                // Several in a row are one.
                let mut all = first.to_string();
                self.step();
                while let Kind::Text(next) = self.word().kind.clone() {
                    all += &next;
                    self.step();
                }
                made(What::Text(all.into()))
            }
            Kind::Sign("(") => {
                self.step();
                let inner = self.expr()?;
                self.need(")")?;
                Ok(inner)
            }
            Kind::Sign("{") => {
                self.step();
                made(What::List(self.inner_list()?))
            }
            Kind::Name(name) => {
                match &*name {
                    "true" | "TRUE" | "True" => {
                        self.step();
                        return made(What::Number(Base::Bool, u32::MAX));
                    }
                    "false" | "FALSE" | "False" => {
                        self.step();
                        return made(What::Number(Base::Bool, 0));
                    }
                    "compile" => {
                        self.step();
                        let target = self.name()?;
                        return made(What::Compile(target, Box::new(self.postfix()?)));
                    }
                    "CompileShader" if self.ahead(1).is("(") => {
                        self.step();
                        self.step();
                        let target = self.name()?;
                        self.need(",")?;
                        let call = self.postfix()?;
                        self.need(")")?;
                        return made(What::Compile(target, Box::new(call)));
                    }
                    _ => {}
                }
                let begins = self.ahead(1).is("(") || self.ahead(1).is("<") && is_generic(&name);
                if begins && self.is_type_at(0) {
                    let ty = self.read_type(&Modifiers::default())?.0;
                    self.need("(")?;
                    return made(What::Construct(ty, self.list(")")?));
                }
                self.step();
                if self.eat("(") {
                    return made(What::Call(name, self.list(")")?));
                }
                made(What::Name(name))
            }
            _ => self.unexpected(),
        }
    }
}
/// The same type, with matrices in the other order if that is said.
fn ordered(ty: Type, by_rows: Option<bool>) -> Type {
    match (ty, by_rows) {
        (Type::Num(n), Some(by_rows)) => Type::Num(Num { by_rows, ..n }),
        (Type::Array(t, n), Some(_)) => Type::Array(Rc::new(ordered((*t).clone(), by_rows)), n),
        (other, _) => other,
    }
}
fn number(text: &str) -> Option<(Base, u32)> {
    let is_hex = text.starts_with("0x") || text.starts_with("0X");
    let is_float = !is_hex && text.contains(['.', 'e', 'E', 'f', 'F', 'h', 'H']);
    if is_float {
        let digits = text.trim_end_matches(['f', 'F', 'h', 'H', 'l', 'L']);
        return Some((Base::Float, digits.parse::<f32>().ok()?.to_bits()));
    }
    let value = whole_number(text)? as u32;
    let is_unsigned = text.ends_with(['u', 'U', 'l', 'L']) && text.contains(['u', 'U']) || value > i32::MAX as u32;
    Some((if is_unsigned { Base::Uint } else { Base::Int }, value))
}
