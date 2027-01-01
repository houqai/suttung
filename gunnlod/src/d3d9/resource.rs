//! Textures, surfaces and buffers of Direct3D 8 and 9.
//!
//! A program writes to a copy in its own memory, and only what has changed goes to the graphics card, right before it
//! is needed. A surface is a part of a texture. Those that stand alone are a texture with a single level, too.
use super::device::Device;
use super::formats::{self, OldFormat};
use crate::com::*;
use crate::context::Region;
use crate::device::Device as Eleven;
use crate::metal::Pool;
use crate::resource::{
    bind, create, create_view, misc, usage as eleven_usage, Desc, Dimension, Resource, View, ViewKind,
};
use crate::shared::Shared;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, OnceLock};

pub const INVALID_CALL: Hresult = 0x8876_086c;
pub const NOT_AVAILABLE: Hresult = 0x8876_086a;
pub const NOT_FOUND: Hresult = 0x8876_0866;
const MORE_DATA: Hresult = 0x8876_00ea;
pub const OUT_OF_VIDEO_MEMORY: Hresult = 0x8876_017c;

pub const DEFAULT: u32 = 0;
pub const MANAGED: u32 = 1;
pub const SYSTEM_MEMORY: u32 = 2;
pub mod usage {
    pub const RENDER_TARGET: u32 = 1;
    pub const DEPTH_STENCIL: u32 = 2;
    pub const DYNAMIC: u32 = 0x200;
    pub const MAKES_MIPS: u32 = 0x400;
}
pub mod lock {
    pub const READ_ONLY: u32 = 0x10;
    pub const NO_OVERWRITE: u32 = 0x1000;
    pub const DISCARD: u32 = 0x2000;
    pub const NOT_DIRTY: u32 = 0x8000;
}
/// D3DRESOURCETYPE
pub mod kind {
    pub const SURFACE: u32 = 1;
    pub const VOLUME: u32 = 2;
    pub const TEXTURE: u32 = 3;
    pub const VOLUME_TEXTURE: u32 = 4;
    pub const CUBE_TEXTURE: u32 = 5;
    pub const VERTEX_BUFFER: u32 = 6;
    pub const INDEX_BUFFER: u32 = 7;
}

pub const RESOURCE9: Guid = guid(0x05eec05d, 0x8f7d, 0x4362, 0xb999_d1baf357c704);
const BASE_TEXTURE9: Guid = guid(0x580ca87e, 0x1d3c, 0x4d54, 0x991d_b7d3e3c298ce);
const TEXTURE9: Guid = guid(0x85c31227, 0x3de5, 0x4f00, 0x9b3a_f11ac38c18b5);
const CUBE_TEXTURE9: Guid = guid(0xfff32f81, 0xd953, 0x473a, 0x9223_93d652aba93f);
const VOLUME_TEXTURE9: Guid = guid(0x2518526c, 0xe789, 0x4111, 0xa7b9_47ef328d13e6);
pub const SURFACE9: Guid = guid(0x0cfbaf3a, 0x9ff6, 0x429a, 0x99b3_a2796af8b89b);
const VOLUME9: Guid = guid(0x24f416e6, 0x1f67, 0x4aa7, 0xb88e_d33f6f3128a1);
const VERTEX_BUFFER9: Guid = guid(0xb64bb1b5, 0xfd70, 0x4df6, 0xbf91_19d0a12455e3);
const INDEX_BUFFER9: Guid = guid(0x7c9dd65e, 0xd3f7, 0x4529, 0xacee_785830acde35);
const RESOURCE8: Guid = guid(0x1b36bb7b, 0x09b7, 0x410a, 0xb445_7d1430d7b33f);
const BASE_TEXTURE8: Guid = guid(0xb4211cfa, 0x51b9, 0x4a9f, 0xab78_db99b2bb678e);
const TEXTURE8: Guid = guid(0xe4cdd575, 0x2866, 0x4f01, 0xb12e_7eece1ec9358);
const CUBE_TEXTURE8: Guid = guid(0x3ee5b968, 0x2aca, 0x4c34, 0x8bb5_7e0c3d19b750);
const VOLUME_TEXTURE8: Guid = guid(0x4b8aaafa, 0x140f, 0x42ba, 0x9131_597eafaa2ead);
const SURFACE8: Guid = guid(0xb96eebca, 0xb326, 0x4ea5, 0x882f_2ff5bae021dd);
const VOLUME8: Guid = guid(0xbd7349f5, 0x14f1, 0x42e4, 0x9c79_972380db40c0);
const VERTEX_BUFFER8: Guid = guid(0x8aeeeac7, 0x05f9, 0x44d4, 0xb591_000b0df1cb95);
const INDEX_BUFFER8: Guid = guid(0x0e689c9a, 0x053d, 0x44a0, 0x9d92_db0e3d750f86);

// --- What all objects of a device have ---

pub trait Owned: Class {
    fn owner(&self) -> &Back<Device>;
}
macro_rules! owned {
    ($($t:ty),*) => { $(
        impl Owned for $t {
            fn owner(&self) -> &Back<Device> {
                &self.owner
            }
        }
    )* };
}
pub(super) use owned;
owned!(Texture, Surface, Buffer);

pub unsafe extern "win64" fn GetDevice<T: Owned>(this: This<T>, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    this.owner().get().give_to(out);
    S_OK
}
pub unsafe extern "win64" fn SetPrivateData<T: Class>(
    this: This<T>, id: *const Guid, data: usize, len: u32, flags: u32,
) -> Hresult {
    const IS_OBJECT: u32 = 1;
    if flags & IS_OBJECT != 0 { set_private_interface(this, id, data) } else { set_private(this, id, len, data as *const u8) }
}
pub unsafe extern "win64" fn GetPrivateData<T: Class>(
    this: This<T>, id: *const Guid, out: *mut u8, len: *mut u32,
) -> Hresult {
    match get_private(this, id, len, out) {
        S_OK => S_OK,
        _ if *len == 0 => NOT_FOUND,
        _ => MORE_DATA,
    }
}
pub unsafe extern "win64" fn FreePrivateData<T: Class>(this: This<T>, id: *const Guid) -> Hresult {
    set_private(this, id, 0, std::ptr::null())
}
/// Everything fits, so nothing depends on priorities.
unsafe extern "win64" fn SetPriority<T: Class>(_this: This<T>, _priority: u32) -> u32 {
    0
}
unsafe extern "win64" fn GetPriority<T: Class>(_this: This<T>) -> u32 {
    0
}
unsafe extern "win64" fn PreLoad<T: Class>(_this: This<T>) {}

