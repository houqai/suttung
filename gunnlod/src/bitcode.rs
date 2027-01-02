//! Reads bitcode of LLVM 3.7, the form in which shaders of model 6 are stored.
//!
//! The format is described in https://llvm.org/docs/BitCodeFormat.html. Only what shaders use is
//! understood. What is unknown leads to an error, not to wrong code.
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

type Result<T = ()> = std::result::Result<T, String>;

// --- Bits ---

struct Bits<'a> {
    data: &'a [u8],
    /// In bits.
    at: usize,
}
impl Bits<'_> {
    fn fixed(&mut self, n: u32) -> Result<u64> {
        if n > 64 || self.at + n as usize > self.data.len() * 8 {
            return Err("the bitcode ends too early".into());
        }
        let mut v = 0;
        let mut done = 0;
        while done < n {
            let shift = (self.at % 8) as u32;
            let take = (8 - shift).min(n - done);
            let part = (self.data[self.at / 8] >> shift) as u64 & ((1 << take) - 1);
            v |= part << done;
            done += take;
            self.at += take as usize;
        }
        Ok(v)
    }
    /// Groups of `n` bits, of which the highest one says whether another group follows.
    fn variable(&mut self, n: u32) -> Result<u64> {
        if !(2..=32).contains(&n) {
            return Err("bad width in bitcode".into());
        }
        let (mut v, mut shift) = (0u64, 0);
        loop {
            let part = self.fixed(n)?;
            v |= (part & ((1 << (n - 1)) - 1)).checked_shl(shift).unwrap_or(0);
            shift += n - 1;
            if part >> (n - 1) == 0 {
                return Ok(v);
            }
        }
    }
    fn align(&mut self) {
        self.at = self.at.next_multiple_of(32);
    }
}

#[derive(Clone, Copy)]
enum Field {
    Literal(u64),
    Fixed(u32),
    Variable(u32),
    Array,
    Letter,
    Blob,
}
type Shape = Rc<Vec<Field>>;

struct Record {
    code: u32,
    values: Vec<u64>,
}
impl Record {
    fn get(&self, i: usize) -> Result<u64> {
        self.values.get(i).copied().ok_or_else(|| format!("the bitcode record {} is too short", self.code))
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.values.iter().map(|v| *v as u8).collect::<Vec<_>>()).into_owned()
    }
}
enum Item {
    Record(Record),
    Block(Block),
}
struct Block {
    id: u32,
    items: Vec<Item>,
}

struct Reader<'a> {
    bits: Bits<'a>,
    /// Shapes of records that the information block gives to other blocks.
    shapes: HashMap<u32, Vec<Shape>>,
}
impl Reader<'_> {
    fn shape(&mut self) -> Result<Shape> {
        let count = self.bits.variable(5)?;
        let mut fields = Vec::new();
        for _ in 0..count {
            fields.push(if self.bits.fixed(1)? == 1 {
                Field::Literal(self.bits.variable(8)?)
            } else {
                match self.bits.fixed(3)? {
                    1 => Field::Fixed(self.bits.variable(5)? as u32),
                    2 => Field::Variable(self.bits.variable(5)? as u32),
                    3 => Field::Array,
                    4 => Field::Letter,
                    5 => Field::Blob,
                    other => return Err(format!("unknown encoding {other} in bitcode")),
                }
            });
        }
        Ok(Rc::new(fields))
    }
    fn scalar(&mut self, field: Field) -> Result<u64> {
        const LETTERS: &[u8; 64] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._";
        match field {
            Field::Literal(v) => Ok(v),
            Field::Fixed(0) | Field::Variable(0) => Ok(0),
            Field::Fixed(n) => self.bits.fixed(n),
            Field::Variable(n) => self.bits.variable(n),
            Field::Letter => Ok(LETTERS[self.bits.fixed(6)? as usize] as u64),
            Field::Array | Field::Blob => Err("a list inside of a list in bitcode".into()),
        }
    }
    fn shaped(&mut self, shape: &[Field]) -> Result<Record> {
        let mut values = Vec::new();
        let mut i = 0;
        while i < shape.len() {
            match shape[i] {
                Field::Array => {
                    let element = *shape.get(i + 1).ok_or("a list without elements in bitcode")?;
                    for _ in 0..self.bits.variable(6)? {
                        values.push(self.scalar(element)?);
                    }
                    i += 1;
                }
                Field::Blob => {
                    let len = self.bits.variable(6)?;
                    self.bits.align();
                    for _ in 0..len {
                        values.push(self.bits.fixed(8)?);
                    }
                    self.bits.align();
                }
                field => values.push(self.scalar(field)?),
            }
            i += 1;
        }
        if values.is_empty() {
            return Err("an empty record in bitcode".into());
        }
        let code = values.remove(0) as u32;
        Ok(Record { code, values })
    }
    /// The block that starts here, after its first number.
    fn block(&mut self, depth: u32) -> Result<Block> {
        const INFORMATION: u32 = 0;
        if depth > 16 {
            return Err("too many blocks in bitcode".into());
        }
        let id = self.bits.variable(8)? as u32;
        let width = self.bits.variable(4)? as u32;
        self.bits.align();
        self.bits.fixed(32)?; // the length
        let mut shapes = self.shapes.get(&id).cloned().unwrap_or_default();
        let mut items = Vec::new();
        let mut described = None;
        loop {
            match self.bits.fixed(width)? {
                0 => {
                    self.bits.align();
                    return Ok(Block { id, items });
                }
                1 => items.push(Item::Block(self.block(depth + 1)?)),
                2 => {
                    let shape = self.shape()?;
                    match described {
                        Some(other) if id == INFORMATION => self.shapes.entry(other).or_default().push(shape),
                        _ => shapes.push(shape),
                    }
                }
                3 => {
                    let code = self.bits.variable(6)? as u32;
                    let count = self.bits.variable(6)?;
                    let mut values = Vec::new();
                    for _ in 0..count {
                        values.push(self.bits.variable(6)?);
                    }
                    if id == INFORMATION && code == 1 {
                        described = values.first().map(|v| *v as u32);
                    }
                    items.push(Item::Record(Record { code, values }));
                }
                n => {
                    let shape = shapes.get(n as usize - 4).ok_or("unknown shape of a record in bitcode")?.clone();
                    items.push(Item::Record(self.shaped(&shape)?));
                }
            }
        }
    }
}

