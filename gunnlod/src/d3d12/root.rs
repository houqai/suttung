//! Root signatures: which arguments a program passes, and what registers of shaders they are for.
use super::*;
use crate::dxbc;
use crate::dxil::{Class as Chosen, Found, How};
use crate::metal::{Id, Obj};
use crate::state::SamplerDesc;
use std::sync::OnceLock;

const ID3D12_ROOT_SIGNATURE: Guid = guid(0xc54a6b66, 0x72df, 0x4ee8, 0x8be5_a946a1429214);

/// The kinds of registers, numbered like D3D12_DESCRIPTOR_RANGE_TYPE.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Register {
    Resource,
    Access,
    Constants,
    Sampler,
}
impl Register {
    fn from_number(n: u32) -> Option<Register> {
        [Register::Resource, Register::Access, Register::Constants, Register::Sampler].get(n as usize).copied()
    }
}
#[derive(Clone, Debug, PartialEq)]
struct Range {
    kind: Register,
    count: u32,
    register: u32,
    space: u32,
    flags: u32,
    /// Where it starts in the table, or `APPEND`.
    offset: u32,
}
const APPEND: u32 = u32::MAX;
#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Table(Vec<Range>),
    /// Numbers that the program passes directly.
    Numbers { register: u32, space: u32, count: u32 },
    /// The address of a buffer.
    Address { kind: Register, register: u32, space: u32, flags: u32 },
}
#[derive(Clone, Debug, PartialEq)]
struct Parameter {
    kind: Kind,
    /// D3D12_SHADER_VISIBILITY
    visibility: u32,
}
/// D3D12_STATIC_SAMPLER_DESC
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct StaticSampler {
    filter: u32,
    address: [u32; 3],
    bias: f32,
    anisotropy: u32,
    compare: u32,
    border: u32,
    min_lod: f32,
    max_lod: f32,
    register: u32,
    space: u32,
    visibility: u32,
}
impl StaticSampler {
    fn desc(&self) -> SamplerDesc {
        let border = match self.border {
            0 | 3 => [0.0; 4],
            1 | 4 => [0.0, 0.0, 0.0, 1.0],
            _ => [1.0; 4],
        };
        SamplerDesc {
            filter: self.filter, address: self.address, bias: self.bias, anisotropy: self.anisotropy, compare: self.compare,
            border, min_lod: self.min_lod, max_lod: self.max_lod,
        }
    }
}
const SAMPLER_WORDS: usize = size_of::<StaticSampler>() / 4;
/// Everything that a root signature says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    parameters: Vec<Parameter>,
    samplers: Vec<StaticSampler>,
    flags: u32,
}

/// Where a shader finds something.
#[derive(Clone)]
pub enum Source {
    /// The number of a parameter, and the place in its table.
    Table(u32, u32),
    Numbers(u32),
    Address(u32),
    Sampler(Obj),
}
pub const ALL: u32 = 0;
pub const VERTEX: u32 = 1;
pub const HULL: u32 = 2;
pub const DOMAIN: u32 = 3;
pub const GEOMETRY: u32 = 4;
pub const PIXEL: u32 = 5;
pub const AMPLIFICATION: u32 = 6;
pub const MESH: u32 = 7;

