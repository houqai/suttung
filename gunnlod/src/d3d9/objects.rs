//! Shaders, descriptions of vertices, and questions to the graphics card.
use super::device::Device;
use super::resource::{owned, GetDevice, Owned, INVALID_CALL};
use super::shader::{self, usage};
use crate::com::*;
use crate::format::old;
use crate::state::{new_id, query_kind, CreateQuery, Query as Eleven};

const DECLARATION9: Guid = guid(0xdd13c59c, 0x36fa, 0x4098, 0xa8fb_c7ed39dc8546);
const VERTEX_SHADER9: Guid = guid(0xefc5557e, 0x6265, 0x4613, 0x8a94_43857889eb36);
const PIXEL_SHADER9: Guid = guid(0x6d3bdbdc, 0x5b02, 0x4415, 0xb852_ce5e8bccb289);
const QUERY9: Guid = guid(0xd9771460, 0xa695, 0x4f26, 0xbbd3_27b840b541cc);

owned!(Declaration, Program, Query);

// --- What vertices contain ---

/// D3DVERTEXELEMENT9
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct VertexElement {
    pub stream: u16,
    pub offset: u16,
    pub kind: u8,
    pub method: u8,
    pub usage: u8,
    pub index: u8,
}
narrow::same!(VertexElement);
impl VertexElement {
    const END: VertexElement = VertexElement { stream: 255, offset: 0, kind: 17, method: 0, usage: 0, index: 0 };

    /// The number of DXGI, the size, and how many numbers it has. None for an element without data.
    pub fn format(&self) -> Option<(u32, u32, u8)> {
        Some(match self.kind {
            0 => (41, 4, 1),
            1 => (16, 8, 2),
            2 => (6, 12, 3),
            3 => (2, 16, 4),
            4 => (87, 4, 4), // a colour
            5 => (30, 4, 4),
            6 => (38, 4, 2),
            7 => (14, 8, 4),
            8 => (28, 4, 4),
            9 => (37, 4, 2),
            10 => (13, 8, 4),
            11 => (35, 4, 2),
            12 => (11, 8, 4),
            13 => (25, 4, 3),
            14 => (old::DEC3N, 4, 3),
            15 => (34, 4, 2),
            16 => (10, 8, 4),
            _ => return None,
        })
    }
    /// Whole numbers without and with a sign, which shaders get as others.
    pub fn is_whole(&self) -> [bool; 2] {
        [matches!(self.kind, 5 | 13), matches!(self.kind, 6 | 7)]
    }
}
pub struct Declaration {
    owner: Back<Device>,
    pub id: u64,
    pub elements: Vec<VertexElement>,
}
impl Class for Declaration {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Declaration, "IDirect3DVertexDeclaration9"; [DECLARATION9] { (GetDevice::<Declaration>) GetDeclaration })
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
impl Declaration {
    pub fn new(device: &Ref<Device>, elements: Vec<VertexElement>) -> Ref<Declaration> {
        Ref::new(Declaration { owner: Back::new(device), id: new_id(), elements })
    }
    /// Reads elements up to the one that marks the end.
    pub unsafe fn read(mut p: *const VertexElement) -> Option<Vec<VertexElement>> {
        const MOST: usize = 64;
        let mut elements = Vec::new();
        while !p.is_null() && elements.len() <= MOST {
            let e = p.read_unaligned();
            if e.stream == VertexElement::END.stream {
                return Some(elements);
            }
            elements.push(e);
            p = p.add(1);
        }
        None
    }
    pub fn find(&self, usage: u32, index: u32) -> Option<&VertexElement> {
        self.elements.iter().find(|e| (e.usage as u32, e.index as u32) == (usage, index))
    }
}
unsafe extern "win64" fn GetDeclaration(this: This<Declaration>, out: *mut VertexElement, count: *mut u32) -> Hresult {
    if count.is_null() {
        return INVALID_CALL;
    }
    *count = this.elements.len() as u32 + 1;
    if !out.is_null() {
        std::ptr::copy_nonoverlapping(this.elements.as_ptr(), out, this.elements.len());
        out.add(this.elements.len()).write(VertexElement::END);
    }
    S_OK
}