// --- The program ---

/// A number in `Module::types`.
pub type TypeId = usize;
#[derive(Clone, PartialEq, Debug)]
pub enum Type {
    Void,
    /// The number of bits.
    Float(u32),
    Int(u32),
    Pointer(TypeId, u32),
    Struct(Vec<TypeId>),
    Array(u32, TypeId),
    Vector(u32, TypeId),
    Function(TypeId, Vec<TypeId>),
    Label,
    Metadata,
    Opaque,
}

/// A number in `Module::values`, or behind them in `Function::values`.
pub type ValueId = usize;
#[derive(Clone, Debug, PartialEq)]
pub enum Constant {
    Undefined,
    Null,
    Int(i64),
    /// The bits.
    Float(u64),
    List(Vec<ValueId>),
    /// The bits of plain numbers.
    Data(Vec<u64>),
    Cast(Cast, ValueId),
    /// The base and the indices.
    Address(Vec<ValueId>),
}
#[derive(Clone, Debug)]
pub enum Value {
    Constant(TypeId, Constant),
    /// A variable in `Module::variables`.
    Variable(TypeId, usize),
    /// A function in `Module::functions`.
    Function(TypeId, usize),
    /// A parameter, or the result of an instruction.
    Local(TypeId),
}
impl Value {
    pub fn ty(&self) -> TypeId {
        let (Value::Constant(ty, _) | Value::Variable(ty, _) | Value::Function(ty, _) | Value::Local(ty)) = self;
        *ty
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cast {
    Truncate,
    ZeroExtend,
    SignExtend,
    FloatToUnsigned,
    FloatToSigned,
    UnsignedToFloat,
    SignedToFloat,
    FloatTruncate,
    FloatExtend,
    PointerToInt,
    IntToPointer,
    Bits,
    AddressSpace,
}
fn cast(n: u64) -> Result<Cast> {
    use Cast::*;
    const ALL: [Cast; 13] = [
        Truncate, ZeroExtend, SignExtend, FloatToUnsigned, FloatToSigned, UnsignedToFloat, SignedToFloat,
        FloatTruncate, FloatExtend, PointerToInt, IntToPointer, Bits, AddressSpace,
    ];
    ALL.get(n as usize).copied().ok_or_else(|| format!("unknown conversion {n} in bitcode"))
}

/// The same numbers mean another operation for floating point numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Binary {
    Add,
    Subtract,
    Multiply,
    UnsignedDivide,
    /// Also the one for floating point numbers.
    Divide,
    UnsignedRemainder,
    Remainder,
    ShiftLeft,
    ShiftRight,
    ShiftRightSigned,
    And,
    Or,
    Xor,
}

/// Blocks are numbers in `Function::blocks`.
pub type BlockId = usize;
#[derive(Clone, Debug)]
pub enum Operation {
    Binary(Binary, ValueId, ValueId),
    Cast(Cast, ValueId),
    /// The predicate has the number that LLVM gives it: from 0 for floating point numbers, from
    /// 32 for whole ones.
    Compare(u32, ValueId, ValueId),
    /// The condition comes first.
    Select(ValueId, ValueId, ValueId),
    Extract(ValueId, Vec<u32>),
    /// The vector and the index.
    ExtractElement(ValueId, ValueId),
    /// The vector, the new element and the index.
    InsertElement(ValueId, ValueId, ValueId),
    /// Two vectors, and which elements of both together make up the new one.
    Shuffle(ValueId, ValueId, ValueId),
    /// A change of a part of a structure. Shaders have hardly any of these.
    InsertValue,
    Phi(Vec<(ValueId, BlockId)>),
    /// Room for this type.
    Allocate(TypeId),
    Load(ValueId),
    /// The address and the value.
    Store(ValueId, ValueId),
    /// The base and the indices.
    Address(Vec<ValueId>),
    /// The function and the arguments.
    Call(ValueId, Vec<ValueId>),
    /// The operation, the address and the value.
    Atomic(u32, ValueId, ValueId),
    /// The address, the expected and the new value.
    Exchange(ValueId, ValueId, ValueId),
    Fence,
    Return(Option<ValueId>),
    Jump(BlockId),
    Branch(ValueId, BlockId, BlockId),
    /// The value, the default, and the cases.
    Switch(ValueId, BlockId, Vec<(ValueId, BlockId)>),
    Unreachable,
}
impl Operation {
    pub fn targets(&self) -> Option<Vec<BlockId>> {
        match self {
            Operation::Return(_) | Operation::Unreachable => Some(Vec::new()),
            Operation::Jump(to) => Some(vec![*to]),
            Operation::Branch(_, a, b) => Some(vec![*a, *b]),
            Operation::Switch(_, default, cases) => Some(std::iter::once(*default).chain(cases.iter().map(|c| c.1)).collect()),
            _ => None,
        }
    }
}
#[derive(Clone, Debug)]
pub struct Instruction {
    /// None if there is none.
    pub result: Option<ValueId>,
    pub operation: Operation,
}

#[derive(Clone)]
pub struct Variable {
    pub name: String,
    /// What it holds. The type of the value is a pointer to that.
    pub ty: TypeId,
    pub space: u32,
    pub value: Option<ValueId>,
}
#[derive(Clone, Default)]
pub struct Function {
    pub name: String,
    pub ty: TypeId,
    /// The first of its parameters.
    pub parameters: ValueId,
    /// What is numbered after the values of the module.
    pub values: Vec<Value>,
    /// Empty for functions from outside.
    pub blocks: Vec<Vec<Instruction>>,
    /// Whether it has a calculation that must be done as written. HLSL calls that `precise`.
    pub is_exact: bool,
}
#[derive(Clone, Debug)]
pub enum Metadata {
    Text(String),
    Value(ValueId),
    /// Numbers in `Module::metadata`.
    Node(Vec<Option<usize>>),
    /// Something for a debugger.
    Other,
}
#[derive(Clone, Default)]
pub struct Module {
    pub types: Vec<Type>,
    pub values: Vec<Value>,
    pub variables: Vec<Variable>,
    pub functions: Vec<Function>,
    pub metadata: Vec<Metadata>,
    pub names: BTreeMap<String, Vec<usize>>,
}

const CONSTANTS: u32 = 11;
const FUNCTION: u32 = 12;
const SYMBOLS: u32 = 14;
const METADATA: u32 = 15;
const TYPES: u32 = 17;

fn signed(v: u64) -> i64 {
    match v {
        1 => i64::MIN,
        v if v & 1 == 1 => -((v >> 1) as i64),
        v => (v >> 1) as i64,
    }
}

impl Module {
    /// Reads bitcode, which starts with BC C0 DE.
    pub fn read(data: &[u8]) -> Result<Module> {
        const MODULE: u32 = 8;
        const ENTER: u64 = 1;
        if data.get(..4) != Some(&[0x42, 0x43, 0xc0, 0xde]) {
            return Err("this is not bitcode".into());
        }
        let mut reader = Reader { bits: Bits { data, at: 32 }, shapes: HashMap::new() };
        while reader.bits.at + 32 <= data.len() * 8 {
            if reader.bits.fixed(2)? != ENTER {
                return Err("bad bitcode".into());
            }
            let block = reader.block(0)?;
            if block.id == MODULE {
                let mut module = Module::default();
                module.module(&block)?;
                return Ok(module);
            }
        }
        Err("the bitcode has no module".into())
    }
    fn ty(&self, id: u64) -> Result<TypeId> {
        if (id as usize) < self.types.len() { Ok(id as usize) } else { Err("unknown type in bitcode".into()) }
    }
    /// The number of a type that may not be in the list yet.
    fn number(&mut self, ty: Type) -> TypeId {
        self.types.iter().position(|t| *t == ty).unwrap_or_else(|| {
            self.types.push(ty);
            self.types.len() - 1
        })
    }
    fn module(&mut self, block: &Block) -> Result {
        const VERSION: u32 = 1;
        const VARIABLE: u32 = 7;
        const DECLARATION: u32 = 8;
        let mut bodies = Vec::new();
        let mut with_body = Vec::new();
        for item in &block.items {
            match item {
                Item::Record(r) if r.code == VERSION && r.get(0)? != 1 => return Err("old bitcode is not supported".into()),
                Item::Record(r) if r.code == VARIABLE => {
                    let (ty, flags) = (self.ty(r.get(0)?)?, r.get(1)?);
                    let (value, space) = if flags & 2 != 0 {
                        (ty, (flags >> 2) as u32)
                    } else {
                        match self.types[ty] {
                            Type::Pointer(to, space) => (to, space),
                            _ => return Err("a variable without an address in bitcode".into()),
                        }
                    };
                    let pointer = self.number(Type::Pointer(value, space));
                    self.values.push(Value::Variable(pointer, self.variables.len()));
                    let initial = r.get(2)?.checked_sub(1).map(|v| v as usize);
                    self.variables.push(Variable { name: String::new(), ty: value, space, value: initial });
                }
                Item::Record(r) if r.code == DECLARATION => {
                    let mut ty = self.ty(r.get(0)?)?;
                    if let Type::Pointer(to, _) = self.types[ty] {
                        ty = to;
                    }
                    if r.get(2)? == 0 {
                        with_body.push(self.functions.len());
                    }
                    self.values.push(Value::Function(ty, self.functions.len()));
                    self.functions.push(Function { ty, ..Default::default() });
                }
                Item::Block(b) => match b.id {
                    TYPES => self.read_types(b)?,
                    CONSTANTS => {
                        let new = self.constants(b)?;
                        self.values.extend(new);
                    }
                    METADATA => self.read_metadata(b)?,
                    SYMBOLS => self.symbols(b)?,
                    FUNCTION => bodies.push(b),
                    _ => {}
                },
                _ => {}
            }
        }
        // The names come last, and calls need them only later.
        for (function, body) in with_body.into_iter().zip(bodies) {
            let read = Body::new(self, function)?.read(body)?;
            let function = &mut self.functions[function];
            (function.parameters, function.values, function.blocks, function.is_exact) = read;
        }
        Ok(())
    }
    fn read_types(&mut self, block: &Block) -> Result {
        for item in &block.items {
            let Item::Record(r) = item else { continue };
            let ids = |from: usize| r.values.iter().skip(from).map(|v| *v as usize).collect::<Vec<_>>();
            let ty = match r.code {
                1 | 19 => continue, // the count, and names
                2 => Type::Void,
                3 => Type::Float(32),
                4 => Type::Float(64),
                5 => Type::Label,
                6 => Type::Opaque,
                7 => Type::Int(r.get(0)? as u32),
                8 => Type::Pointer(r.get(0)? as usize, r.get(1).unwrap_or(0) as u32),
                10 => Type::Float(16),
                11 => Type::Array(r.get(0)? as u32, r.get(1)? as usize),
                12 => Type::Vector(r.get(0)? as u32, r.get(1)? as usize),
                16 => Type::Metadata,
                18 | 20 => Type::Struct(ids(1)),
                21 => Type::Function(r.get(1)? as usize, ids(2)),
                other => return Err(format!("unknown type {other} in bitcode")),
            };
            self.types.push(ty);
        }
        // Types may be used before they are defined, so they are checked at the end.
        let count = self.types.len();
        let known = |ids: &[usize]| ids.iter().all(|i| *i < count);
        let fine = self.types.iter().all(|t| match t {
            Type::Pointer(t, _) | Type::Array(_, t) | Type::Vector(_, t) => *t < count,
            Type::Struct(all) => known(all),
            Type::Function(result, all) => *result < count && known(all),
            _ => true,
        });
        if fine { Ok(()) } else { Err("unknown type in bitcode".into()) }
    }
    fn constants(&mut self, block: &Block) -> Result<Vec<Value>> {
        let mut all = Vec::new();
        let mut ty = 0;
        for item in &block.items {
            let Item::Record(r) = item else { continue };
            let ids = |from: usize| r.values.iter().skip(from).map(|v| *v as usize).collect::<Vec<_>>();
            all.push(Value::Constant(ty, match r.code {
                1 => {
                    ty = self.ty(r.get(0)?)?;
                    continue;
                }
                2 => Constant::Null,
                3 => Constant::Undefined,
                4 => Constant::Int(signed(r.get(0)?)),
                6 => Constant::Float(r.get(0)?),
                7 => Constant::List(ids(0)),
                8 => Constant::Data(r.values.clone()),
                9 => Constant::Data(r.values.iter().copied().chain([0]).collect()),
                11 => Constant::Cast(cast(r.get(0)?)?, r.get(2)? as usize),
                12 | 20 => {
                    // With an odd length, the type that the address points to comes first.
                    let first = r.values.len() % 2;
                    Constant::Address(r.values[first..].chunks(2).map(|c| c[1] as usize).collect())
                }
                22 => Constant::Data(r.values.clone()),
                other => return Err(format!("unknown constant {other} in bitcode")),
            }));
        }
        Ok(all)
    }
    fn read_metadata(&mut self, block: &Block) -> Result {
        let mut name = None;
        for item in &block.items {
            let Item::Record(r) = item else { continue };
            self.metadata.push(match r.code {
                1 => Metadata::Text(r.text()),
                2 => Metadata::Value(r.get(1)? as usize),
                3 | 5 => Metadata::Node(r.values.iter().map(|v| (*v as usize).checked_sub(1)).collect()),
                4 => {
                    name = Some(r.text());
                    continue;
                }
                6 => continue,
                10 => {
                    let name = name.take().ok_or("a list without a name in bitcode")?;
                    self.names.insert(name, r.values.iter().map(|v| *v as usize).collect());
                    continue;
                }
                _ => Metadata::Other,
            });
        }
        Ok(())
    }
    fn symbols(&mut self, block: &Block) -> Result {
        for item in &block.items {
            let Item::Record(r) = item else { continue };
            if r.code != 1 || r.values.is_empty() {
                continue;
            }
            let name = String::from_utf8_lossy(&r.values[1..].iter().map(|v| *v as u8).collect::<Vec<_>>()).into_owned();
            match self.values.get(r.values[0] as usize) {
                Some(Value::Variable(_, i)) => self.variables[*i].name = name,
                Some(Value::Function(_, i)) => self.functions[*i].name = name,
                _ => {}
            }
        }
        Ok(())
    }