// --- Textures ---

/// How a texture is made.
#[derive(Clone, Copy, Debug)]
pub struct TextureDesc {
    /// One from `kind`. A surface that stands alone is a SURFACE.
    pub kind: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    /// 0 stands for all.
    pub levels: u32,
    pub usage: u32,
    /// D3DFORMAT
    pub format: u32,
    pub pool: u32,
    pub samples: u32,
}
pub struct Texture {
    owner: Back<Device>,
    eleven: Ref<Eleven>,
    is_eight: bool,
    pub desc: TextureDesc,
    pub f: OldFormat,
    data: Mutex<Data>,
    /// Other devices can use it, and draw to it at any time.
    is_shared: bool,
    surfaces: OnceLock<Vec<Ref<Surface>>>,
    pub lod: AtomicU32,
}
#[derive(Default)]
struct Data {
    levels: Vec<Level>,
    resource: Option<Ref<Resource>>,
    /// For reading, by whether colours are sRGB.
    views: [Option<Ref<View>>; 2],
    /// For drawing, by level and the same.
    targets: HashMap<(u32, bool), Ref<View>>,
    /// The smaller levels have to be made from the first one.
    wants_mips: bool,
    /// The palette that the texture was converted with.
    palette: Option<Box<[[u8; 4]; 256]>>,
}
/// One level of one side.
#[derive(Default)]
struct Level {
    /// What the program sees when it locks it.
    copy: Option<Vec<u8>>,
    /// The part that the graphics card does not have yet.
    dirty: Option<Region>,
    /// The graphics card has drawn to it.
    is_outdated: bool,
}
fn join(a: Option<Region>, b: Region) -> Region {
    let Some(a) = a else { return b };
    Region {
        left: a.left.min(b.left), top: a.top.min(b.top), front: a.front.min(b.front),
        right: a.right.max(b.right), bottom: a.bottom.max(b.bottom), back: a.back.max(b.back),
    }
}
/// What a program gets when it locks a part: the address, the size of a row, and of a slice.
#[derive(Clone, Copy)]
pub struct Locked {
    pub at: usize,
    pub row: i32,
    pub slice: i32,
}

impl Class for Texture {
    fn interfaces(&self) -> &'static [Interface] {
        macro_rules! nine {
            ($name:literal, $id:ident, $($method:tt)*) => {
                interfaces!(Texture, $name; [$id, BASE_TEXTURE9, RESOURCE9] {
                    (GetDevice::<Texture>) (SetPrivateData::<Texture>) (GetPrivateData::<Texture>) (FreePrivateData::<Texture>)
                    (SetPriority::<Texture>) (GetPriority::<Texture>) (PreLoad::<Texture>) GetTextureType
                    SetLOD GetLOD GetLevelCount SetAutoGenFilterType GetAutoGenFilterType GenerateMipSubLevels $($method)*
                })
            };
        }
        macro_rules! eight {
            ($name:literal, $id:ident, $($method:tt)*) => {
                interfaces!(Texture, $name; [$id, BASE_TEXTURE8, RESOURCE8] {
                    (GetDevice::<Texture>) (SetPrivateData::<Texture>) (GetPrivateData::<Texture>) (FreePrivateData::<Texture>)
                    (SetPriority::<Texture>) (GetPriority::<Texture>) (PreLoad::<Texture>) GetTextureType
                    SetLOD GetLOD GetLevelCount $($method)*
                })
            };
        }
        match (self.is_eight, self.desc.kind) {
            (false, kind::CUBE_TEXTURE) => nine!("IDirect3DCubeTexture9", CUBE_TEXTURE9,
                GetLevelDesc GetCubeMapSurface LockCubeRect UnlockCubeRect AddDirtyCubeRect),
            (false, kind::VOLUME_TEXTURE) => nine!("IDirect3DVolumeTexture9", VOLUME_TEXTURE9,
                GetLevelDesc GetSurfaceLevel LockBox UnlockRect AddDirtyBox),
            (false, _) => nine!("IDirect3DTexture9", TEXTURE9, GetLevelDesc GetSurfaceLevel LockRect UnlockRect AddDirtyRect),
            (true, kind::CUBE_TEXTURE) => eight!("IDirect3DCubeTexture8", CUBE_TEXTURE8,
                GetLevelDesc GetCubeMapSurface LockCubeRect UnlockCubeRect AddDirtyCubeRect),
            (true, kind::VOLUME_TEXTURE) => eight!("IDirect3DVolumeTexture8", VOLUME_TEXTURE8,
                GetLevelDesc GetSurfaceLevel LockBox UnlockRect AddDirtyBox),
            (true, _) => eight!("IDirect3DTexture8", TEXTURE8, GetLevelDesc GetSurfaceLevel LockRect UnlockRect AddDirtyRect),
        }
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
impl Texture {
    pub fn new(device: &Ref<Device>, desc: TextureDesc) -> Result<Ref<Texture>, Hresult> {
        Texture::maybe_shared(device, desc, None)
    }
    /// With a handle, other devices can use the texture. If it is 0, this is a new one, and the handle is returned.
    /// Otherwise it has the contents of the one with that handle.
    pub fn maybe_shared(device: &Ref<Device>, mut desc: TextureDesc, handle: Option<&mut usize>) -> Result<Ref<Texture>, Hresult> {
        let f = formats::of(desc.format).ok_or(INVALID_CALL)?;
        let most = 32 - desc.width.max(desc.height).max(desc.depth).leading_zeros();
        if desc.width == 0 || desc.height == 0 || desc.depth == 0 || desc.levels > most {
            return Err(INVALID_CALL);
        }
        if desc.usage & usage::MAKES_MIPS != 0 {
            // Programs only see the first level, and Metal cannot make the others for all formats.
            desc.levels = if f.is_target() { 0 } else { 1 };
        }
        if desc.levels == 0 {
            desc.levels = most;
        }
        let faces = if desc.kind == kind::CUBE_TEXTURE { 6 } else { 1 };
        let levels = (0..desc.levels * faces).map(|_| Level::default()).collect();
        let texture = Ref::new(Texture {
            owner: Back::new(device), eleven: device.eleven.clone(), is_eight: device.is_eight, desc, f,
            data: Mutex::new(Data { levels, ..Data::default() }), surfaces: OnceLock::new(), lod: AtomicU32::new(0),
            is_shared: handle.is_some(),
        });
        if let Some(handle) = handle {
            texture.share(handle)?;
        }
        // Programs check right here whether there is enough memory.
        if desc.pool == DEFAULT && desc.format != formats::NULL {
            texture.data().resource(&texture).ok_or(OUT_OF_VIDEO_MEMORY)?;
        }
        let surface = |sub| Ref::new(Surface {
            owner: Back::new(device), texture: Back::new(&texture), sub, is_eight: device.is_eight,
            is_volume: desc.kind == kind::VOLUME_TEXTURE,
        });
        let _ = texture.surfaces.set((0..desc.levels * faces).map(surface).collect());
        Ok(texture)
    }
    fn share(&self, handle: &mut usize) -> Result<(), Hresult> {
        if self.desc.pool != DEFAULT {
            crate::once("Direct3D 9Ex: textures around memory of the program are not supported".into());
            return Err(INVALID_CALL);
        }
        if *handle != 0 {
            let shared = Shared::find(*handle, &self.eleven).ok_or(INVALID_CALL)?;
            let (known, wanted) = (shared.desc(), self.resource_desc());
            let pixel = |format| crate::format::format(format).map(|f| f.pixel);
            let is_same = (known.width, known.height, known.depth, known.mips, known.array, known.samples)
                == (wanted.width, wanted.height, wanted.depth, wanted.mips, wanted.array, wanted.samples)
                && pixel(known.format) == pixel(wanted.format);
            if !is_same {
                return Err(INVALID_CALL);
            }
            self.data().resource = Some(shared.open(&self.eleven));
            return Ok(());
        }
        let resource = self.data().resource(self).ok_or(OUT_OF_VIDEO_MEMORY)?;
        *handle = resource.shared.as_ref().ok_or(INVALID_CALL)?.number();
        Ok(())
    }
    /// A texture around one that exists already, such as a back buffer.
    pub fn around(device: &Ref<Device>, desc: TextureDesc, resource: Ref<Resource>) -> Result<Ref<Texture>, Hresult> {
        // It must not be made first, so it starts as one that only the program has.
        let texture = Texture::new(device, TextureDesc { pool: SYSTEM_MEMORY, ..desc })?;
        let mut data = texture.data();
        data.resource = Some(resource);
        data.levels[0].is_outdated = true;
        drop(data);
        Ok(texture)
    }
    fn data(&self) -> MutexGuard<'_, Data> {
        self.data.lock().unwrap()
    }
    pub fn surface(&self, sub: u32) -> Option<&Ref<Surface>> {
        self.surfaces.get()?.get(sub as usize)
    }
    /// The size of a level.
    pub fn size(&self, sub: u32) -> [u32; 3] {
        let level = sub % self.desc.levels;
        [self.desc.width, self.desc.height, self.desc.depth].map(|n| (n >> level).max(1))
    }
    fn whole(&self, sub: u32) -> Region {
        let [right, bottom, back] = self.size(sub);
        Region { left: 0, top: 0, front: 0, right, bottom, back }
    }
    pub fn is_target(&self) -> bool {
        self.desc.usage & (usage::RENDER_TARGET | usage::DEPTH_STENCIL) != 0
    }
    // --- The side of the program ---