impl Layout {
    /// `visibility` is that of the stage, or ALL for compute shaders.
    pub fn source(&self, device: &Device, visibility: u32, kind: Register, register: u32, space: u32) -> Option<Source> {
        self.argument(visibility, kind, register, space).or_else(|| {
            let i = self.static_sampler(visibility, kind, register, space)?;
            device.sampler(&self.samplers[i].desc()).map(Source::Sampler)
        })
    }
    fn static_sampler(&self, visibility: u32, kind: Register, register: u32, space: u32) -> Option<usize> {
        let sees = |v: u32| v == ALL || visibility == ALL || v == visibility;
        let is_it = |s: &StaticSampler| kind == Register::Sampler && (s.register, s.space) == (register, space) && sees(s.visibility);
        self.samplers.iter().position(is_it)
    }
    /// Where a register is among the arguments.
    fn argument(&self, visibility: u32, kind: Register, register: u32, space: u32) -> Option<Source> {
        let sees = |v: u32| v == ALL || visibility == ALL || v == visibility;
        for (i, p) in self.parameters.iter().enumerate().filter(|(_, p)| sees(p.visibility)) {
            let i = i as u32;
            match &p.kind {
                Kind::Numbers { register: r, space: s, .. } if (kind, register, space) == (Register::Constants, *r, *s) => {
                    return Some(Source::Numbers(i));
                }
                Kind::Address { kind: k, register: r, space: s, .. } if (kind, register, space) == (*k, *r, *s) => {
                    return Some(Source::Address(i));
                }
                Kind::Table(ranges) => {
                    let mut next = 0;
                    for r in ranges {
                        let start = if r.offset == APPEND { next } else { r.offset };
                        next = start.saturating_add(r.count);
                        let inside = register.checked_sub(r.register).filter(|n| *n < r.count);
                        if let (Some(n), true) = (inside, r.kind == kind && r.space == space) {
                            return Some(Source::Table(i, start + n));
                        }
                    }
                }
                _ => {}
            }
        }
        None
    }

    // --- For ray tracing, where shaders read all arguments from memory ---

    /// Where each argument is if they follow each other as in a shader table, and the size of
    /// all. The MTLResourceIDs of the static samplers come behind them.
    pub fn offsets(&self) -> (Vec<u32>, u32) {
        let mut next = 0u32;
        let offsets = self.parameters.iter().map(|p| {
            let (size, alignment) = match p.kind {
                Kind::Numbers { count, .. } => (count * 4, 4),
                _ => (8, 8),
            };
            let at = next.next_multiple_of(alignment);
            next = at + size;
            at
        }).collect();
        (offsets, next.next_multiple_of(8))
    }
    pub fn found(&self, class: Chosen, register: u32, space: u32, is_local: bool) -> Option<Found> {
        let kind = match class {
            Chosen::Resource => Register::Resource,
            Chosen::Access => Register::Access,
            Chosen::Constants => Register::Constants,
            Chosen::Sampler => Register::Sampler,
        };
        let (offsets, end) = self.offsets();
        let (offset, how) = match self.argument(ALL, kind, register, space) {
            Some(Source::Table(i, n)) => (offsets[i as usize], How::Table(n)),
            Some(Source::Numbers(i)) => (offsets[i as usize], How::Numbers),
            Some(Source::Address(i)) => (offsets[i as usize], How::Address),
            // Shader tables have no room for samplers.
            _ if is_local => return None,
            _ => (end + self.static_sampler(ALL, kind, register, space)? as u32 * 8, How::Sampler),
        };
        Some(Found { is_local, offset, how })
    }
    pub fn parameters(&self) -> usize {
        self.parameters.len()
    }
    /// How many static samplers the root signature has.
    pub fn sampler_count(&self) -> usize {
        self.samplers.len()
    }
    /// How many 32-bit values a parameter takes directly, if that is what it is.
    pub fn constants(&self, parameter: u32) -> Option<u32> {
        match &self.parameters.get(parameter as usize)?.kind {
            Kind::Numbers { count, .. } => Some(*count),
            _ => None,
        }
    }
    /// Whether a parameter is the address of a buffer of this kind.
    pub fn is_address(&self, parameter: u32, kind: Register) -> bool {
        matches!(
            self.parameters.get(parameter as usize).map(|p| &p.kind),
            Some(Kind::Address { kind: own, .. }) if *own == kind
        )
    }
    /// Whether a parameter is a descriptor table.
    pub fn is_table(&self, parameter: u32) -> bool {
        matches!(self.parameters.get(parameter as usize).map(|p| &p.kind), Some(Kind::Table(_)))
    }
    /// The number of a static sampler of this kind, if there is one.
    pub fn static_sampler_index(&self, class: Chosen, register: u32, space: u32) -> Option<usize> {
        (class == Chosen::Sampler).then(|| self.static_sampler(ALL, Register::Sampler, register, space)).flatten()
    }