    // --- For those who use the module ---

    /// A value that the function sees.
    pub fn value<'a>(&'a self, function: &'a Function, id: ValueId) -> Result<&'a Value> {
        let local = id.checked_sub(self.values.len());
        local.map_or(self.values.get(id), |i| function.values.get(i)).ok_or_else(|| "unknown value in bitcode".into())
    }
    /// The parts of a node.
    pub fn node(&self, id: Option<usize>) -> &[Option<usize>] {
        match id.and_then(|i| self.metadata.get(i)) {
            Some(Metadata::Node(parts)) => parts,
            _ => &[],
        }
    }
    pub fn text(&self, id: Option<usize>) -> Option<&str> {
        match self.metadata.get(id?)? {
            Metadata::Text(text) => Some(text),
            _ => None,
        }
    }
    pub fn float(&self, id: Option<usize>) -> Option<f32> {
        let Metadata::Value(v) = self.metadata.get(id?)? else { return None };
        match self.values.get(*v)? {
            Value::Constant(_, Constant::Float(bits)) => Some(f32::from_bits(*bits as u32)),
            _ => None,
        }
    }
    pub fn int(&self, id: Option<usize>) -> Option<i64> {
        let Metadata::Value(v) = self.metadata.get(id?)? else { return None };
        match self.values.get(*v)? {
            Value::Constant(_, Constant::Int(n)) => Some(*n),
            Value::Constant(_, Constant::Null) => Some(0),
            _ => None,
        }
    }
}

/// Reads the code of one function.
struct Body<'a> {
    module: &'a mut Module,
    parameters: ValueId,
    values: Vec<Value>,
    blocks: Vec<Vec<Instruction>>,
    is_exact: bool,
}
/// Takes the values of a record one after the other.
struct Operands<'a> {
    record: &'a Record,
    at: usize,
}
impl Operands<'_> {
    fn next(&mut self) -> Result<u64> {
        self.at += 1;
        self.record.get(self.at - 1)
    }
    fn left(&self) -> usize {
        self.record.values.len().saturating_sub(self.at)
    }
}