    pub fn lock(&self, sub: u32, part: Option<Region>, flags: u32) -> Result<Locked, Hresult> {
        let whole = self.whole(sub);
        let mut part = part.unwrap_or(whole);
        if part.left >= part.right || part.top >= part.bottom || part.front >= part.back {
            return Err(INVALID_CALL);
        }
        let mut data = self.data();
        if sub as usize >= data.levels.len() {
            return Err(INVALID_CALL);
        }
        let row = self.f.row(whole.right);
        let slice = row * self.f.rows(whole.bottom);
        if data.levels[sub as usize].copy.is_none() {
            data.levels[sub as usize].copy = Some(vec![0; slice * whole.back as usize]);
        }
        // Of a shared one, nobody knows whether others have drawn to it. What the program has written itself comes first.
        let may_be_outdated = self.is_shared && data.levels[sub as usize].dirty.is_none();
        if (data.levels[sub as usize].is_outdated || may_be_outdated) && flags & lock::DISCARD == 0 {
            self.download(&mut data, sub);
        }
        let level = &mut data.levels[sub as usize];
        level.is_outdated = false;
        let block = self.f.block;
        let at = level.copy.as_mut().unwrap().as_mut_ptr() as usize
            + part.front as usize * slice + (part.top / block) as usize * row + (part.left / block * self.f.bytes) as usize;
        if flags & (lock::READ_ONLY | lock::NOT_DIRTY) == 0 {
            part.left = part.left / block * block;
            part.top = part.top / block * block;
            part.right = part.right.next_multiple_of(block).min(whole.right);
            part.bottom = part.bottom.next_multiple_of(block).min(whole.bottom);
            part.back = part.back.min(whole.back);
            level.dirty = Some(join(level.dirty, part));
        }
        if sub % self.desc.levels == 0 && self.desc.usage & usage::MAKES_MIPS != 0 {
            data.wants_mips = true;
        }
        Ok(Locked { at, row: row as i32, slice: slice as i32 })
    }
    pub fn unlock(&self, _sub: u32) {
        // What is on the graphics card may be shown or copied there without another look at the copy.
        if self.desc.pool == DEFAULT || self.desc.kind == kind::SURFACE && self.is_target() {
            self.ready(None);
        }
    }
    pub fn add_dirty(&self, face: u32, part: Option<Region>) {
        let first = face * self.desc.levels;
        for level in first..first + self.desc.levels {
            let whole = self.whole(level);
            let part = match part {
                Some(p) if level == first => Region { right: p.right.min(whole.right), bottom: p.bottom.min(whole.bottom), ..p },
                _ => whole,
            };
            let mut data = self.data();
            if let Some(level) = data.levels.get_mut(level as usize).filter(|l| l.copy.is_some()) {
                level.dirty = Some(join(level.dirty, part));
            }
        }
    }
    /// Gives the bytes of a level to a function, together with the size of a row and of a slice.
    pub fn read<R>(&self, sub: u32, f: impl FnOnce(&[u8], usize, usize) -> R) -> Option<R> {
        let locked = self.lock(sub, None, lock::READ_ONLY).ok()?;
        let size = locked.slice as usize * self.size(sub)[2] as usize;
        let result = f(unsafe { std::slice::from_raw_parts(locked.at as *const u8, size) }, locked.row as usize, locked.slice as usize);
        self.unlock(sub);
        Some(result)
    }
    /// Copies a part to a place in another texture, both in the memory of the program.
    pub fn copy_to(&self, sub: u32, part: Option<Region>, to: &Texture, to_sub: u32, at: [u32; 2]) -> Hresult {
        let [width, height, _] = self.size(sub);
        let [to_width, to_height, _] = to.size(to_sub);
        let part = part.unwrap_or(Region { left: 0, top: 0, front: 0, right: width, bottom: height, back: 1 });
        if self.f.bytes != to.f.bytes || self.f.block != to.f.block || self.f.is_depth() || part.right > width || part.bottom > height
            || part.left >= part.right || part.top >= part.bottom || at[0] >= to_width || at[1] >= to_height
        {
            return INVALID_CALL;
        }
        let (right, bottom) = ((at[0] + part.right - part.left).min(to_width), (at[1] + part.bottom - part.top).min(to_height));
        let target = Region { left: at[0], top: at[1], front: 0, right, bottom, back: 1 };
        let block = self.f.block as usize;
        let bytes = self.f.bytes as usize;
        let len = ((right - at[0]) as usize).div_ceil(block) * bytes;
        // Both may be the same texture, so this is a copy.
        let rows: Option<Vec<Vec<u8>>> = self.read(sub, |all, row, _| {
            let first = part.top as usize / block;
            let rows = first..first + ((bottom - at[1]) as usize).div_ceil(block);
            let start = part.left as usize / block * bytes;
            rows.map(|y| all[y * row + start..][..len].to_vec()).collect()
        });
        let (Some(rows), Ok(locked)) = (rows, to.lock(to_sub, Some(target), 0)) else { return INVALID_CALL };
        for (y, row) in rows.iter().enumerate() {
            unsafe { std::ptr::copy_nonoverlapping(row.as_ptr(), (locked.at + y * locked.row as usize) as *mut u8, len) };
        }
        to.unlock(to_sub);
        S_OK
    }
    /// Brings what the graphics card has drawn into the copy of the program.
    fn download(&self, data: &mut Data, sub: u32) {
        let Some(resource) = data.resource.clone() else { return };
        if self.f.change.is_some() {
            return crate::once(format!("reading back textures of the format {} is not supported", self.desc.format));
        }
        let _pool = Pool::new();
        let [width, height, depth] = self.size(sub);
        let is_volume = self.desc.kind == kind::VOLUME_TEXTURE;
        let desc = Desc {
            dimension: if is_volume { Dimension::D3 } else { Dimension::D2 }, width, height, depth, mips: 1, array: 1,
            format: resource.desc.format, samples: 1, quality: 0, usage: eleven_usage::STAGING, bind: 0, cpu: 0x2_0000, misc: 0,
            stride: 0,
        };
        let null = narrow::List(std::ptr::null_mut());
        let Ok(staging) = made::<Resource>(|out| unsafe { create(&self.eleven, desc, null, out) }) else { return };
        let context = self.eleven.context();
        let from = if resource.desc.samples > 1 {
            let single = Desc { usage: 0, bind: bind::RENDER_TARGET, cpu: 0, ..desc };
            let Ok(single) = made::<Resource>(|out| unsafe { create(&self.eleven, single, null, out) }) else { return };
            context.lock().resolve(&single, 0, &resource, sub);
            (single, 0)
        } else {
            (resource, sub)
        };
        context.lock().copy(&staging, 0, [0; 3], &from.0, from.1, None);
        const READ: u32 = 1;
        let mut mapped = crate::context::Mapped::default();
        if context.map(&staging, 0, READ, 0, &mut mapped) != S_OK {
            return;
        }
        let (row, rows) = (self.f.row(width), self.f.rows(height));
        let len = (width.div_ceil(self.f.block) * self.f.bytes) as usize;
        let Some(copy) = data.levels[sub as usize].copy.as_mut() else { return };
        for z in 0..depth as usize {
            for y in 0..rows {
                let from = mapped.memory as usize + z * mapped.slice as usize + y * mapped.row as usize;
                let from = unsafe { std::slice::from_raw_parts(from as *const u8, len) };
                copy[(z * rows + y) * row..][..len].copy_from_slice(from);
            }
        }
        context.unmap(&staging, 0);
    }

