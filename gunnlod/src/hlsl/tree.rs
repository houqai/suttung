//! What the parser makes out of a shader: types, expressions, statements, and everything outside of functions.
use super::text::Spot;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub enum Base {
    /// The order is that in which the types of two sides of an operator win.
    Bool,
    Int,
    Uint,
    Float,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Form {
    Scalar,
    Vector,
    Matrix,
}
/// A number, or several in rows and columns. A vector has one row.
#[derive(Clone, Copy, Debug)]
pub struct Num {
    pub base: Base,
    pub form: Form,
    pub rows: u32,
    pub columns: u32,
    /// How a matrix lies in a constant buffer.
    pub by_rows: bool,
}
impl PartialEq for Num {
    fn eq(&self, other: &Num) -> bool {
        (self.base, self.form, self.rows, self.columns) == (other.base, other.form, other.rows, other.columns)
    }
}
impl Num {
    pub fn scalar(base: Base) -> Num {
        Num { base, form: Form::Scalar, rows: 1, columns: 1, by_rows: false }
    }
    pub fn vector(base: Base, columns: u32) -> Num {
        Num { base, form: Form::Vector, rows: 1, columns, by_rows: false }
    }
    pub fn count(&self) -> u32 {
        self.rows * self.columns
    }
    pub fn with(self, base: Base) -> Num {
        Num { base, ..self }
    }
}

/// The kinds of textures, with the numbers that they have in declarations.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum Shape {
    Buffer = 1,
    D1 = 2,
    D2 = 3,
    D2Samples = 4,
    D3 = 5,
    Cube = 6,
    D1Array = 7,
    D2Array = 8,
    D2SamplesArray = 9,
    CubeArray = 10,
}
impl Shape {
    /// The numbers that choose a place, without that of the element of an array.
    pub fn axes(self) -> u32 {
        match self {
            Shape::Buffer | Shape::D1 | Shape::D1Array => 1,
            Shape::D2 | Shape::D2Samples | Shape::D2Array | Shape::D2SamplesArray => 2,
            Shape::D3 | Shape::Cube | Shape::CubeArray => 3,
        }
    }
    pub fn is_array(self) -> bool {
        matches!(self, Shape::D1Array | Shape::D2Array | Shape::D2SamplesArray | Shape::CubeArray)
    }
    pub fn has_samples(self) -> bool {
        matches!(self, Shape::D2Samples | Shape::D2SamplesArray)
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    Read,
    Write,
    Append,
    Consume,
}
#[derive(Clone, PartialEq, Debug)]
pub enum Object {
    /// Also typed buffers. The number is what one element has.
    Texture { shape: Shape, is_writable: bool, is_coherent: bool, element: Num, samples: u32 },
    Sampler,
    /// For comparisons.
    Comparer,
    Structured { element: Rc<Type>, access: Access, is_coherent: bool },
    Bytes { is_writable: bool, is_coherent: bool },
    /// The output of a geometry shader: 1 points, 3 lines, 5 triangles.
    Stream(u32, Rc<Type>),
    /// Something that only effects know, such as a BlendState.
    Of(&'static str),
}
#[derive(Clone, Debug)]
pub enum Type {
    Void,
    Text,
    Num(Num),
    Array(Rc<Type>, u32),
    Struct(Rc<Struct>),
    Object(Object),
}
impl PartialEq for Type {
    fn eq(&self, other: &Type) -> bool {
        match (self, other) {
            (Type::Void, Type::Void) | (Type::Text, Type::Text) => true,
            (Type::Num(a), Type::Num(b)) => a == b,
            (Type::Array(a, n), Type::Array(b, m)) => a == b && n == m,
            (Type::Struct(a), Type::Struct(b)) => Rc::ptr_eq(a, b),
            (Type::Object(a), Type::Object(b)) => a == b,
            _ => false,
        }
    }
}
impl Type {
    pub const BOOL: Type = Type::scalar(Base::Bool);
    pub const INT: Type = Type::scalar(Base::Int);
    pub const UINT: Type = Type::scalar(Base::Uint);
    pub const FLOAT: Type = Type::scalar(Base::Float);
    const fn scalar(base: Base) -> Type {
        Type::Num(Num { base, form: Form::Scalar, rows: 1, columns: 1, by_rows: false })
    }
    pub fn vector(base: Base, columns: u32) -> Type {
        Type::Num(Num::vector(base, columns))
    }
    /// Of how many single numbers it consists. An object counts as one.
    pub fn count(&self) -> usize {
        match self {
            Type::Void | Type::Text => 0,
            Type::Num(n) => n.count() as usize,
            Type::Array(t, n) => t.count() * *n as usize,
            Type::Struct(s) => s.members.iter().map(|m| m.ty.count()).sum(),
            Type::Object(_) => 1,
        }
    }
    pub fn num(&self) -> Option<Num> {
        match self {
            Type::Num(n) => Some(*n),
            _ => None,
        }
    }
    /// The kinds of all single numbers. None stands for objects.
    pub fn bases(&self, out: &mut Vec<Option<Base>>) {
        match self {
            Type::Void | Type::Text => {}
            Type::Num(n) => out.extend((0..n.count()).map(|_| Some(n.base))),
            Type::Array(t, n) => (0..*n).for_each(|_| t.bases(out)),
            Type::Struct(s) => s.members.iter().for_each(|m| m.ty.bases(out)),
            Type::Object(_) => out.push(None),
        }
    }
    pub fn has_objects(&self) -> bool {
        match self {
            Type::Array(t, _) => t.has_objects(),
            Type::Struct(s) => s.members.iter().any(|m| m.ty.has_objects()),
            Type::Object(_) => true,
            _ => false,
        }
    }
    /// The type inside of all arrays, and how many of them there are together.
    pub fn innermost(&self) -> (&Type, u32) {
        match self {
            Type::Array(t, n) => {
                let (inner, m) = t.innermost();
                (inner, n * m)
            }
            other => (other, 1),
        }
    }
    /// For messages, and for what shaders say about themselves.
    pub fn name(&self) -> String {
        match self {
            Type::Void => "void".into(),
            Type::Text => "string".into(),
            Type::Num(n) => {
                let base = match n.base {
                    Base::Bool => "bool",
                    Base::Int => "int",
                    Base::Uint => "uint",
                    Base::Float => "float",
                };
                match n.form {
                    Form::Scalar => base.into(),
                    Form::Vector => format!("{base}{}", n.columns),
                    Form::Matrix => format!("{base}{}x{}", n.rows, n.columns),
                }
            }
            Type::Array(t, n) => format!("{}[{n}]", t.name()),
            Type::Struct(s) => s.name.clone(),
            Type::Object(o) => match o {
                Object::Texture { shape, is_writable, element, .. } => {
                    let shape = match shape {
                        Shape::Buffer => "Buffer",
                        Shape::D1 => "Texture1D",
                        Shape::D2 => "Texture2D",
                        Shape::D2Samples => "Texture2DMS",
                        Shape::D3 => "Texture3D",
                        Shape::Cube => "TextureCube",
                        Shape::D1Array => "Texture1DArray",
                        Shape::D2Array => "Texture2DArray",
                        Shape::D2SamplesArray => "Texture2DMSArray",
                        Shape::CubeArray => "TextureCubeArray",
                    };
                    format!("{}{shape}<{}>", if *is_writable { "RW" } else { "" }, Type::Num(*element).name())
                }
                Object::Sampler => "SamplerState".into(),
                Object::Comparer => "SamplerComparisonState".into(),
                Object::Structured { element, access, .. } => {
                    let access = match access {
                        Access::Read => "",
                        Access::Write => "RW",
                        Access::Append => "Append",
                        Access::Consume => "Consume",
                    };
                    format!("{access}StructuredBuffer<{}>", element.name())
                }
                Object::Bytes { is_writable, .. } => if *is_writable { "RWByteAddressBuffer" } else { "ByteAddressBuffer" }.into(),
                Object::Stream(..) => "a stream".into(),
                Object::Of(name) => name.to_string(),
            },
        }
    }
}

/// `SV_Target1` becomes `SV_Target` and 1.
#[derive(Clone, Debug)]
pub struct Semantic {
    pub name: String,
    pub index: u32,
    /// As it was written. Effects find variables with it.
    pub whole: String,
}
impl Semantic {
    pub fn new(text: &str) -> Semantic {
        let name = text.trim_end_matches(|c: char| c.is_ascii_digit());
        // A name that is only digits cannot be, and a number that is too large is none.
        Semantic { name: name.into(), index: text[name.len()..].parse().unwrap_or(0), whole: text.into() }
    }
}
/// How a value changes inside of a triangle, with the numbers of declarations.
pub mod interpolation {
    pub const FLAT: u32 = 1;
    pub const LINEAR: u32 = 2;
    pub const CENTROID: u32 = 3;
    pub const NO_PERSPECTIVE: u32 = 4;
    pub const NO_PERSPECTIVE_CENTROID: u32 = 5;
    pub const SAMPLE: u32 = 6;
    pub const NO_PERSPECTIVE_SAMPLE: u32 = 7;
}
#[derive(Clone, Debug)]
pub struct Member {
    pub name: Rc<str>,
    pub ty: Type,
    pub semantic: Option<Semantic>,
    /// 0 if nothing is said.
    pub interpolation: u32,
}
#[derive(Debug)]
pub struct Struct {
    pub name: String,
    pub members: Vec<Member>,
    pub methods: Vec<Rc<Function>>,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub spot: Spot,
    pub what: What,
}
pub type Boxed = Box<Expr>;
#[derive(Clone, Debug)]
pub enum What {
    /// The bits of a number.
    Number(Base, u32),
    Text(Rc<str>),
    Name(Rc<str>),
    /// One of `-`, `!`, `~`.
    Unary(&'static str, Boxed),
    Binary(&'static str, Boxed, Boxed),
    /// The operator is that in front of `=`, or empty.
    Assign(&'static str, Boxed, Boxed),
    /// `+` or `-`, and whether the value is the one from before.
    Step(&'static str, bool, Boxed),
    Choose(Boxed, Boxed, Boxed),
    Call(Rc<str>, Vec<Expr>),
    Method(Boxed, Rc<str>, Vec<Expr>),
    /// `float3(1, 2, 3)`
    Construct(Type, Vec<Expr>),
    Cast(Type, Boxed),
    Member(Boxed, Rc<str>),
    Index(Boxed, Boxed),
    Comma(Boxed, Boxed),
    /// `{1, 2, 3}`
    List(Vec<Expr>),
    /// `compile vs_2_0 f(1)` and `CompileShader(vs_4_0, f(1))`: the target and the call.
    Compile(Rc<str>, Boxed),
    /// `sampler_state { ... }` and the settings of other objects in effects.
    State(Rc<Vec<Setting>>),
}
/// `BlendEnable[0] = TRUE;`
#[derive(Clone, Debug)]
pub struct Setting {
    pub name: Rc<str>,
    pub index: Option<u32>,
    pub value: Vec<Expr>,
    pub spot: Spot,
    /// `SetBlendState(a, b, c);`
    pub is_call: bool,
}

#[derive(Clone, Debug)]
pub struct Attribute {
    pub name: String,
    pub arguments: Vec<Expr>,
}
#[derive(Clone, Debug)]
pub struct Statement {
    pub spot: Spot,
    pub what: Does,
    pub attributes: Vec<Attribute>,
}
#[derive(Clone, Debug)]
pub enum Does {
    Nothing,
    Expr(Expr),
    Declare(Vec<Rc<Variable>>),
    Block(Vec<Statement>),
    If(Expr, Box<Statement>, Option<Box<Statement>>),
    /// Start, condition, step and body. The flag is for `do`, which runs the body before it looks at the condition.
    Loop(Option<Box<Statement>>, Option<Expr>, Option<Expr>, Box<Statement>, bool),
    Switch(Expr, Vec<Case>),
    Return(Option<Expr>),
    Break,
    Continue,
    Discard,
}
#[derive(Clone, Debug)]
pub struct Case {
    /// None for `default`.
    pub values: Vec<Option<Expr>>,
    pub body: Vec<Statement>,
}

/// `register(t3, space1)` and `packoffset(c0.y)`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Register {
    /// The letter with the number.
    pub place: Option<(char, u32)>,
    pub space: u32,
}
#[derive(Clone, Debug)]
pub struct Variable {
    pub name: Rc<str>,
    pub ty: Type,
    pub spot: Spot,
    pub value: Option<Expr>,
    pub semantic: Option<Semantic>,
    pub register: Register,
    /// In bytes.
    pub pack_offset: Option<u32>,
    pub is_static: bool,
    pub is_const: bool,
    pub is_shared_memory: bool,
    pub is_shared: bool,
    /// In effects: `<string UIName = "x";>`
    pub annotations: Vec<Rc<Variable>>,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direction {
    In,
    Out,
    Both,
}
#[derive(Clone, Debug)]
pub struct Parameter {
    pub name: Rc<str>,
    pub ty: Type,
    pub direction: Direction,
    pub semantic: Option<Semantic>,
    pub interpolation: u32,
    pub is_uniform: bool,
    pub value: Option<Expr>,
    /// Of a geometry shader: 1 points, 2 lines, 3 triangles, 6 and 7 with their neighbours.
    pub primitive: u32,
    /// 1 for InputPatch and 2 for OutputPatch.
    pub patch: u32,
    pub register: Register,
}
#[derive(Debug)]
pub struct Function {
    pub name: Rc<str>,
    pub returns: Type,
    pub semantic: Option<Semantic>,
    pub parameters: Vec<Parameter>,
    /// None for a declaration.
    pub body: Option<Vec<Statement>>,
    pub attributes: Vec<Attribute>,
    pub spot: Spot,
}
/// A `cbuffer` or a `tbuffer`. The first one is for variables outside of all.
#[derive(Clone, Debug)]
pub struct Buffer {
    pub name: Rc<str>,
    pub is_texture: bool,
    pub register: Register,
    pub is_shared: bool,
    /// Numbers in `globals`. A `ConstantBuffer<T>` has one variable with its own name.
    pub variables: Vec<usize>,
}
#[derive(Clone, Debug)]
pub struct Global {
    pub variable: Rc<Variable>,
    /// The buffer of a number that the program sets.
    pub buffer: Option<usize>,
}
#[derive(Clone, Debug)]
pub struct Pass {
    pub name: Option<Rc<str>>,
    pub annotations: Vec<Rc<Variable>>,
    pub settings: Vec<Setting>,
}
#[derive(Clone, Debug)]
pub struct Technique {
    pub name: Option<Rc<str>>,
    pub annotations: Vec<Rc<Variable>>,
    pub passes: Vec<Pass>,
    /// The number behind the word: 10 or 11.
    pub version: u32,
}
#[derive(Clone, Debug, Default)]
pub struct Program {
    pub globals: Vec<Global>,
    pub buffers: Vec<Buffer>,
    pub functions: Vec<Rc<Function>>,
    pub techniques: Vec<Technique>,
    /// Variables for the uniform parameters of the function that the shader begins with. Only that function sees them.
    pub parameters: Vec<usize>,
    /// Whether something must be calculated exactly as written.
    pub is_exact: bool,
}