impl Body<'_> {
    fn new(module: &mut Module, function: usize) -> Result<Body<'_>> {
        let Type::Function(_, parameters) = &module.types[module.functions[function].ty] else {
            return Err("a function without a type in bitcode".into());
        };
        let values = parameters.iter().map(|ty| Value::Local(*ty)).collect();
        Ok(Body { parameters: module.values.len(), values, blocks: Vec::new(), is_exact: false, module })
    }
    fn count(&self) -> usize {
        self.module.values.len() + self.values.len()
    }
    /// A value whose number counts backwards from the next one.
    fn relative(&self, v: u64) -> ValueId {
        (self.count() as u32).wrapping_sub(v as u32) as usize
    }
    fn value(&self, o: &mut Operands) -> Result<ValueId> {
        Ok(self.relative(o.next()?))
    }
    /// The type is there only for values that come later.
    fn typed(&self, o: &mut Operands) -> Result<(ValueId, TypeId)> {
        let id = self.value(o)?;
        if id >= self.count() {
            return Ok((id, self.module.ty(o.next()?)?));
        }
        let local = id.checked_sub(self.module.values.len());
        let value = local.map_or(self.module.values.get(id), |i| self.values.get(i));
        Ok((id, value.ok_or("unknown value in bitcode")?.ty()))
    }
    /// The type behind an address.
    fn behind(&self, ty: TypeId) -> Result<TypeId> {
        match self.module.types[ty] {
            Type::Pointer(to, _) => Ok(to),
            _ => Err("a number is used as an address in bitcode".into()),
        }
    }
    fn part(&self, ty: TypeId, i: u32) -> Result<TypeId> {
        match &self.module.types[ty] {
            Type::Struct(all) => all.get(i as usize).copied().ok_or_else(|| "a part that does not exist in bitcode".into()),
            Type::Array(_, t) | Type::Vector(_, t) => Ok(*t),
            _ => Err("a number has no parts".into()),
        }
    }
    fn read(mut self, block: &Block) -> Result<(ValueId, Vec<Value>, Vec<Vec<Instruction>>, bool)> {
        const DECLARE_BLOCKS: u32 = 1;
        let mut current = 0;
        for item in &block.items {
            let r = match item {
                Item::Record(r) => r,
                Item::Block(b) => {
                    if b.id == CONSTANTS {
                        let new = self.module.constants(b)?;
                        self.values.extend(new);
                    }
                    continue;
                }
            };
            match r.code {
                DECLARE_BLOCKS => {
                    let count = r.get(0)? as usize;
                    if count > 1 << 20 {
                        return Err("too much code in bitcode".into());
                    }
                    self.blocks = vec![Vec::new(); count];
                    continue;
                }
                33 | 35 => continue, // places in the source
                _ => {}
            }
            let (operation, ty) = self.operation(r)?;
            if operation.targets().is_some_and(|t| t.iter().any(|b| *b >= self.blocks.len())) {
                return Err("a jump to nowhere in bitcode".into());
            }
            let result = (self.module.types[ty] != Type::Void).then(|| self.count());
            if result.is_some() {
                self.values.push(Value::Local(ty));
            }
            let ends = operation.targets().is_some();
            self.blocks.get_mut(current).ok_or("code after the end in bitcode")?.push(Instruction { result, operation });
            current += ends as usize;
        }
        if current != self.blocks.len() || current == 0 {
            return Err("a function without an end in bitcode".into());
        }
        Ok((self.parameters, self.values, self.blocks, self.is_exact))
    }
    /// An instruction and the type of its result.
    fn operation(&mut self, r: &Record) -> Result<(Operation, TypeId)> {
        let o = &mut Operands { record: r, at: 0 };
        let void = self.module.number(Type::Void);
        let int = |bits| Type::Int(bits);
        Ok(match r.code {
            2 => {
                let (a, ty) = self.typed(o)?;
                let b = self.value(o)?;
                use Binary::*;
                const ALL: [Binary; 13] = [
                    Add, Subtract, Multiply, UnsignedDivide, Divide, UnsignedRemainder, Remainder, ShiftLeft, ShiftRight,
                    ShiftRightSigned, And, Or, Xor,
                ];
                let n = o.next()?;
                let kind = *ALL.get(n as usize).ok_or_else(|| format!("unknown calculation {n} in bitcode"))?;
                const MAY_REORDER: u64 = 1;
                let flags = if o.left() > 0 { o.next()? } else { 0 };
                self.is_exact |= matches!(self.module.types[ty], Type::Float(_)) && flags & MAY_REORDER == 0;
                (Operation::Binary(kind, a, b), ty)
            }
            3 => {
                let (a, _) = self.typed(o)?;
                let ty = self.module.ty(o.next()?)?;
                (Operation::Cast(cast(o.next()?)?, a), ty)
            }
            6 => {
                let (vector, ty) = self.typed(o)?;
                (Operation::ExtractElement(vector, self.typed(o)?.0), self.part(ty, 0)?)
            }
            7 => {
                let (vector, ty) = self.typed(o)?;
                let new = self.value(o)?;
                (Operation::InsertElement(vector, new, self.typed(o)?.0), ty)
            }
            27 => (Operation::InsertValue, self.typed(o)?.1),
            8 => {
                let (a, ty) = self.typed(o)?;
                let b = self.value(o)?;
                let (mask, mask_type) = self.typed(o)?;
                let Type::Vector(n, _) = self.module.types[mask_type] else { return Err("bad order in bitcode".into()) };
                let part = self.part(ty, 0)?;
                (Operation::Shuffle(a, b, mask), self.module.number(Type::Vector(n, part)))
            }
            9 | 28 => {
                let (a, ty) = self.typed(o)?;
                let b = self.value(o)?;
                let predicate = o.next()? as u32;
                let mut result = self.module.number(int(1));
                if let Type::Vector(n, _) = self.module.types[ty] {
                    result = self.module.number(Type::Vector(n, result));
                }
                (Operation::Compare(predicate, a, b), result)
            }
            10 => (Operation::Return(if o.left() == 0 { None } else { Some(self.typed(o)?.0) }), void),
            11 => {
                let to = o.next()? as usize;
                if o.left() == 0 {
                    (Operation::Jump(to), void)
                } else {
                    let other = o.next()? as usize;
                    (Operation::Branch(self.value(o)?, to, other), void)
                }
            }
            12 => {
                o.next()?;
                let value = self.value(o)?;
                let default = o.next()? as usize;
                let mut cases = Vec::new();
                while o.left() >= 2 {
                    cases.push((o.next()? as usize, o.next()? as usize));
                }
                (Operation::Switch(value, default, cases), void)
            }
            15 => (Operation::Unreachable, void),
            16 => {
                let ty = self.module.ty(o.next()?)?;
                let mut from = Vec::new();
                while o.left() >= 2 {
                    let id = self.count() as i64 - signed(o.next()?);
                    from.push((id as usize, o.next()? as usize));
                }
                (Operation::Phi(from), ty)
            }
            19 => {
                const EXPLICIT_TYPE: u64 = 1 << 6;
                let mut ty = self.module.ty(o.next()?)?;
                if r.get(3)? & EXPLICIT_TYPE == 0 {
                    ty = self.behind(ty)?;
                }
                (Operation::Allocate(ty), self.module.number(Type::Pointer(ty, 0)))
            }
            20 => {
                let (address, ty) = self.typed(o)?;
                (Operation::Load(address), self.behind(ty)?)
            }
            26 => {
                let (v, mut ty) = self.typed(o)?;
                let path: Vec<u32> = r.values[o.at..].iter().map(|i| *i as u32).collect();
                for i in &path {
                    ty = self.part(ty, *i)?;
                }
                (Operation::Extract(v, path), ty)
            }
            29 => {
                let (yes, ty) = self.typed(o)?;
                let no = self.value(o)?;
                (Operation::Select(self.typed(o)?.0, yes, no), ty)
            }
            34 => {
                const EXPLICIT_TYPE: u64 = 1 << 15;
                o.next()?;
                let flags = o.next()?;
                if flags & EXPLICIT_TYPE != 0 {
                    o.next()?;
                }
                let (function, ty) = self.typed(o)?;
                let Type::Function(result, parameters) = self.module.types[ty].clone() else {
                    return Err("a call of something else than a function in bitcode".into());
                };
                let arguments = parameters.iter().map(|_| self.value(o)).collect::<Result<_>>()?;
                (Operation::Call(function, arguments), result)
            }
            36 => (Operation::Fence, void),
            38 => {
                let (address, ty) = self.typed(o)?;
                let value = self.value(o)?;
                (Operation::Atomic(o.next()? as u32, address, value), self.behind(ty)?)
            }
            43 => {
                o.next()?;
                o.next()?;
                let (base, ty) = self.typed(o)?;
                let mut all = vec![base];
                let mut inner = self.behind(ty)?;
                while o.left() > 0 {
                    let (i, _) = self.typed(o)?;
                    // The first index does not go into the type.
                    if all.len() > 1 {
                        let n = match self.module.types[inner] {
                            Type::Struct(_) => self.constant(i).ok_or("a part without a number in bitcode")? as u32,
                            _ => 0,
                        };
                        inner = self.part(inner, n)?;
                    }
                    all.push(i);
                }
                let Type::Pointer(_, space) = self.module.types[ty] else { unreachable!() };
                (Operation::Address(all), self.module.number(Type::Pointer(inner, space)))
            }
            44 => {
                let (address, _) = self.typed(o)?;
                (Operation::Store(address, self.typed(o)?.0), void)
            }
            46 => {
                let (address, ty) = self.typed(o)?;
                let (expected, _) = self.typed(o)?;
                let new = self.value(o)?;
                let (value, flag) = (self.behind(ty)?, self.module.number(int(1)));
                (Operation::Exchange(address, expected, new), self.module.number(Type::Struct(vec![value, flag])))
            }
            other => return Err(format!("unknown instruction {other} in bitcode")),
        })
    }
    fn constant(&self, id: ValueId) -> Option<i64> {
        let local = id.checked_sub(self.module.values.len());
        match local.map_or(self.module.values.get(id), |i| self.values.get(i))? {
            Value::Constant(_, Constant::Int(n)) => Some(*n),
            Value::Constant(_, Constant::Null) => Some(0),
            _ => None,
        }
    }
}