    // --- The side of the graphics card ---

    /// What it is for Direct3D 11.
    fn resource_desc(&self) -> Desc {
        let d = &self.desc;
        let is_cube = d.kind == kind::CUBE_TEXTURE;
        let makes_mips = d.usage & usage::MAKES_MIPS != 0 && d.levels > 1;
        const SHADER_RESOURCE: u32 = 8;
        let drawn = if self.f.is_depth() {
            bind::DEPTH_STENCIL
        } else if d.usage & usage::RENDER_TARGET != 0 || makes_mips || self.f.is_target() && d.pool == DEFAULT {
            bind::RENDER_TARGET
        } else {
            0
        };
        Desc {
            dimension: if d.kind == kind::VOLUME_TEXTURE { Dimension::D3 } else { Dimension::D2 },
            width: d.width, height: d.height, depth: d.depth, mips: d.levels, array: if is_cube { 6 } else { 1 },
            format: self.f.dxgi, samples: d.samples.max(1), quality: 0, usage: 0,
            bind: SHADER_RESOURCE | if d.kind == kind::VOLUME_TEXTURE { 0 } else { drawn }, cpu: 0,
            misc: if is_cube { misc::TEXTURE_CUBE } else { 0 } | if self.is_shared { misc::SHARED } else { 0 }, stride: 0,
        }
    }
    /// The texture with everything that the program has written.
    pub fn ready(&self, palette: Option<&[[u8; 4]; 256]>) -> Option<Ref<Resource>> {
        let mut data = self.data();
        let resource = data.resource(self)?;
        if let Some(palette) = palette.filter(|_| matches!(self.desc.format, formats::P8 | 40)) {
            if data.palette.as_deref() != Some(palette) {
                data.palette = Some(Box::new(*palette));
                for sub in 0..data.levels.len() {
                    if data.levels[sub].copy.is_some() {
                        data.levels[sub].dirty = Some(self.whole(sub as u32));
                    }
                }
            }
        }
        for sub in 0..data.levels.len() {
            let Some(part) = data.levels[sub].dirty.take() else { continue };
            let Some(copy) = &data.levels[sub].copy else { continue };
            self.upload(&resource, sub as u32, part, copy, part, sub as u32, data.palette.as_deref());
        }
        if std::mem::take(&mut data.wants_mips) && resource.desc.mips > 1 {
            if let Some(view) = data.view(self, false) {
                let _pool = Pool::new();
                self.eleven.context().lock().generate_mips(&view);
            }
        }
        Some(resource)
    }
    /// Copies a part of `from`, which has the form of the level `from_sub`, to a part with the same size.
    fn upload(
        &self, to: &Ref<Resource>, sub: u32, mut target: Region, from: &[u8], mut part: Region, from_sub: u32,
        palette: Option<&[[u8; 4]; 256]>,
    ) {
        let from_size = self.size(from_sub);
        let (row, rows) = (self.f.row(from_size[0]), self.f.rows(from_size[1]));
        let slice = row * rows;
        let context = self.eleven.context();
        let Some(change) = self.f.change else {
            let block = self.f.block;
            let start = part.front as usize * slice + (part.top / block) as usize * row
                + (part.left / block * self.f.bytes) as usize;
            if start < from.len() {
                unsafe { context.update(to, sub, Some(target), from[start..].as_ptr(), row as u32, slice as u32) };
            }
            return;
        };
        // Pixels that share a colour stay together.
        let moved = part.left % 2;
        (part.left, target.left) = (part.left - moved, target.left - moved.min(target.left));
        static GRAY: [[u8; 4]; 256] = {
            let mut all = [[255; 4]; 256];
            let mut i = 0;
            while i < 256 {
                all[i] = [i as u8, i as u8, i as u8, 255];
                i += 1;
            }
            all
        };
        let palette = palette.unwrap_or(&GRAY);
        let width = (part.right - part.left) as usize;
        let size = if change == formats::Change::A4L4 { 2 } else { 4 };
        let (new_row, height) = (width * size, (part.bottom - part.top) as usize);
        let mut texels = vec![0; new_row * height * (part.back - part.front) as usize];
        for (i, to) in texels.chunks_exact_mut(new_row).enumerate() {
            let (z, y) = (part.front as usize + i / height, part.top as usize + i % height);
            let start = z * slice + y * row + (part.left * self.f.bytes) as usize;
            change.row(&from[start.min(from.len())..], to, width, palette);
        }
        unsafe { context.update(to, sub, Some(target), texels.as_ptr(), new_row as u32, (new_row * height) as u32) };
    }
    /// Copies a part of a level that the program has in its memory to one on the graphics card.
    pub fn update_from(&self, sub: u32, corner: [u32; 3], from: &Texture, from_sub: u32, part: Option<Region>) -> Option<()> {
        let part = part.unwrap_or(from.whole(from_sub));
        let (whole, mut target) = (self.whole(sub), part);
        (target.left, target.top, target.front) = (corner[0], corner[1], corner[2]);
        target.right = (corner[0] + part.right - part.left).min(whole.right);
        target.bottom = (corner[1] + part.bottom - part.top).min(whole.bottom);
        target.back = (corner[2] + part.back - part.front).min(whole.back);
        // What the program has written to the target before comes first.
        let resource = self.ready(None)?;
        from.read(from_sub, |bytes, _, _| from.upload(&resource, sub, target, bytes, part, from_sub, None))?;
        self.was_drawn(sub);
        Some(())
    }
    /// The levels of two textures that have the same size, as pairs.
    pub fn update_all(&self, from: &Texture) -> Option<()> {
        let faces = if self.desc.kind == kind::CUBE_TEXTURE { 6 } else { 1 };
        // The source may have larger levels that the target lacks.
        let skipped = (0..from.desc.levels).find(|l| from.size(*l) == self.size(0))?;
        let count = self.desc.levels.min(from.desc.levels - skipped);
        for face in 0..faces {
            for level in 0..count {
                let (sub, from_sub) = (face * self.desc.levels + level, face * from.desc.levels + level + skipped);
                let has_copy = from.data().levels.get(from_sub as usize).is_some_and(|l| l.copy.is_some());
                if has_copy {
                    self.update_from(sub, [0; 3], from, from_sub, None)?;
                }
            }
        }
        if self.desc.usage & usage::MAKES_MIPS != 0 {
            self.data().wants_mips = true;
        }
        Some(())
    }
    /// Notes that the graphics card has written to a level.
    pub fn was_drawn(&self, sub: u32) {
        let mut data = self.data();
        if let Some(level) = data.levels.get_mut(sub as usize) {
            level.is_outdated = true;
        }
        data.wants_mips |= self.desc.usage & usage::MAKES_MIPS != 0 && sub % self.desc.levels == 0;
    }
    /// For shaders.
    pub fn view(&self, is_srgb: bool) -> Option<Ref<View>> {
        self.data().view(self, is_srgb)
    }
    /// For drawing to a level.
    pub fn target(&self, sub: u32, is_srgb: bool) -> Option<Ref<View>> {
        if self.desc.format == formats::NULL {
            return None;
        }
        self.ready(None);
        let mut data = self.data();
        if let Some(view) = data.targets.get(&(sub, is_srgb)) {
            return Some(view.clone());
        }
        let resource = data.resource(self)?;
        let (level, side) = (sub % self.desc.levels, sub / self.desc.levels);
        const FLAT: u32 = 4;
        const ARRAY: u32 = 5;
        const MULTI: u32 = 6;
        let dimension = match (resource.desc.array > 1, resource.desc.samples > 1) {
            (true, _) => ARRAY,
            (_, true) => MULTI,
            _ => FLAT,
        };
        let is_depth = self.f.is_depth();
        const D24S8: u32 = 45;
        let (kind, desc) = if is_depth {
            let format = if self.desc.format == formats::INTZ { D24S8 } else { self.f.dxgi };
            (ViewKind::DepthStencil, [format, dimension - 1, 0, level, side, 1])
        } else {
            (ViewKind::RenderTarget, [if is_srgb { self.f.srgb } else { resource.desc.format }, dimension, level, side, 1, 0])
        };
        let _pool = Pool::new();
        let address = unsafe { from_address::<Resource>(resource.address()) };
        let view = made::<View>(|out| unsafe { create_view(&self.eleven, kind, address, desc.as_ptr(), out) }).ok()?;
        data.targets.insert((sub, is_srgb), view.clone());
        Some(view)
    }
}
impl Data {
    fn resource(&mut self, t: &Texture) -> Option<Ref<Resource>> {
        if self.resource.is_none() {
            let desc = t.resource_desc();
            let _pool = Pool::new();
            let null = narrow::List(std::ptr::null_mut());
            self.resource = made(|out| unsafe { create(&t.eleven, desc, null, out) }).ok();
        }
        self.resource.clone()
    }
    fn view(&mut self, t: &Texture, is_srgb: bool) -> Option<Ref<View>> {
        if let Some(view) = &self.views[is_srgb as usize] {
            return Some(view.clone());
        }
        const ALL: u32 = u32::MAX;
        const FLAT: u32 = 4;
        const MULTI: u32 = 6;
        const VOLUME: u32 = 8;
        const CUBE: u32 = 9;
        let resource = self.resource(t)?;
        let dimension = match t.desc.kind {
            kind::CUBE_TEXTURE => CUBE,
            kind::VOLUME_TEXTURE => VOLUME,
            _ if resource.desc.samples > 1 => MULTI,
            _ => FLAT,
        };
        let format = match t.f.depth_view {
            0 if is_srgb => t.f.srgb,
            0 => t.f.dxgi,
            depth => depth,
        };
        let _pool = Pool::new();
        let desc = [format, dimension, 0, ALL, 0, 0];
        let address = unsafe { from_address::<Resource>(resource.address()) };
        let make = |out| unsafe { create_view(&t.eleven, ViewKind::ShaderResource, address, desc.as_ptr(), out) };
        self.views[is_srgb as usize] = made(make).ok();
        self.views[is_srgb as usize].clone()
    }
}