/// What a code for the contents of vertices stands for, and the size of a vertex.
pub fn elements_of(fvf: u32) -> (Vec<VertexElement>, u32) {
    const FLOAT_1: u8 = 0;
    const COLOR: u8 = 4;
    const UBYTE4: u8 = 5;
    const LAST_IS_BYTES: u32 = 0x1000;
    const LAST_IS_COLOR: u32 = 0x8000;
    let mut list = Vec::new();
    let mut offset = 0;
    let mut add = |kind: u8, usage: u32, index: u32| {
        let e = VertexElement { stream: 0, offset, kind, method: 0, usage: usage as u8, index: index as u8 };
        offset += e.format().map_or(0, |f| f.1) as u16;
        list.push(e);
    };
    let floats = |n: u32| FLOAT_1 + n as u8 - 1;
    match fvf & 0x400e {
        0 => {}
        4 => add(floats(4), usage::POSITION_T, 0),
        0x4002 => add(floats(4), usage::POSITION, 0),
        position => {
            add(floats(3), usage::POSITION, 0);
            // The last one of the weights may be indices.
            let weights = (position & 0xe) / 2;
            let weights = weights.saturating_sub(2);
            let has_indices = weights > 0 && (fvf & (LAST_IS_BYTES | LAST_IS_COLOR) != 0 || weights == 5);
            let weights = weights - has_indices as u32;
            if weights > 0 {
                add(floats(weights), usage::BLEND_WEIGHT, 0);
            }
            if has_indices {
                add(if fvf & LAST_IS_COLOR != 0 { COLOR } else { UBYTE4 }, usage::BLEND_INDICES, 0);
            }
        }
    }
    if fvf & 0x10 != 0 {
        add(floats(3), usage::NORMAL, 0);
    }
    if fvf & 0x20 != 0 {
        add(floats(1), usage::POINT_SIZE, 0);
    }
    for i in 0..2 {
        if fvf & 0x40 << i != 0 {
            add(COLOR, usage::COLOR, i);
        }
    }
    for i in 0..(fvf >> 8 & 15).min(8) {
        // Two numbers are the usual case.
        add(floats([2, 3, 4, 1][(fvf >> (16 + i * 2) & 3) as usize]), usage::TEXCOORD, i);
    }
    (list, offset.into())
}

// --- Shaders ---