/// The bitcode in the part of a container that is called DXIL.
pub fn in_part(part: &[u8]) -> Result<&[u8]> {
    let word = |at: usize| part.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    // The version and the size of the program, the name, a version, and where the bitcode is.
    let (start, len) = word(16).zip(word(20)).ok_or("the shader is too short")?;
    let start = start.checked_add(8).ok_or("the shader is too short")?;
    part.get(start..).and_then(|rest| rest.get(..len)).ok_or_else(|| "the shader is too short".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(container: &[u8]) -> Module {
        Module::read(in_part(crate::dxbc::part(container, b"DXIL").unwrap()).unwrap()).unwrap()
    }
    fn calls(module: &Module, function: &Function) -> Vec<String> {
        let name = |i: &Instruction| match &i.operation {
            Operation::Call(f, _) => match &module.values[*f] {
                Value::Function(_, f) => Some(module.functions[*f].name.clone()),
                _ => None,
            },
            _ => None,
        };
        function.blocks.iter().flatten().filter_map(name).collect()
    }

    #[test]
    fn code_and_constants() {
        let module = read(include_bytes!("../../tests/exe/dxil/cs_arithmetic.dxil"));
        let table = module.variables.iter().find(|v| v.name == "table").unwrap();
        assert_eq!(module.types[table.ty], Type::Array(8, module.types.iter().position(|t| *t == Type::Int(32)).unwrap()));
        let Value::Constant(_, Constant::Data(numbers)) = &module.values[table.value.unwrap()] else { panic!() };
        assert_eq!(numbers, &[3, 1, 4, 1, 5, 9, 2, 6]);

        let main = module.functions.iter().find(|f| f.name == "cs_arithmetic").unwrap();
        assert_eq!(main.blocks.len(), 1);
        assert!(!main.is_exact); // the compiler marked each calculation
        let calls = calls(&module, main);
        assert_eq!(calls[..3], ["dx.op.createHandle", "dx.op.createHandle", "dx.op.threadId.i32"]);
        // The factor of a 64-bit multiplication.
        let wide = main.blocks[0].iter().find_map(|i| match i.operation {
            Operation::Binary(Binary::Multiply, _, b) => Some(module.value(main, b).unwrap().clone()),
            _ => None,
        });
        assert!(matches!(wide, Some(Value::Constant(ty, Constant::Int(5_000_000_000))) if module.types[ty] == Type::Int(64)));
    }
    #[test]
    fn jumps_and_descriptions() {
        for container in [&include_bytes!("../../tests/exe/dxil/ps_loop.dxil")[..], include_bytes!("../../tests/exe/dxil/ps_loop_66.dxil")] {
            let module = read(container);
            let main = module.functions.iter().find(|f| f.name == "ps_loop").unwrap();
            // Each value from a jump names exactly the blocks that jump there.
            for (b, block) in main.blocks.iter().enumerate() {
                let mut from: Vec<_> = (0..main.blocks.len())
                    .filter(|i| main.blocks[*i].last().unwrap().operation.targets().unwrap().contains(&b))
                    .collect();
                from.sort();
                for i in block {
                    if let Operation::Phi(sources) = &i.operation {
                        let mut named: Vec<_> = sources.iter().map(|s| s.1).collect();
                        named.sort();
                        assert_eq!(named, from);
                        assert!(sources.iter().all(|s| module.value(main, s.0).is_ok()));
                    }
                }
            }
            let cases = main.blocks.iter().flatten().find_map(|i| match &i.operation {
                Operation::Switch(_, _, cases) => Some(cases.clone()),
                _ => None,
            });
            let cases: Vec<_> = cases.unwrap().iter().map(|c| module.value(main, c.0).unwrap().clone()).collect();
            assert!(matches!(cases[..], [Value::Constant(_, Constant::Int(1)), Value::Constant(_, Constant::Int(5))]));

            let kind = module.node(Some(module.names["dx.shaderModel"][0]));
            assert_eq!((module.text(kind[0]), module.int(kind[1])), (Some("ps"), Some(6)));
            let entry = module.node(Some(module.names["dx.entryPoints"][0]));
            assert_eq!(module.text(entry[1]), Some("ps_loop"));
        }
    }
    #[test]
    fn broken_code_is_refused() {
        let container = include_bytes!("../../tests/exe/dxil/cs_groups.dxil");
        let code = in_part(crate::dxbc::part(container, b"DXIL").unwrap()).unwrap();
        for i in 0..code.len() * 8 {
            let mut broken = code.to_vec();
            broken[i / 8] ^= 1 << (i % 8);
            let _ = Module::read(&broken); // must only not panic
        }
        for len in 0..code.len() {
            assert!(Module::read(&code[..len]).is_err() || len + 4 > code.len());
        }
    }
}