    // --- The form with bytes, which starts with a header and has offsets from its start ---

    pub(super) fn write(&self, version: u32) -> Vec<u8> {
        const HEADER: usize = 6;
        const PARAMETER: usize = 3;
        let is_new = version >= 2;
        let mut words = vec![0; HEADER + self.parameters.len() * PARAMETER];
        for (i, p) in self.parameters.iter().enumerate() {
            let at = words.len() as u32 * 4;
            let kind = match &p.kind {
                Kind::Table(ranges) => {
                    words.extend([ranges.len() as u32, at + 8]);
                    for r in ranges {
                        words.extend([r.kind as u32, r.count, r.register, r.space]);
                        words.extend(is_new.then_some(r.flags));
                        words.push(r.offset);
                    }
                    0
                }
                Kind::Numbers { register, space, count } => {
                    words.extend([*register, *space, *count]);
                    1
                }
                Kind::Address { kind, register, space, flags } => {
                    words.extend([*register, *space]);
                    words.extend(is_new.then_some(*flags));
                    match kind {
                        Register::Constants => 2,
                        Register::Resource => 3,
                        _ => 4,
                    }
                }
            };
            words[HEADER + i * PARAMETER..][..PARAMETER].copy_from_slice(&[kind, p.visibility, at]);
        }
        let samplers = words.len() as u32 * 4;
        for s in &self.samplers {
            words.extend(unsafe { std::mem::transmute::<StaticSampler, [u32; SAMPLER_WORDS]>(*s) });
        }
        words[..HEADER].copy_from_slice(&[
            version, self.parameters.len() as u32, HEADER as u32 * 4, self.samplers.len() as u32, samplers, self.flags,
        ]);

        let body: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        const START: u32 = 36;
        let mut out = b"DXBC".to_vec();
        out.extend([0; 16]);
        for n in [1, START + 8 + body.len() as u32, 1, START] {
            out.extend(n.to_le_bytes());
        }
        out.extend(b"RTS0");
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(body);
        out
    }
    /// Reads it from a container, which may be a shader.
    pub fn read(container: &[u8]) -> Option<Layout> {
        let body = dxbc::part(container, b"RTS0")?;
        Layout::read_raw(body)
    }
    /// Reads the serialized root signature itself, without its container.
    pub fn read_raw(body: &[u8]) -> Option<Layout> {
        let word = |at: usize| Some(u32::from_le_bytes(body.get(at..at.checked_add(4)?)?.try_into().unwrap()));
        let words = |at: usize, n: usize| (0..n).map(|i| word(at + i * 4)).collect::<Option<Vec<u32>>>();
        let [version, count, parameters, sampler_count, samplers, flags] = words(0, 6)?[..] else { return None };
        const MOST: u32 = 4096;
        if !(1..=2).contains(&version) || count > MOST || sampler_count > MOST {
            return None;
        }
        let is_new = version == 2;
        let parameter = |i: u32| {
            let [kind, visibility, at] = words(parameters as usize + i as usize * 12, 3)?[..] else { return None };
            let at = at as usize;
            let kind = match kind {
                0 => {
                    let (count, ranges) = (word(at)?, word(at + 4)? as usize);
                    let size = if is_new { 6 } else { 5 };
                    let range = |i: u32| {
                        let n = words(ranges + i as usize * size * 4, size)?;
                        let flags = if is_new { n[4] } else { 0 };
                        let kind = Register::from_number(n[0])?;
                        Some(Range { kind, count: n[1], register: n[2], space: n[3], flags, offset: n[size - 1] })
                    };
                    if count > MOST {
                        return None;
                    }
                    Kind::Table((0..count).map(range).collect::<Option<_>>()?)
                }
                1 => Kind::Numbers { register: word(at)?, space: word(at + 4)?, count: word(at + 8)? },
                2..=4 => Kind::Address {
                    kind: [Register::Constants, Register::Resource, Register::Access][kind as usize - 2],
                    register: word(at)?,
                    space: word(at + 4)?,
                    flags: if is_new { word(at + 8)? } else { 0 },
                },
                _ => return None,
            };
            Some(Parameter { kind, visibility })
        };
        let sampler = |i: u32| {
            let n = words(samplers as usize + i as usize * SAMPLER_WORDS * 4, SAMPLER_WORDS)?;
            let n: [u32; SAMPLER_WORDS] = n.try_into().ok()?;
            Some(unsafe { std::mem::transmute::<[u32; SAMPLER_WORDS], StaticSampler>(n) })
        };
        Some(Layout {
            parameters: (0..count).map(parameter).collect::<Option<_>>()?,
            samplers: (0..sampler_count).map(sampler).collect::<Option<_>>()?,
            flags,
        })
    }