/// D3DLOCKED_RECT
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LockedRect {
    row: i32,
    at: usize,
}
narrow::shape!(LockedRect { row: i32, at: usize });
/// D3DLOCKED_BOX
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LockedBox {
    row: i32,
    slice: i32,
    at: usize,
}
narrow::shape!(LockedBox { row: i32, slice: i32, at: usize });
/// The corners of a RECT, which are not negative in a correct program.
pub unsafe fn region_of(rect: *const [i32; 4]) -> Option<Region> {
    let [left, top, right, bottom] = (*rect.as_ref()?).map(|n| n.max(0) as u32);
    Some(Region { left, top, front: 0, right, bottom, back: 1 })
}
unsafe fn lock_rect(t: &Texture, sub: u32, out: narrow::List<LockedRect>, rect: *const [i32; 4], flags: u32) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    match t.lock(sub, region_of(rect), flags) {
        Ok(l) => {
            out.write(LockedRect { row: l.row, at: l.at });
            S_OK
        }
        Err(e) => {
            out.write(LockedRect { row: 0, at: 0 });
            e
        }
    }
}
/// D3DBOX, which has another order than D3D11_BOX.
unsafe fn region_of_box(part: *const [u32; 6]) -> Option<Region> {
    let [left, top, right, bottom, front, back] = *part.as_ref()?;
    Some(Region { left, top, front, right, bottom, back })
}
unsafe fn lock_box(t: &Texture, sub: u32, out: narrow::List<LockedBox>, part: *const [u32; 6], flags: u32) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    match t.lock(sub, region_of_box(part), flags) {
        Ok(l) => {
            out.write(LockedBox { row: l.row, slice: l.slice, at: l.at });
            S_OK
        }
        Err(e) => e,
    }
}
impl Texture {
    /// D3DSURFACE_DESC or D3DVOLUME_DESC, which depend on the version.
    unsafe fn describe(&self, sub: u32, out: *mut u32) {
        let d = &self.desc;
        let [width, height, depth] = self.size(sub);
        let is_volume = d.kind == kind::VOLUME_TEXTURE;
        let size = (self.f.row(width) * self.f.rows(height)) as u32 * depth;
        // One sample stands for none.
        let samples = if d.samples > 1 { d.samples } else { 0 };
        let first = [d.format, if is_volume { kind::VOLUME } else { kind::SURFACE }, d.usage, d.pool];
        std::ptr::copy_nonoverlapping(first.as_ptr(), out, 4);
        let rest: &[u32] = match (self.is_eight, is_volume) {
            (false, false) => &[samples, 0, width, height],
            (true, false) => &[size, samples, width, height],
            (false, true) => &[width, height, depth],
            (true, true) => &[size, width, height, depth],
        };
        std::ptr::copy_nonoverlapping(rest.as_ptr(), out.add(4), rest.len());
    }
}
unsafe extern "win64" fn GetTextureType(this: This<Texture>) -> u32 {
    this.desc.kind
}
unsafe extern "win64" fn SetLOD(this: This<Texture>, lod: u32) -> u32 {
    if this.desc.pool != MANAGED {
        return 0;
    }
    let old = this.lod.swap(lod.min(this.desc.levels - 1), SeqCst);
    if old != lod {
        this.owner.get().textures_changed();
    }
    old
}
unsafe extern "win64" fn GetLOD(this: This<Texture>) -> u32 {
    this.lod.load(SeqCst)
}
unsafe extern "win64" fn GetLevelCount(this: This<Texture>) -> u32 {
    if this.desc.usage & usage::MAKES_MIPS != 0 { 1 } else { this.desc.levels }
}
unsafe extern "win64" fn SetAutoGenFilterType(_this: This<Texture>, _filter: u32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetAutoGenFilterType(_this: This<Texture>) -> u32 {
    const LINEAR: u32 = 2;
    LINEAR
}
unsafe extern "win64" fn GenerateMipSubLevels(this: This<Texture>) {
    this.data().wants_mips |= this.desc.usage & usage::MAKES_MIPS != 0;
}
unsafe extern "win64" fn GetLevelDesc(this: This<Texture>, level: u32, out: *mut u32) -> Hresult {
    if out.is_null() || level >= this.desc.levels {
        return INVALID_CALL;
    }
    this.describe(level, out);
    S_OK
}
unsafe extern "win64" fn GetSurfaceLevel(this: This<Texture>, level: u32, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    *out = 0;
    let Some(surface) = this.surface(level) else { return INVALID_CALL };
    surface.give_to(out);
    S_OK
}
unsafe extern "win64" fn GetCubeMapSurface(this: This<Texture>, face: u32, level: u32, out: *mut usize) -> Hresult {
    if face > 5 || level >= this.desc.levels {
        return INVALID_CALL;
    }
    GetSurfaceLevel(this, face * this.desc.levels + level, out)
}
unsafe extern "win64" fn LockRect(
    this: This<Texture>, level: u32, out: narrow::List<LockedRect>, rect: *const [i32; 4], flags: u32,
) -> Hresult {
    lock_rect(&this, level, out, rect, flags)
}
unsafe extern "win64" fn UnlockRect(this: This<Texture>, level: u32) -> Hresult {
    this.unlock(level);
    S_OK
}
unsafe extern "win64" fn LockCubeRect(
    this: This<Texture>, face: u32, level: u32, out: narrow::List<LockedRect>, rect: *const [i32; 4], flags: u32,
) -> Hresult {
    if face > 5 || level >= this.desc.levels {
        return INVALID_CALL;
    }
    lock_rect(&this, face * this.desc.levels + level, out, rect, flags)
}
unsafe extern "win64" fn UnlockCubeRect(this: This<Texture>, face: u32, level: u32) -> Hresult {
    this.unlock(face * this.desc.levels + level);
    S_OK
}
unsafe extern "win64" fn LockBox(
    this: This<Texture>, level: u32, out: narrow::List<LockedBox>, part: *const [u32; 6], flags: u32,
) -> Hresult {
    lock_box(&this, level, out, part, flags)
}
unsafe extern "win64" fn AddDirtyRect(this: This<Texture>, rect: *const [i32; 4]) -> Hresult {
    this.add_dirty(0, region_of(rect));
    S_OK
}
unsafe extern "win64" fn AddDirtyCubeRect(this: This<Texture>, face: u32, rect: *const [i32; 4]) -> Hresult {
    this.add_dirty(face, region_of(rect));
    S_OK
}
unsafe extern "win64" fn AddDirtyBox(this: This<Texture>, part: *const [u32; 6]) -> Hresult {
    this.add_dirty(0, region_of_box(part));
    S_OK
}

// --- Surfaces ---

/// A level of a texture, or of one of its sides.
pub struct Surface {
    owner: Back<Device>,
    texture: Back<Texture>,
    pub sub: u32,
    is_eight: bool,
    is_volume: bool,
}
impl Class for Surface {
    fn interfaces(&self) -> &'static [Interface] {
        match (self.is_eight, self.is_volume) {
            (false, false) => interfaces!(Surface, "IDirect3DSurface9"; [SURFACE9, RESOURCE9] {
                (GetDevice::<Surface>) (SetPrivateData::<Surface>) (GetPrivateData::<Surface>) (FreePrivateData::<Surface>)
                (SetPriority::<Surface>) (GetPriority::<Surface>) (PreLoad::<Surface>) GetSurfaceType
                GetContainer GetSurfaceDesc LockSurface UnlockSurface GetDC ReleaseDC
            }),
            (true, false) => interfaces!(Surface, "IDirect3DSurface8"; [SURFACE8] {
                (GetDevice::<Surface>) (SetPrivateData::<Surface>) (GetPrivateData::<Surface>) (FreePrivateData::<Surface>)
                GetContainer GetSurfaceDesc LockSurface UnlockSurface
            }),
            (false, true) => interfaces!(Surface, "IDirect3DVolume9"; [VOLUME9] {
                (GetDevice::<Surface>) (SetPrivateData::<Surface>) (GetPrivateData::<Surface>) (FreePrivateData::<Surface>)
                GetContainer GetSurfaceDesc LockVolume UnlockSurface
            }),
            (true, true) => interfaces!(Surface, "IDirect3DVolume8"; [VOLUME8] {
                (GetDevice::<Surface>) (SetPrivateData::<Surface>) (GetPrivateData::<Surface>) (FreePrivateData::<Surface>)
                GetContainer GetSurfaceDesc LockVolume UnlockSurface
            }),
        }
    }
    fn used(&self, yes: bool) {
        // The device goes last.
        if yes {
            self.owner.used(true);
        }
        self.texture.used(yes);
        if !yes {
            self.owner.used(false);
        }
    }
}
impl Surface {
    pub fn texture(&self) -> Ref<Texture> {
        self.texture.get()
    }
}
unsafe extern "win64" fn GetSurfaceType(_this: This<Surface>) -> u32 {
    kind::SURFACE
}
unsafe extern "win64" fn GetContainer(this: This<Surface>, id: *const Guid, out: *mut usize) -> Hresult {
    let texture = this.texture();
    if texture.desc.kind == kind::SURFACE {
        return query(from_address::<Device>(this.owner.get().address()), id, out);
    }
    query(from_address::<Texture>(texture.address()), id, out)
}
unsafe extern "win64" fn GetSurfaceDesc(this: This<Surface>, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    this.texture().describe(this.sub, out);
    S_OK
}
unsafe extern "win64" fn LockSurface(
    this: This<Surface>, out: narrow::List<LockedRect>, rect: *const [i32; 4], flags: u32,
) -> Hresult {
    lock_rect(&this.texture(), this.sub, out, rect, flags)
}
unsafe extern "win64" fn LockVolume(
    this: This<Surface>, out: narrow::List<LockedBox>, part: *const [u32; 6], flags: u32,
) -> Hresult {
    lock_box(&this.texture(), this.sub, out, part, flags)
}
unsafe extern "win64" fn UnlockSurface(this: This<Surface>) -> Hresult {
    this.texture().unlock(this.sub);
    S_OK
}
/// A device context of GDI that draws to the pixels of the surface.
unsafe extern "win64" fn GetDC(this: This<Surface>, out: *mut usize) -> Hresult {
    let texture = this.texture();
    let bits = match texture.desc.format {
        formats::R8G8B8 => 24,
        formats::A8R8G8B8 | formats::X8R8G8B8 => 32,
        formats::R5G6B5 | formats::X1R5G5B5 | formats::A1R5G5B5 => 16,
        _ => return INVALID_CALL,
    };
    let locked = match texture.lock(this.sub, None, 0) {
        Ok(locked) => locked,
        Err(e) => return e,
    };
    let [width, height, _] = texture.size(this.sub);
    let is_565 = texture.desc.format == formats::R5G6B5;
    let pixels = std::slice::from_raw_parts(locked.at as *const u8, locked.slice as usize);
    *out = (crate::HOST.get().unwrap().new_dc)(pixels, width, height, bits, is_565);
    if *out == 0 { INVALID_CALL } else { S_OK }
}
unsafe extern "win64" fn ReleaseDC(this: This<Surface>, dc: usize) -> Hresult {
    let texture = this.texture();
    match texture.lock(this.sub, None, 0) {
        Ok(locked) => {
            let pixels = std::slice::from_raw_parts_mut(locked.at as *mut u8, locked.slice as usize);
            (crate::HOST.get().unwrap().end_dc)(dc, pixels);
            texture.unlock(this.sub);
            S_OK
        }
        Err(e) => e,
    }
}