/// A shader of the program. Its final code depends on the state when it is used.
pub struct Program {
    owner: Back<Device>,
    pub id: u64,
    pub code: shader::Program,
}
impl Class for Program {
    fn interfaces(&self) -> &'static [Interface] {
        if self.code.is_pixel {
            interfaces!(Program, "IDirect3DPixelShader9"; [PIXEL_SHADER9] { (GetDevice::<Program>) GetFunction })
        } else {
            interfaces!(Program, "IDirect3DVertexShader9"; [VERTEX_SHADER9] { (GetDevice::<Program>) GetFunction })
        }
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
impl Program {
    pub unsafe fn new(device: &Ref<Device>, code: *const u32, is_pixel: bool) -> Result<Ref<Program>, Hresult> {
        if code.is_null() {
            return Err(INVALID_CALL);
        }
        let len = shader::Program::length(code).ok_or(INVALID_CALL)?;
        let code = shader::Program::parse(std::slice::from_raw_parts(code, len)).map_err(|e| {
            crate::once(format!("a shader cannot be read: {e}"));
            INVALID_CALL
        })?;
        if code.is_pixel != is_pixel {
            return Err(INVALID_CALL);
        }
        Ok(Program::from_code(device, code))
    }
    pub fn from_code(device: &Ref<Device>, code: shader::Program) -> Ref<Program> {
        Ref::new(Program { owner: Back::new(device), id: new_id(), code })
    }
}
/// Gives the bytes of a shader, or only their number.
pub unsafe fn give_code(words: &[u32], out: *mut u32, size: *mut u32) -> Hresult {
    let len = size_of_val(words) as u32;
    if size.is_null() || !out.is_null() && *size < len {
        return INVALID_CALL;
    }
    *size = len;
    if !out.is_null() {
        std::ptr::copy_nonoverlapping(words.as_ptr(), out, words.len());
    }
    S_OK
}
unsafe extern "win64" fn GetFunction(this: This<Program>, out: *mut u32, size: *mut u32) -> Hresult {
    give_code(this.code.words(), out, size)
}

// --- Queries ---

pub struct Query {
    owner: Back<Device>,
    /// D3DQUERYTYPE
    kind: u32,
    query: Option<Ref<Eleven>>,
}
mod query {
    pub const EVENT: u32 = 8;
    pub const OCCLUSION: u32 = 9;
    pub const TIMESTAMP: u32 = 10;
    pub const TIMESTAMP_DISJOINT: u32 = 11;
    pub const TIMESTAMP_FREQUENCY: u32 = 12;
}
impl Class for Query {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Query, "IDirect3DQuery9"; [QUERY9] { (GetDevice::<Query>) GetQueryType GetDataSize Issue GetData })
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
impl Query {
    pub fn new(device: &Ref<Device>, kind: u32) -> Option<Ref<Query>> {
        let eleven = match kind {
            query::EVENT => query_kind::EVENT,
            query::OCCLUSION => query_kind::OCCLUSION,
            query::TIMESTAMP => query_kind::TIMESTAMP,
            query::TIMESTAMP_DISJOINT | query::TIMESTAMP_FREQUENCY => {
                return Some(Ref::new(Query { owner: Back::new(device), kind, query: None }));
            }
            _ => return None,
        };
        let address = device.eleven.address();
        let query = made(|out| unsafe { CreateQuery(from_address(address), &[eleven, 0], out) }).ok()?;
        Some(Ref::new(Query { owner: Back::new(device), kind, query: Some(query) }))
    }
}
unsafe extern "win64" fn GetQueryType(this: This<Query>) -> u32 {
    this.kind
}
unsafe extern "win64" fn GetDataSize(this: This<Query>) -> u32 {
    if matches!(this.kind, query::TIMESTAMP | query::TIMESTAMP_FREQUENCY) { 8 } else { 4 }
}
unsafe extern "win64" fn Issue(this: This<Query>, flags: u32) -> Hresult {
    const END: u32 = 1;
    const BEGIN: u32 = 2;
    let Some(query) = &this.query else { return S_OK };
    let device = this.owner.get();
    let context = device.eleven.context();
    if flags & BEGIN != 0 {
        context.begin_query(query);
    }
    if flags & END != 0 {
        context.end_query(query);
    }
    S_OK
}
unsafe extern "win64" fn GetData(this: This<Query>, out: *mut u8, size: u32, flags: u32) -> Hresult {
    const FLUSH: u32 = 1;
    let answer = match &this.query {
        Some(query) => match this.owner.get().eleven.context().answer(query, flags & FLUSH != 0) {
            Some(answer) => answer[0],
            None => return S_FALSE,
        },
        None if this.kind == query::TIMESTAMP_FREQUENCY => 1_000_000_000,
        None => 0,
    };
    if !out.is_null() {
        std::ptr::copy_nonoverlapping(answer.to_le_bytes().as_ptr(), out, size.min(GetDataSize(this)) as usize);
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertex_codes() {
        // A position on the screen, a colour, and a pair of coordinates
        let (list, size) = elements_of(0x004 | 0x040 | 0x100);
        assert_eq!(size, 28);
        assert_eq!(list.iter().map(|e| (e.offset, e.kind, e.usage)).collect::<Vec<_>>(), [(0, 3, 9), (16, 4, 10), (20, 1, 5)]);
        // Three weights, of which the last one is four indices, a normal, and coordinates with one and three numbers
        let (list, size) = elements_of(0x00a | 0x1000 | 0x010 | 0x200 | 3 << 16 | 1 << 18);
        assert_eq!(size, 12 + 8 + 4 + 12 + 4 + 12);
        assert_eq!(list.iter().map(|e| (e.offset, e.kind)).collect::<Vec<_>>(), [(0, 2), (12, 1), (20, 5), (24, 2), (36, 0), (40, 2)]);
    }
}