    // --- The form with pointers ---

    unsafe fn from_desc(desc: &Desc, is_new: bool) -> Option<Layout> {
        unsafe fn all<T>(p: *const T, count: u32) -> &'static [T] {
            if p.is_null() || count == 0 { &[] } else { std::slice::from_raw_parts(p, count as usize) }
        }
        let parameter = |p: &ParameterDesc| {
            let kind = match p.kind {
                0 => {
                    let [count, _, low, high] = p.data;
                    let first = (u64::from(low) | u64::from(high) << 32) as *const u32;
                    let size = if is_new { 6 } else { 5 };
                    let range = |n: &[u32]| {
                        let flags = if is_new { n[4] } else { 0 };
                        let kind = Register::from_number(n[0])?;
                        Some(Range { kind, count: n[1], register: n[2], space: n[3], flags, offset: n[size - 1] })
                    };
                    Kind::Table(all(first, count * size as u32).chunks_exact(size).map(range).collect::<Option<_>>()?)
                }
                1 => Kind::Numbers { register: p.data[0], space: p.data[1], count: p.data[2] },
                2..=4 => Kind::Address {
                    kind: [Register::Constants, Register::Resource, Register::Access][p.kind as usize - 2],
                    register: p.data[0],
                    space: p.data[1],
                    flags: if is_new { p.data[2] } else { 0 },
                },
                _ => return None,
            };
            Some(Parameter { kind, visibility: p.visibility })
        };
        Some(Layout {
            parameters: all(desc.parameters, desc.parameter_count).iter().map(parameter).collect::<Option<_>>()?,
            samplers: all(desc.samplers, desc.sampler_count).to_vec(),
            flags: desc.flags,
        })
    }
}

/// D3D12_ROOT_PARAMETER and D3D12_ROOT_PARAMETER1, with the union as numbers.
#[repr(C, align(8))]
struct ParameterDesc {
    kind: u32,
    _pad: u32,
    data: [u32; 4],
    visibility: u32,
}
/// D3D12_ROOT_SIGNATURE_DESC
#[repr(C)]
pub struct Desc {
    parameter_count: u32,
    parameters: *const ParameterDesc,
    sampler_count: u32,
    samplers: *const StaticSampler,
    flags: u32,
}
narrow::unknown!(Desc);
/// D3D12_VERSIONED_ROOT_SIGNATURE_DESC
#[repr(C)]
pub struct VersionedDesc {
    version: u32,
    desc: Desc,
}
narrow::unknown!(VersionedDesc);

unsafe fn serialize(desc: &Desc, version: u32, out: *mut usize, error: *mut usize) -> Hresult {
    if !error.is_null() {
        *error = 0;
    }
    if out.is_null() || !(1..=2).contains(&version) {
        return E_INVALIDARG;
    }
    let Some(layout) = Layout::from_desc(desc, version == 2) else { return E_INVALIDARG };
    Ref::new(Blob(layout.write(version))).give_to(out);
    S_OK
}
pub unsafe extern "win64" fn D3D12SerializeRootSignature(
    desc: *const Desc, version: u32, out: *mut usize, error: *mut usize,
) -> Hresult {
    const VERSION_1_0: u32 = 1;
    if desc.is_null() || version != VERSION_1_0 {
        return E_INVALIDARG;
    }
    serialize(&*desc, version, out, error)
}
pub unsafe extern "win64" fn D3D12SerializeVersionedRootSignature(
    desc: *const VersionedDesc, out: *mut usize, error: *mut usize,
) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    serialize(&(*desc).desc, (*desc).version, out, error)
}