// --- Buffers ---

pub struct Buffer {
    owner: Back<Device>,
    eleven: Ref<Eleven>,
    is_eight: bool,
    pub is_index: bool,
    pub size: u32,
    usage: u32,
    /// The format of indices, or the FVF of vertices.
    pub format: u32,
    pool: u32,
    pub resource: Ref<Resource>,
    /// The copy for programs that do not promise to overwrite all of it, with the part that has changed.
    copy: Mutex<(Vec<u8>, Option<(u32, u32)>)>,
}
impl Class for Buffer {
    fn interfaces(&self) -> &'static [Interface] {
        macro_rules! buffer {
            ($name:literal, $($id:ident),*) => {
                interfaces!(Buffer, $name; [$($id),*] {
                    (GetDevice::<Buffer>) (SetPrivateData::<Buffer>) (GetPrivateData::<Buffer>) (FreePrivateData::<Buffer>)
                    (SetPriority::<Buffer>) (GetPriority::<Buffer>) (PreLoad::<Buffer>) GetBufferType
                    Lock Unlock GetBufferDesc
                })
            };
        }
        match (self.is_eight, self.is_index) {
            (false, false) => buffer!("IDirect3DVertexBuffer9", VERTEX_BUFFER9, RESOURCE9),
            (false, true) => buffer!("IDirect3DIndexBuffer9", INDEX_BUFFER9, RESOURCE9),
            (true, false) => buffer!("IDirect3DVertexBuffer8", VERTEX_BUFFER8, RESOURCE8),
            (true, true) => buffer!("IDirect3DIndexBuffer8", INDEX_BUFFER8, RESOURCE8),
        }
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
/// A buffer of Direct3D 11.
pub fn new_buffer(eleven: &Ref<Eleven>, size: u32) -> Result<Ref<Resource>, Hresult> {
    let desc = Desc {
        dimension: Dimension::Buffer, width: size, height: 1, depth: 1, mips: 1, array: 1, format: 0, samples: 1, quality: 0,
        usage: eleven_usage::DYNAMIC, bind: 1 | 2 | 4, cpu: 0x1_0000, misc: 0, stride: 0,
    };
    made(|out| unsafe { create(eleven, desc, narrow::List(std::ptr::null_mut()), out) })
}
impl Buffer {
    pub fn new(
        device: &Ref<Device>, is_index: bool, size: u32, usage: u32, format: u32, pool: u32,
    ) -> Result<Ref<Buffer>, Hresult> {
        if size == 0 {
            return Err(INVALID_CALL);
        }
        let resource = new_buffer(&device.eleven, size.next_multiple_of(4)).map_err(|_| OUT_OF_VIDEO_MEMORY)?;
        Ok(Ref::new(Buffer {
            owner: Back::new(device), eleven: device.eleven.clone(), is_eight: device.is_eight, is_index, size, usage, format,
            pool, resource, copy: Mutex::default(),
        }))
    }
    fn is_dynamic(&self) -> bool {
        self.usage & usage::DYNAMIC != 0
    }
    pub fn lock(&self, offset: u32, size: u32, flags: u32) -> Result<usize, Hresult> {
        if offset >= self.size {
            return Err(INVALID_CALL);
        }
        let end = if size == 0 { self.size } else { offset.saturating_add(size).min(self.size) };
        if self.is_dynamic() {
            const WRITE: u32 = 2;
            const WRITE_DISCARD: u32 = 4;
            const WRITE_NO_OVERWRITE: u32 = 5;
            const READ: u32 = 1;
            let how = match flags {
                f if f & lock::NO_OVERWRITE != 0 => WRITE_NO_OVERWRITE,
                f if f & lock::DISCARD != 0 => WRITE_DISCARD,
                f if f & lock::READ_ONLY != 0 => READ,
                _ => WRITE,
            };
            let mut mapped = crate::context::Mapped::default();
            return match self.eleven.context().map(&self.resource, 0, how, 0, &mut mapped) {
                S_OK => Ok(mapped.memory as usize + offset as usize),
                e => Err(e),
            };
        }
        let mut copy = self.copy.lock().unwrap();
        if copy.0.is_empty() {
            copy.0 = vec![0; self.size.next_multiple_of(4) as usize];
        }
        if flags & lock::READ_ONLY == 0 {
            let (start, last) = copy.1.unwrap_or((offset, end));
            copy.1 = Some((start.min(offset), last.max(end)));
        }
        Ok(copy.0.as_mut_ptr() as usize + offset as usize)
    }
    pub fn unlock(&self) {
        let mut copy = self.copy.lock().unwrap();
        let Some((start, end)) = copy.1.take() else { return };
        /// Replacing all of a small buffer is cheaper than to interrupt drawing for a part of it.
        const SMALL: u32 = 64 << 10;
        let all = self.resource.desc.width;
        let (start, end) = if self.size <= SMALL { (0, all) } else { (start & !3, end.next_multiple_of(4)) };
        let region = Region { left: start, top: 0, front: 0, right: end, bottom: 1, back: 1 };
        let bytes = &copy.0[start as usize..];
        unsafe { self.eleven.context().update(&self.resource, 0, Some(region), bytes.as_ptr(), 0, 0) };
    }
    /// What is in the buffer, for the processor.
    pub fn bytes<R>(&self, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
        let copy = self.copy.lock().unwrap();
        if !copy.0.is_empty() {
            return Some(f(&copy.0));
        }
        let memory = self.resource.memory()?;
        Some(f(unsafe { std::slice::from_raw_parts(memory.contents(), self.size as usize) }))
    }
}
unsafe extern "win64" fn GetBufferType(this: This<Buffer>) -> u32 {
    if this.is_index { kind::INDEX_BUFFER } else { kind::VERTEX_BUFFER }
}
unsafe extern "win64" fn Lock(this: This<Buffer>, offset: u32, size: u32, out: *mut usize, flags: u32) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    match this.lock(offset, size, flags) {
        Ok(at) => {
            *out = at;
            S_OK
        }
        Err(e) => e,
    }
}
unsafe extern "win64" fn Unlock(this: This<Buffer>) -> Hresult {
    this.unlock();
    S_OK
}
unsafe extern "win64" fn GetBufferDesc(this: This<Buffer>, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    let kind = GetBufferType(this);
    let all = [if this.is_index { this.format } else { formats::VERTEX_DATA }, kind, this.usage, this.pool, this.size, this.format];
    std::ptr::copy_nonoverlapping(all.as_ptr(), out, if this.is_index { 5 } else { 6 });
    S_OK
}