// --- The object ---

pub struct RootSignature {
    device: Back<Device>,
    pub layout: Layout,
    sampler_ids: OnceLock<Vec<u64>>,
}
impl RootSignature {
    /// The MTLResourceIDs of the static samplers. The device keeps the samplers.
    pub fn sampler_ids(&self) -> &[u64] {
        self.sampler_ids.get_or_init(|| {
            let device = self.device.get();
            let id = |s: Obj| msg!(s.0 as Id, "gpuResourceID"; u64);
            self.layout.samplers.iter().map(|s| device.sampler(&s.desc()).map_or(0, id)).collect()
        })
    }
}
impl Child for RootSignature {
    fn device(&self) -> &Back<Device> {
        &self.device
    }
}
impl Class for RootSignature {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(RootSignature, "ID3D12RootSignature"; [ID3D12_ROOT_SIGNATURE, ID3D12_DEVICE_CHILD, ID3D12_OBJECT] {
            (get_private::<RootSignature>) (set_private::<RootSignature>) (set_private_interface::<RootSignature>)
            (SetName::<RootSignature>) (GetDevice::<RootSignature>)
        })
    }
    fn used(&self, yes: bool) {
        self.track(yes, 0x241, "Root signature");
    }
}
pub fn new_root_signature(device: &Ref<Device>, container: &[u8]) -> Option<Ref<RootSignature>> {
    Some(Ref::new(RootSignature { device: Back::new(device), layout: Layout::read(container)?, sampler_ids: OnceLock::new() }))
}
/// The same for the bytes of a root signature that a library carries.
pub fn new_root_signature_raw(device: &Ref<Device>, body: &[u8]) -> Option<Ref<RootSignature>> {
    Some(Ref::new(RootSignature {
        device: Back::new(device), layout: Layout::read_raw(body)?, sampler_ids: OnceLock::new(),
    }))
}
pub unsafe extern "win64" fn CreateRootSignature(
    this: This<Device>, _nodes: u32, data: *const u8, len: usize, id: *const Guid, out: *mut usize,
) -> Hresult {
    if data.is_null() {
        return E_INVALIDARG;
    }
    match new_root_signature(&this.object(), std::slice::from_raw_parts(data, len)) {
        Some(signature) => give(signature, id, out),
        None => E_INVALIDARG,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_and_back() {
        let range = |kind, count, register, offset| Range { kind, count, register, space: 1, flags: 0, offset };
        let table = vec![range(Register::Resource, 3, 2, APPEND), range(Register::Access, 1, 0, APPEND)];
        let layout = Layout {
            parameters: vec![
                Parameter { kind: Kind::Table(table), visibility: PIXEL },
                Parameter { kind: Kind::Numbers { register: 7, space: 0, count: 4 }, visibility: ALL },
                Parameter { kind: Kind::Address { kind: Register::Access, register: 5, space: 2, flags: 0 }, visibility: ALL },
            ],
            samplers: vec![StaticSampler {
                filter: 0x15, address: [1, 2, 3], bias: 0.5, anisotropy: 1, compare: 1, border: 2, min_lod: 0.0, max_lod: 9.0,
                register: 6, space: 0, visibility: VERTEX,
            }],
            flags: 1,
        };
        for version in 1..=2 {
            let again = Layout::read(&layout.write(version)).unwrap();
            assert_eq!(format!("{again:?}"), format!("{layout:?}"));
        }
        assert!(Layout::read(&layout.write(1)[..90]).is_none());
    }
}
