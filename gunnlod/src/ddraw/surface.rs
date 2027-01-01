//! Surfaces: pictures in memory, with a texture on the graphics card if Direct3D needs one.
use super::object::{depth_from, surface_id, DirectDraw};
use super::pixels::{self, cut, Copy, Layer, Palette, Picture};
use super::scene::{self, Handle};
use super::small::{usual, Clipper, Colors};
use super::stage::{Order, Overlay};
use super::{
    caps, error, get, get_rect, has, put, Desc, INVALID_PARAMETERS, INVALID_RECT, NOT_FOUND, OVERLAY_SOURCE_KEY, OVERLAY_TARGET_KEY,
    SOURCE_KEY, TARGET_KEY, UNSUPPORTED,
};
use crate::com::*;
use crate::context::Region;
use crate::d3d9::blit;
use crate::d3d9::draw::Target;
use crate::d3d9::formats::{self, A8R8G8B8, P8, R5G6B5, X1R5G5B5};
use crate::d3d9::resource::{kind, lock, usage, Texture, TextureDesc, DEFAULT, MANAGED};
use crate::metal::Pool;
use crate::screen::Ramp;
use crate::{once, HOST};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard, OnceLock};

pub const SURFACE1: Guid = guid(0x6c14db81, 0xa733, 0x11ce, 0xa521_0020af0be560);
const SURFACE2: Guid = guid(0x57805885, 0x6eec, 0x11cf, 0x9441_a82303c10e27);
const SURFACE3: Guid = guid(0xda044e00, 0x69b2, 0x11d0, 0xa1d5_00aa00b8dfbb);
const SURFACE4: Guid = guid(0x0b2b8630, 0xad35, 0x11d0, 0x8ea6_00609797ea5b);
pub const SURFACE7: Guid = guid(0x06675a80, 0x3b9b, 0x11d2, 0xb92f_00609797ea5b);
const GAMMA: Guid = guid(0x69c11c3e, 0xb46b, 0x11d1, 0xad7a_00c04fc29b4e);
const TEXTURE1: Guid = guid(0x2cdcd9e0, 0x25a0, 0x11cf, 0xa31a_00aa00b93356);
pub const TEXTURE2: Guid = guid(0x93281502, 0x8cf8, 0x11d0, 0x89ab_00a0c9054129);

/// Where the pixels are that count.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Newest {
    /// In both places, or nobody has written any.
    #[default]
    Both,
    Memory,
    Texture,
}
pub struct Surface {
    pub owner: Ref<DirectDraw>,
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub caps: [u32; 4],
    /// The first level of a texture, or the front of several buffers, to which this one belongs.
    root: Option<Back<Surface>>,
    /// The number of this level in the texture.
    sub: u32,
    /// The number for Direct3D up to version 6.
    handle: AtomicU32,
    pub lod: AtomicU32,
    /// A duplicate has a key and a palette of its own, but the pixels of another surface.
    shares: Option<Ref<Surface>>,
    /// For the list of all surfaces.
    itself: OnceLock<Back<Surface>>,
    inner: Mutex<Inner>,
}
#[derive(Default)]
struct Inner {
    content: Content,
    /// Lower levels, other sides, back buffers, and what the program has attached.
    attached: Vec<Ref<Surface>>,
    palette: Option<Ref<Colors>>,
    clipper: Option<Ref<Clipper>>,
    keys: [Option<[u32; 2]>; 4],
    /// The device context of GDI that the program has at the moment.
    dc: Option<usize>,
    /// Copies of the whole texture for shaders, without a colour key and with one.
    copies: [Option<Copied>; 2],
}
/// What `Flip` exchanges between surfaces.
#[derive(Default)]
struct Content {
    own: Vec<u64>,
    /// The address, or 0 as long as nobody needs the pixels in memory.
    at: usize,
    row: usize,
    newest: Newest,
    /// Changes with the pixels.
    version: u32,
    /// What the graphics card draws to. Only the first level has it.
    target: Option<Ref<Texture>>,
    /// The palette that the colours there were made with, and its version.
    drawn_with: Option<(u32, Box<Palette>)>,
}
struct Copied {
    texture: Ref<Texture>,
    key: Option<u32>,
    palette: u32,
    /// The versions of all levels when they were copied.
    versions: Vec<Option<u32>>,
}
/// So that no two contents ever have the same version.
fn next_version() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    NEXT.fetch_add(1, SeqCst)
}

impl Class for Surface {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Surface, "IDirectDrawSurface";
            [SURFACE1, SURFACE2, SURFACE3] {
                AddAttachedSurface AddOverlayDirtyRect Blt BltBatch BltFast DeleteAttachedSurface (EnumAttachedSurfaces::<false>)
                (EnumOverlayZOrders::<false>) Flip (GetAttachedSurface::<false>) GetBltStatus (GetCaps::<false>) GetClipper GetColorKey GetDC
                GetFlipStatus GetOverlayPosition GetPalette GetPixelFormat (GetSurfaceDesc::<false>) Initialize IsLost
                (Lock::<false>) ReleaseDC Restore SetClipper SetColorKey SetOverlayPosition SetPalette Unlock UpdateOverlay
                UpdateOverlayDisplay UpdateOverlayZOrder GetDDInterface PageLock PageUnlock (SetSurfaceDesc::<false>)
            }
            [SURFACE4, SURFACE7] {
                AddAttachedSurface AddOverlayDirtyRect Blt BltBatch BltFast DeleteAttachedSurface (EnumAttachedSurfaces::<true>)
                (EnumOverlayZOrders::<true>) Flip (GetAttachedSurface::<true>) GetBltStatus (GetCaps::<true>) GetClipper GetColorKey GetDC
                GetFlipStatus GetOverlayPosition GetPalette GetPixelFormat (GetSurfaceDesc::<true>) Initialize IsLost
                (Lock::<true>) ReleaseDC Restore SetClipper SetColorKey SetOverlayPosition SetPalette Unlock UpdateOverlay
                UpdateOverlayDisplay UpdateOverlayZOrder GetDDInterface PageLock PageUnlock (SetSurfaceDesc::<true>)
                SetPrivateData GetPrivateData FreePrivateData GetUniquenessValue ChangeUniquenessValue SetPriority GetPriority
                SetLOD GetLOD
            }
            [TEXTURE1] { InitializeTexture GetHandle PaletteChanged Load UnloadTexture }
            [TEXTURE2] { GetHandle PaletteChanged Load }
            [GAMMA] { GetGammaRamp SetGammaRamp }
        )
    }
    fn used(&self, yes: bool) {
        if let Some(root) = &self.root {
            root.used(yes);
        }
        if let Some(itself) = self.itself.get() {
            self.owner.list(itself, yes);
        }
        if yes {
            return;
        }
        if self.caps[0] & caps::PRIMARY != 0 {
            self.owner.stage.remove_primary();
        }
        if let Some(itself) = self.itself.get().filter(|_| self.caps[0] & caps::OVERLAY != 0) {
            self.owner.stage.remove_overlay(&itself.get());
        }
        drop(self.owner.change_handle(self.handle.swap(0, SeqCst), None));
    }
    /// Programs get the first version of a Direct3D device from the surface that it draws to.
    unsafe fn other(this: &Ref<Surface>, id: &Guid, out: *mut usize) -> Option<Hresult> {
        scene::from_surface(this, id, out)
    }
}

// --- New surfaces ---

impl Surface {
    fn new(
        owner: &Ref<DirectDraw>, size: [u32; 2], format: u32, caps: [u32; 4], place: Option<(&Ref<Surface>, u32)>,
    ) -> Ref<Surface> {
        Surface {
            owner: owner.clone(), width: size[0], height: size[1], format, caps, root: place.map(|(root, _)| Back::new(root)),
            sub: place.map_or(0, |p| p.1), handle: AtomicU32::new(0), lod: AtomicU32::new(0), shares: None, itself: OnceLock::new(),
            inner: Mutex::default(),
        }.finish()
    }
    fn finish(self) -> Ref<Surface> {
        let new = Ref::new(self);
        _ = new.itself.set(Back::new(&new));
        new
    }
    /// Another surface with the same pixels, for `DuplicateSurface`.
    pub fn duplicate(from: &Ref<Surface>) -> Ref<Surface> {
        let (keys, palette) = {
            let inner = from.lock();
            (inner.keys, inner.palette.clone())
        };
        Surface {
            owner: from.owner.clone(), width: from.width, height: from.height, format: from.format, caps: from.caps, root: None, sub: 0,
            handle: AtomicU32::new(0), lod: AtomicU32::new(0), shares: Some(from.shares.as_ref().unwrap_or(from).clone()),
            itself: OnceLock::new(), inner: Mutex::new(Inner { keys, palette, ..Inner::default() }),
        }.finish()
    }
    pub fn create(owner: &Ref<DirectDraw>, desc: Desc) -> Result<Ref<Surface>, Hresult> {
        const PRIMARY_EXISTS: Hresult = error(564);
        const INVALID_CAPS: Hresult = error(100);
        const INVALID_FORMAT: Hresult = error(145);
        const MOST: u32 = 16384;
        let mut c = desc.caps;
        let is_primary = c[0] & caps::PRIMARY != 0;
        if desc.has & has::CAPS == 0 {
            c[0] = caps::PLAIN;
        }
        if c[0] & caps::OVERLAY != 0 && c[0] & (caps::PRIMARY | caps::DEPTH | caps::TEXTURE | caps::SYSTEM_MEMORY) != 0 {
            return Err(INVALID_CAPS);
        }
        let (screen_width, screen_height, bits) = owner.screen();
        let (mut width, mut height) = (desc.width, desc.height);
        if is_primary {
            if owner.stage.primary().is_some() {
                return Err(PRIMARY_EXISTS);
            }
            (width, height) = (screen_width, screen_height);
            c[0] |= caps::VISIBLE;
        } else if desc.has & has::WIDTH == 0 || desc.has & has::HEIGHT == 0 || !(1..=MOST).contains(&width) || !(1..=MOST).contains(&height) {
            return Err(INVALID_PARAMETERS);
        }
        let format = if c[0] & caps::DEPTH != 0 {
            depth_from(&desc).filter(|f| pixels::is_depth(*f)).ok_or(INVALID_FORMAT)?
        } else if desc.has & has::FORMAT != 0 && !is_primary {
            pixels::from_description(desc.format).ok_or(INVALID_FORMAT)?
        } else {
            pixels::screen_format(bits)
        };
        let buffers = if desc.has & has::BACK_BUFFERS != 0 { desc.back_buffers } else { 0 };
        if c[0] & caps::FLIP != 0 && (c[0] & caps::COMPLEX == 0 || buffers == 0) {
            return Err(INVALID_CAPS);
        }
        const KINDS: u32 = caps::PRIMARY | caps::TEXTURE | caps::DEPTH | caps::TARGET | caps::FLIP | caps::OVERLAY;
        if c[0] & KINDS == 0 {
            c[0] |= caps::PLAIN;
        }
        if c[0] & caps::SYSTEM_MEMORY == 0 {
            c[0] |= caps::VIDEO_MEMORY | caps::LOCAL_MEMORY;
        }
        if c[1] & caps::MANAGED != 0 {
            // Managed textures count as ones in the memory of the system.
            c[0] = c[0] & !(caps::VIDEO_MEMORY | caps::LOCAL_MEMORY) | caps::SYSTEM_MEMORY;
        }
        let is_chain = c[0] & caps::FLIP != 0;
        let front = if is_chain { caps::FRONT_BUFFER } else { 0 };
        let root = Surface::new(owner, [width, height], format, [c[0] | front, c[1], c[2], c[3]], None);
        if desc.has & has::MEMORY != 0 && desc.memory != 0 {
            let mut inner = root.lock();
            inner.content.at = desc.memory;
            inner.content.row = if desc.has & has::PITCH != 0 { desc.pitch as usize } else { pixels::row(format, width) };
            inner.content.newest = Newest::Memory;
        }
        for (i, key) in desc.keys.iter().enumerate().filter(|(i, _)| desc.has & has::KEYS << i != 0) {
            root.lock().keys[i] = Some(*key);
        }
        if is_chain {
            let back = c[0] & !(caps::PRIMARY | caps::VISIBLE);
            let mut before = root.clone();
            for i in 0..buffers {
                let first = if i == 0 { caps::BACK_BUFFER } else { 0 };
                let new = Surface::new(owner, [width, height], format, [back | first, c[1], c[2], c[3]], Some((&root, 0)));
                before.lock().attached.push(new.clone());
                before = new;
            }
        } else if c[0] & caps::TEXTURE != 0 {
            root.add_levels(&desc);
        }
        if is_primary {
            owner.stage.set_primary(root.clone());
        }
        Ok(root)
    }
}
impl Ref<Surface> {
    /// The lower levels of a texture, and the other sides of a cube.
    fn add_levels(&self, desc: &Desc) {
        let c = self.caps;
        let most = 32 - self.width.max(self.height).leading_zeros();
        let levels = match c[0] & (caps::MIPS | caps::COMPLEX) {
            n if n & caps::MIPS == 0 => 1,
            _ if desc.has & has::MIPS != 0 && desc.number > 0 => desc.number.min(most),
            n if n & caps::COMPLEX != 0 => most,
            _ => 1,
        };
        let is_cube = c[1] & caps::CUBE != 0;
        const FIRST_FACE: u32 = 0x400;
        for face in 0..if is_cube { 6 } else { 1 } {
            let mut sides = [c[1] & !caps::ALL_FACES | if is_cube { FIRST_FACE << face } else { 0 }, c[2], c[3]];
            let mut before = self.clone();
            for level in 0..levels {
                if face == 0 && level == 0 {
                    continue;
                }
                if level > 0 {
                    sides[0] |= caps::LOWER_LEVEL;
                }
                let size = [(self.width >> level).max(1), (self.height >> level).max(1)];
                let all = [c[0], sides[0], sides[1], sides[2]];
                let new = Surface::new(&self.owner, size, self.format, all, Some((self, face * levels + level)));
                before.lock().attached.push(new.clone());
                before = new;
            }
        }
    }
}
impl Surface {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }
    /// The same for the surface that has the pixels. Nobody may hold another lock of it.
    fn pixels(&self) -> MutexGuard<'_, Inner> {
        self.shares.as_ref().map_or(self, |s| s).lock()
    }
    /// The format of the texture that the graphics card draws to. It cannot draw numbers of a palette.
    fn drawn_format(&self) -> u32 {
        if self.format == P8 { formats::X8R8G8B8 } else { self.format }
    }
    pub fn attached(&self) -> Vec<Ref<Surface>> {
        self.lock().attached.clone()
    }
}
impl Ref<Surface> {
    /// All levels of the texture, in the order of Direct3D. Call this for the first one.
    fn levels(&self) -> Vec<Ref<Surface>> {
        let mut all = vec![self.clone()];
        let mut waiting = self.lock().attached.clone();
        waiting.reverse();
        while let Some(next) = waiting.pop() {
            if next.caps[0] & caps::TEXTURE != 0 && next.sub != 0 {
                waiting.extend(next.lock().attached.iter().rev().cloned());
                all.push(next);
            }
        }
        all.sort_by_key(|s| s.sub);
        all
    }
    fn root(&self) -> Ref<Surface> {
        self.root.as_ref().filter(|_| self.sub != 0).map_or(self.clone(), Back::get)
    }
}
impl Surface {
    pub fn palette(&self) -> Option<Ref<Colors>> {
        self.lock().palette.clone()
    }
    /// The colours for the numbers of its pixels. Surfaces without a palette use that of the screen.
    pub fn colors(&self) -> Palette {
        self.used_palette().map_or_else(usual, |p| p.entries())
    }
    fn used_palette(&self) -> Option<Ref<Colors>> {
        if self.format != P8 {
            return None;
        }
        self.palette().or_else(|| self.owner.stage.primary().and_then(|p| p.palette()))
    }
    pub fn clipper(&self) -> Option<Ref<Clipper>> {
        self.lock().clipper.clone()
    }
    pub fn is_depth(&self) -> bool {
        pixels::is_depth(self.format)
    }
    pub fn desc(&self) -> Desc {
        let known = self.pixels().content.row;
        let inner = self.lock();
        let is_packed = formats::of(self.format).is_some_and(|f| f.block > 1);
        let row = if known != 0 { known } else { pixels::row(self.format, self.width) };
        let pitch = if is_packed { row * pixels::rows(self.format, self.height) } else { row };
        let mut desc = Desc {
            has: has::CAPS | has::HEIGHT | has::WIDTH | has::FORMAT | if is_packed { has::LINEAR_SIZE } else { has::PITCH },
            height: self.height, width: self.width, pitch: pitch as u32, format: pixels::description(self.format), caps: self.caps,
            ..Desc::default()
        };
        for (i, key) in inner.keys.iter().enumerate() {
            if let Some(key) = key {
                desc.has |= has::KEYS << i;
                desc.keys[i] = *key;
            }
        }
        let mut count = 0;
        let wanted = if self.caps[0] & caps::MIPS != 0 { caps::MIPS } else { caps::FLIP };
        let mut next = inner.attached.iter().find(|a| a.caps[0] & wanted != 0).cloned();
        drop(inner);
        while let Some(surface) = next {
            count += 1;
            next = surface.lock().attached.iter().find(|a| a.caps[0] & wanted != 0).cloned();
        }
        if self.caps[0] & caps::MIPS != 0 {
            (desc.has, desc.number) = (desc.has | has::MIPS, count + 1);
        } else if self.caps[0] & caps::FRONT_BUFFER != 0 {
            (desc.has, desc.back_buffers) = (desc.has | has::BACK_BUFFERS, count);
        } else if self.is_depth() {
            desc.number = desc.format[3];
            desc.has |= has::DEPTH_BITS;
        }
        desc
    }
}

// --- In memory and on the graphics card ---

impl Surface {
    pub fn newest(&self) -> Newest {
        self.pixels().content.newest
    }
}
impl Ref<Surface> {
    /// The pixels in memory. Without `reads`, they will all be written, so nobody needs the old ones.
    pub fn in_memory(&self, reads: bool) -> Picture {
        let (is_outdated, at, row) = {
            let mut inner = self.pixels();
            let content = &mut inner.content;
            if content.at == 0 {
                content.row = pixels::row(self.format, self.width);
                let size = content.row * pixels::rows(self.format, self.height);
                // Some programs write a little too far.
                content.own = vec![0; size.div_ceil(8) + 8];
                content.at = content.own.as_ptr() as usize;
            }
            (content.newest == Newest::Texture, content.at, content.row)
        };
        let picture = Picture { at, row, width: self.width, height: self.height, format: self.format };
        if is_outdated {
            let target = self.root().pixels().content.target.clone();
            if let Some(target) = target.filter(|_| reads) {
                // The palette may have changed since then, but the numbers stay.
                let drawn_with = self.pixels().content.drawn_with.as_ref().map(|(_, palette)| **palette);
                let colors = (self.format == P8).then(|| drawn_with.unwrap_or_else(|| self.colors()));
                target.read(self.sub, |from, from_row, _| {
                    if let Some(colors) = &colors {
                        let near = pixels::Nearest::new(colors);
                        for (y, line) in from.chunks(from_row).take(self.height as usize).enumerate() {
                            let to = unsafe { std::slice::from_raw_parts_mut((at + y * row) as *mut u8, self.width as usize) };
                            for (to, color) in to.iter_mut().zip(line.chunks_exact(4)) {
                                *to = near.of(u32::from_le_bytes(color.try_into().unwrap()));
                            }
                        }
                        return;
                    }
                    // The graphics card has floats for 32 bits of depth, and programs expect whole numbers.
                    if self.format == pixels::D32 {
                        for (y, line) in from.chunks(from_row).take(self.height as usize).enumerate() {
                            let to = unsafe { std::slice::from_raw_parts_mut((at + y * row) as *mut u32, self.width as usize) };
                            for (to, n) in to.iter_mut().zip(line.chunks_exact(4)) {
                                *to = (f64::from(f32::from_le_bytes(n.try_into().unwrap())) * f64::from(u32::MAX)) as u32;
                            }
                        }
                        return;
                    }
                    let len = from_row.min(row);
                    for (y, line) in from.chunks(from_row).take(pixels::rows(self.format, self.height)).enumerate() {
                        unsafe { std::ptr::copy_nonoverlapping(line.as_ptr(), (at + y * row) as *mut u8, len.min(line.len())) };
                    }
                });
            }
            self.pixels().content.newest = Newest::Both;
        }
        picture
    }
    /// The program or a copy has written to the memory.
    fn written(&self, part: [i32; 4]) {
        {
            let mut inner = self.pixels();
            (inner.content.newest, inner.content.version) = (Newest::Memory, next_version());
        }
        self.changed(part);
    }
    /// The graphics card has drawn to it.
    pub fn drawn(&self, part: [i32; 4]) {
        {
            let mut inner = self.pixels();
            (inner.content.newest, inner.content.version) = (Newest::Texture, next_version());
        }
        self.changed(part);
    }
}
impl Surface {
    fn changed(&self, part: [i32; 4]) {
        if self.caps[0] & caps::PRIMARY != 0 {
            self.owner.stage.changed(part);
        } else if self.caps[0] & caps::OVERLAY != 0 {
            self.owner.stage.overlay_changed();
        }
    }
    fn whole(&self) -> [i32; 4] {
        [0, 0, self.width as i32, self.height as i32]
    }
    /// Whether the graphics card can draw to this format.
    pub fn can_be_drawn(&self) -> bool {
        formats::of(self.drawn_format()).is_some_and(|f| f.is_target() || f.is_depth())
    }
    fn texture_desc(&self, format: u32, levels: u32, usage: u32, pool: u32) -> TextureDesc {
        let kind = match self.caps {
            [_, c, ..] if c & caps::CUBE != 0 => kind::CUBE_TEXTURE,
            [c, ..] if c & caps::TEXTURE != 0 || pool == MANAGED => kind::TEXTURE,
            _ => kind::SURFACE,
        };
        TextureDesc { kind, width: self.width, height: self.height, depth: 1, levels, usage, format, pool, samples: 1 }
    }
}
impl Ref<Surface> {
    /// The texture that the graphics card draws to, with all that the program has written.
    pub fn for_drawing(&self) -> Option<Target> {
        let root = self.root();
        let known = root.pixels().content.target.clone();
        let texture = match known {
            Some(t) => t,
            None => {
                if !self.can_be_drawn() {
                    return None;
                }
                let usage = if self.is_depth() { usage::DEPTH_STENCIL } else { usage::RENDER_TARGET };
                let sides = if root.caps[1] & caps::CUBE != 0 { 6 } else { 1 };
                let desc = root.texture_desc(root.drawn_format(), root.levels().len() as u32 / sides, usage, DEFAULT);
                let new = Texture::new(&root.owner.engine()?, desc).ok()?;
                root.pixels().content.target = Some(new.clone());
                new
            }
        };
        self.follow_palette();
        self.bring_to(&texture);
        Some(Target { texture, sub: self.sub })
    }
    /// The graphics card only has colours. When the palette changes, they have to be made from the numbers again.
    fn follow_palette(&self) {
        if self.format != P8 {
            return;
        }
        let version = self.used_palette().map_or(0, |p| p.version());
        let old = self.pixels().content.drawn_with.as_ref().map(|(version, _)| *version);
        if old == Some(version) {
            return;
        }
        if old.is_some() {
            self.in_memory(true);
        }
        let palette = Box::new(self.colors());
        let mut inner = self.pixels();
        inner.content.drawn_with = Some((version, palette));
        // Without any pixels in memory there is nothing to convert.
        if inner.content.at != 0 {
            inner.content.newest = Newest::Memory;
        }
    }
    /// Takes over what is newer in memory.
    fn bring_to(&self, texture: &Ref<Texture>) {
        if self.newest() != Newest::Memory {
            return;
        }
        let from = self.in_memory(true);
        if let Ok(to) = texture.lock(self.sub, None, lock::DISCARD) {
            let len = from.row.min(to.row as usize);
            let colors = (self.format == P8).then(|| self.colors());
            for y in 0..pixels::rows(self.format, self.height) {
                let line = to.at + y * to.row as usize;
                unsafe {
                    match &colors {
                        Some(colors) => from.colors(0, y, colors, std::slice::from_raw_parts_mut(line as *mut u32, self.width as usize)),
                        None if self.format == pixels::D32 => {
                            let whole = std::slice::from_raw_parts((from.at + y * from.row) as *const u32, self.width as usize);
                            let floats = std::slice::from_raw_parts_mut(line as *mut f32, self.width as usize);
                            floats.iter_mut().zip(whole).for_each(|(to, n)| *to = (f64::from(*n) / f64::from(u32::MAX)) as f32);
                        }
                        None => std::ptr::copy_nonoverlapping((from.at + y * from.row) as *const u8, line as *mut u8, len),
                    }
                }
            }
            texture.unlock(self.sub);
        }
        self.pixels().content.newest = Newest::Both;
    }
    /// The texture for shaders. Texels with the colour of the key get an alpha of 0. Call this for the first level.
    pub fn for_reading(&self, key: Option<u32>) -> Option<Ref<Texture>> {
        let has_target = self.pixels().content.target.is_some();
        let levels = self.levels();
        if has_target && key.is_none() {
            levels.iter().for_each(|l| _ = l.for_drawing());
            return self.pixels().content.target.clone();
        }
        let changes = key.is_some() || self.format == P8 || pixels::is_video(self.format);
        let palette = self.used_palette().map_or(0, |p| p.version());
        let slot = key.is_some() as usize;
        let known = self.lock().copies[slot].take();
        let mut copied = match known {
            Some(c) => c,
            None => {
                let sides = if self.caps[1] & caps::CUBE != 0 { 6 } else { 1 };
                let format = if changes { A8R8G8B8 } else { self.format };
                let desc = self.texture_desc(format, levels.len() as u32 / sides, 0, MANAGED);
                let texture = Texture::new(&self.owner.engine()?, desc).ok()?;
                Copied { texture, key, palette, versions: vec![None; levels.len()] }
            }
        };
        if (copied.key, copied.palette) != (key, palette) {
            (copied.key, copied.palette) = (key, palette);
            copied.versions.fill(None);
        }
        let colors = if changes { Some(self.colors()) } else { None };
        for (level, known) in levels.iter().zip(&mut copied.versions) {
            let version = level.pixels().content.version;
            if *known == Some(version) {
                continue;
            }
            *known = Some(version);
            let from = level.in_memory(true);
            let Ok(to) = copied.texture.lock(level.sub, None, lock::DISCARD) else { continue };
            let line = |y: usize| to.at + y * to.row as usize;
            unsafe {
                match (&colors, key) {
                    (None, _) => {
                        let len = from.row.min(to.row as usize);
                        for y in 0..pixels::rows(level.format, level.height) {
                            std::ptr::copy_nonoverlapping((from.at + y * from.row) as *const u8, line(y) as *mut u8, len);
                        }
                    }
                    (Some(colors), Some(key)) => {
                        for (y, row) in from.keyed(key, colors).chunks(level.width as usize).enumerate() {
                            std::ptr::copy_nonoverlapping(row.as_ptr(), line(y) as *mut u32, row.len());
                        }
                    }
                    (Some(colors), None) => {
                        for y in 0..level.height as usize {
                            from.colors(0, y, colors, std::slice::from_raw_parts_mut(line(y) as *mut u32, level.width as usize));
                        }
                    }
                }
            }
            copied.texture.unlock(level.sub);
        }
        let texture = copied.texture.clone();
        self.lock().copies[slot] = Some(copied);
        Some(texture)
    }
}
impl Surface {
    /// The colour that Direct3D leaves out if a program wants that.
    pub fn source_key(&self) -> Option<u32> {
        self.lock().keys[SOURCE_KEY].map(|k| k[0])
    }
    /// The depth buffer that belongs to a picture.
    pub fn depth(&self) -> Option<Ref<Surface>> {
        self.lock().attached.iter().find(|a| a.is_depth()).cloned()
    }
}

// --- Copies ---

mod blt {
    pub const FILL: u32 = 0x400;
    pub const EFFECTS: u32 = 0x800;
    pub const TARGET_KEY: u32 = 0x2000;
    pub const OTHER_TARGET_KEY: u32 = 0x4000;
    pub const SOURCE_KEY: u32 = 0x8000;
    pub const OTHER_SOURCE_KEY: u32 = 0x1_0000;
    pub const OPERATION: u32 = 0x2_0000;
    pub const DEPTH_FILL: u32 = 0x200_0000;
}
fn region([left, top, right, bottom]: [i32; 4]) -> Region {
    let n = |n: i32| n.max(0) as u32;
    Region { left: n(left), top: n(top), front: 0, right: n(right), bottom: n(bottom), back: 1 }
}
impl Surface {
    /// The parts of a rectangle that the clipper allows.
    fn allowed(&self, target: [i32; 4]) -> Vec<[i32; 4]> {
        let parts = self.clipper().and_then(|c| c.parts()).unwrap_or_else(|| vec![self.whole()]);
        let parts = parts.into_iter().map(|p| cut(cut(p, self.whole()), target));
        parts.filter(|p| !pixels::is_empty(*p)).collect()
    }
}
impl Ref<Surface> {
    /// Fills a part with a number in the format of the surface.
    fn fill(&self, target: [i32; 4], value: u32) {
        for part in self.allowed(target) {
            let is_whole = part == self.whole();
            if self.is_depth() {
                self.fill_depth(part, value);
                continue;
            }
            if self.newest() == Newest::Texture {
                let engine = self.owner.engine();
                if let (Some(device), Some(to)) = (engine, self.for_drawing()) {
                    let color = pixels::color_of(self.format, value, &self.colors());
                    blit::fill(&device, &to.texture, to.sub, Some(region(part)), color);
                    self.drawn(part);
                    continue;
                }
            }
            unsafe { self.in_memory(!is_whole).fill(part, value) };
            self.written(part);
        }
    }
    fn fill_depth(&self, part: [i32; 4], value: u32) -> Option<()> {
        let bits = pixels::description(self.format)[5];
        // The graphics card cuts numbers off when it stores 16 bits, so they have to be a little larger.
        let more = if bits == 0xffff && value & bits != 0 { 0.25 } else { 0.0 };
        let depth = ((f64::from(value & bits) + more) / f64::from(bits)).min(1.0) as f32;
        let device = self.owner.engine()?;
        let to = self.for_drawing()?;
        let _pool = Pool::new();
        let view = to.texture.target(to.sub, false)?;
        blit::clear(&device, &[], Some(&view), &[part.map(|n| n as u32)], [0.0; 4], Some(depth), None);
        to.texture.was_drawn(to.sub);
        self.drawn(part);
        Some(())
    }
    pub fn copy_all(&self, from: &Ref<Surface>) {
        let colors = [from.colors(), self.colors()];
        let how = Copy {
            source: from.whole(), target: self.whole(), clip: self.whole(), source_key: None, target_key: None,
            mirrored: [false; 2], palettes: [&colors[0], &colors[1]],
        };
        self.copy_from(from, how);
    }
    fn copy_from(&self, from: &Ref<Surface>, how: Copy) {
        let is_plain = how.source_key.is_none() && how.target_key.is_none();
        let parts = self.allowed(how.target);
        let is_whole = is_plain && parts.iter().any(|p| *p == self.whole());
        // What the graphics card has drawn stays there if possible. Bringing it to memory takes a long time.
        let is_there = from.newest() == Newest::Texture || self.newest() == Newest::Texture && !is_whole;
        let can = self.can_be_drawn() && !self.is_depth() && how.target_key.is_none() && how.mirrored == [false; 2] && from != self;
        if is_there && (can && self.copy_on_card(from, &how, &parts).is_some()) {
            return;
        }
        if self.is_depth() || from.is_depth() {
            if self.is_depth() != from.is_depth() {
                return once("copies between depth and colours do nothing".into());
            }
            if self.format == from.format && is_plain && how.mirrored == [false; 2] && from != self && self.copy_depth_parts(from, &how, &parts).is_some() {
                return;
            }
        }
        let source = from.in_memory(true);
        let target = self.in_memory(!is_whole);
        for part in parts {
            unsafe { pixels::copy(&source, &target, &Copy { clip: part, ..how }) };
            self.written(part);
        }
    }
    /// Turns the source by 90 degrees first. The rectangle of the source is that before.
    fn copy_turned(&self, from: &Ref<Surface>, how: Copy, is_clockwise: bool) {
        let source = from.in_memory(true);
        let (_memory, source) = unsafe { pixels::turned(&source, how.source, is_clockwise, how.palettes[0]) };
        let target = self.in_memory(true);
        for part in self.allowed(how.target) {
            unsafe { pixels::copy(&source, &target, &Copy { clip: part, source: source.whole(), ..how }) };
            self.written(part);
        }
    }
    /// None if the parts have another size than in the source.
    fn copy_depth_parts(&self, from: &Ref<Surface>, how: &Copy, parts: &[[i32; 4]]) -> Option<()> {
        let ([a, b, c, d], [x, y, z, w]) = (how.source, how.target);
        if (c - a, d - b) != (z - x, w - y) {
            return None;
        }
        let device = self.owner.engine()?;
        let (source, target) = (from.for_drawing()?, self.for_drawing()?);
        for part in parts {
            let old = [part[0] + a - x, part[1] + b - y, part[2] + a - x, part[3] + b - y];
            let (old, new) = (Some(region(old)), Some(region(*part)));
            if !blit::stretch(&device, &source.texture, source.sub, old, &target.texture, target.sub, new, false) {
                return None;
            }
            self.drawn(*part);
        }
        Some(())
    }
    pub fn copy_depth(&self, from: &Ref<Surface>) -> Option<()> {
        if (self.format, self.width, self.height) != (from.format, from.width, from.height) {
            return None;
        }
        let device = self.owner.engine()?;
        let (source, target) = (from.for_drawing()?, self.for_drawing()?);
        blit::stretch(&device, &source.texture, source.sub, None, &target.texture, target.sub, None, false);
        self.drawn(self.whole());
        Some(())
    }
    fn copy_on_card(&self, from: &Ref<Surface>, how: &Copy, parts: &[[i32; 4]]) -> Option<()> {
        let device = self.owner.engine()?;
        let to = self.for_drawing()?;
        let source = match how.source_key {
            None if from.newest() == Newest::Texture => from.for_drawing()?,
            key => Target { texture: from.root().for_reading(key)?, sub: from.sub },
        };
        let size = |r: [i32; 4]| [i64::from(r[2] - r[0]), i64::from(r[3] - r[1])];
        let (old, new) = (size(how.source), size(how.target));
        for part in parts {
            // The part of the source that belongs to what is left of the target.
            let place = |n: i32, axis: usize| {
                how.source[axis] + (i64::from(n - how.target[axis]) * old[axis] / new[axis].max(1)) as i32
            };
            let source_part = [place(part[0], 0), place(part[1], 1), place(part[2], 0), place(part[3], 1)];
            let (a, b) = (Some(region(source_part)), Some(region(*part)));
            let is_done = match how.source_key {
                Some(_) => blit::stretch_keyed(&device, &source.texture, source.sub, a, &to.texture, to.sub, b),
                None => blit::stretch(&device, &source.texture, source.sub, a, &to.texture, to.sub, b, false),
            };
            if !is_done {
                return None;
            }
            self.drawn(*part);
        }
        Some(())
    }
}
fn is_inside(part: [i32; 4], surface: &Surface) -> bool {
    !pixels::is_empty(part) && cut(part, surface.whole()) == part
}

type S = This<Surface>;
unsafe extern "win64" fn Blt(this: S, target: usize, from: S, source: usize, flags: u32, effects: usize) -> Hresult {
    const NO_SUCH_OPERATION: Hresult = error(280);
    const KEY_MISSING: Hresult = error(215);
    let (this, from) = (this.object(), from.get());
    let target = get_rect(target).unwrap_or(this.whole());
    if pixels::is_empty(target) || this.clipper().is_none() && !is_inside(target, &this) {
        return INVALID_RECT;
    }
    const USES_EFFECTS: u32 = blt::FILL | blt::DEPTH_FILL | blt::EFFECTS | blt::OPERATION | blt::OTHER_SOURCE_KEY | blt::OTHER_TARGET_KEY;
    if flags & USES_EFFECTS != 0 && effects == 0 {
        return INVALID_PARAMETERS;
    }
    // Keys and colours come after four addresses.
    let moved = |offset: usize| if narrow::is_on() { offset } else { offset + 24 };
    let (color_at, key_at) = (moved(80), if narrow::is_on() { 84 } else { 112 });
    if flags & (blt::FILL | blt::DEPTH_FILL) != 0 {
        this.fill(target, get(effects, color_at));
        return S_OK;
    }
    if flags & blt::OPERATION != 0 {
        const COPY: u32 = 0xcc_0020;
        const BLACK: u32 = 0x42;
        const WHITE: u32 = 0xff_0062;
        match get(effects, 8) {
            COPY => {}
            BLACK | WHITE => {
                this.fill(target, if get(effects, 8) == BLACK { 0 } else { !0 });
                return S_OK;
            }
            other => {
                once(format!("copies with the operation {other:#x} are not supported"));
                return NO_SUCH_OPERATION;
            }
        }
    }
    let Some(from) = from else { return INVALID_PARAMETERS };
    let source = get_rect(source).unwrap_or(from.whole());
    if !is_inside(source, &from) {
        return INVALID_RECT;
    }
    let key = |own: u32, other: u32, surface: &Surface, number: usize, offset: usize| match flags {
        f if f & other != 0 => Ok(Some(get(effects, offset))),
        f if f & own != 0 => surface.lock().keys[number].map(|k| Some(k[0])).ok_or(KEY_MISSING),
        _ => Ok(None),
    };
    let source_key = key(blt::SOURCE_KEY, blt::OTHER_SOURCE_KEY, &from, SOURCE_KEY, key_at + 8);
    let target_key = key(blt::TARGET_KEY, blt::OTHER_TARGET_KEY, &this, TARGET_KEY, key_at);
    let (source_key, target_key) = match (source_key, target_key) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    let effects = if flags & blt::EFFECTS != 0 { get(effects, 4) } else { 0 };
    const LEFT_TO_RIGHT: u32 = 2;
    const UPSIDE_DOWN: u32 = 4;
    const HALF_TURN: u32 = 0x10;
    const COUNTERCLOCKWISE: u32 = 0x20;
    const CLOCKWISE: u32 = 0x40;
    let turns = effects & HALF_TURN != 0;
    let colors = [from.colors(), this.colors()];
    let how = Copy {
        source, target, clip: this.whole(), source_key, target_key,
        mirrored: [(effects & LEFT_TO_RIGHT != 0) != turns, (effects & UPSIDE_DOWN != 0) != turns],
        palettes: [&colors[0], &colors[1]],
    };
    if effects & (CLOCKWISE | COUNTERCLOCKWISE) != 0 {
        this.copy_turned(&from, how, effects & CLOCKWISE != 0);
        return S_OK;
    }
    this.copy_from(&from, how);
    S_OK
}
unsafe extern "win64" fn BltFast(this: S, x: u32, y: u32, from: S, source: usize, flags: u32) -> Hresult {
    const WITH_SOURCE_KEY: u32 = 1;
    const WITH_TARGET_KEY: u32 = 2;
    const CANNOT_CLIP: Hresult = error(574);
    let Some(from) = from.get() else { return INVALID_PARAMETERS };
    let this = this.object();
    if this.clipper().is_some() {
        return CANNOT_CLIP;
    }
    let source = get_rect(source).unwrap_or(from.whole());
    let (x, y) = (x as i32, y as i32);
    let target = [x, y, x.saturating_add(source[2] - source[0]), y.saturating_add(source[3] - source[1])];
    if !is_inside(source, &from) || !is_inside(target, &this) {
        return INVALID_RECT;
    }
    let key = |flag: u32, surface: &Surface, number: usize| {
        (flags & flag != 0).then(|| surface.lock().keys[number].map(|k| k[0])).flatten()
    };
    let colors = [from.colors(), this.colors()];
    let how = Copy {
        source, target, clip: target, source_key: key(WITH_SOURCE_KEY, &from, SOURCE_KEY),
        target_key: key(WITH_TARGET_KEY, &this, TARGET_KEY), mirrored: [false; 2], palettes: [&colors[0], &colors[1]],
    };
    this.copy_from(&from, how);
    S_OK
}
unsafe extern "win64" fn BltBatch(_this: S, _list: usize, _count: u32, _flags: u32) -> Hresult {
    UNSUPPORTED
}
unsafe extern "win64" fn GetBltStatus(_this: S, _flags: u32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetFlipStatus(_this: S, _flags: u32) -> Hresult {
    S_OK
}
/// The buffers behind this one move to the front, and the front one to the end.
unsafe extern "win64" fn Flip(this: S, wanted: S, flags: u32) -> Hresult {
    const NOT_FLIPPABLE: Hresult = error(582);
    const WITHOUT_WAITING: u32 = 8;
    let this = this.object();
    if this.caps[0] & caps::FRONT_BUFFER == 0 {
        return NOT_FLIPPABLE;
    }
    let mut chain = vec![this.clone()];
    while let Some(next) = {
        let last = chain.last().unwrap().lock();
        last.attached.iter().find(|a| a.caps[0] & caps::FLIP != 0).cloned()
    } {
        chain.push(next);
    }
    if let Some(wanted) = wanted.get() {
        chain = vec![this.clone(), wanted];
    }
    for pair in chain.windows(2).filter(|p| p[0] != p[1]) {
        let (mut a, mut b) = (pair[0].lock(), pair[1].lock());
        std::mem::swap(&mut a.content, &mut b.content);
        // The pixels are the same as before, but not those of this surface.
        (a.content.version, b.content.version) = (next_version(), next_version());
    }
    if this.caps[0] & caps::PRIMARY != 0 {
        let wait = if flags & WITHOUT_WAITING != 0 { 0 } else { (flags >> 24 & 7).clamp(1, 4) };
        this.owner.stage.show(wait);
    } else if this.caps[0] & caps::OVERLAY != 0 {
        this.owner.stage.overlay_changed();
        if flags & WITHOUT_WAITING == 0 {
            super::stage::wait_for_screen();
        }
    }
    S_OK
}

// --- Access to the pixels ---

unsafe extern "win64" fn Lock<const NEW: bool>(this: S, part: usize, out: usize, flags: u32, _event: usize) -> Hresult {
    const READ_ONLY: u32 = 0x10;
    const DISCARD: u32 = 0x2000;
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    let this = this.object();
    let part = get_rect(part);
    if part.is_some_and(|p| !is_inside(p, &this)) {
        return INVALID_RECT;
    }
    let picture = this.in_memory(flags & DISCARD == 0 || part.is_some());
    if flags & READ_ONLY == 0 {
        // Some programs go on writing after `Unlock`, and threads may look at the surface before it.
        this.pixels().content.newest = Newest::Memory;
    }
    let f = formats::of(this.format);
    let (block, bytes) = f.map_or((1, 4), |f| (f.block as usize, f.bytes as usize));
    let [x, y] = part.map_or([0, 0], |p| [p[0] as usize, p[1] as usize]);
    let mut desc = this.desc();
    desc.has |= has::MEMORY;
    desc.memory = picture.at + y / block * picture.row + x / block * bytes;
    desc.write(out, NEW);
    S_OK
}
unsafe extern "win64" fn Unlock(this: S, _part: usize) -> Hresult {
    let this = this.object();
    if this.newest() == Newest::Memory {
        this.written(this.whole());
    }
    S_OK
}
/// A device context of GDI with the pixels. Only 16, 24 and 32 bits work as they are.
fn bits_for_gdi(format: u32) -> Option<u32> {
    Some(match format {
        R5G6B5 | X1R5G5B5 | formats::A1R5G5B5 => 16,
        formats::R8G8B8 => 24,
        formats::X8R8G8B8 | A8R8G8B8 => 32,
        _ => return None,
    })
}
unsafe extern "win64" fn GetDC(this: S, out: *mut usize) -> Hresult {
    const ALREADY: Hresult = error(620);
    const CANNOT: Hresult = error(585);
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = 0;
    let this = this.object();
    if this.lock().dc.is_some() {
        return ALREADY;
    }
    if this.is_depth() || formats::of(this.format).is_some_and(|f| f.block > 1) {
        return CANNOT;
    }
    let picture = this.in_memory(true);
    let (width, height) = (this.width as usize, this.height as usize);
    let new_dc = HOST.get().unwrap().new_dc;
    let dc = match bits_for_gdi(this.format) {
        Some(bits) => {
            let row = (width * bits as usize / 8).next_multiple_of(4);
            let mut pixels = vec![0u8; row * height];
            for (y, line) in pixels.chunks_exact_mut(row).enumerate() {
                std::ptr::copy_nonoverlapping((picture.at + y * picture.row) as *const u8, line.as_mut_ptr(), width * bits as usize / 8);
            }
            new_dc(&pixels, this.width, this.height, bits, this.format == R5G6B5)
        }
        None => {
            let (colors, mut pixels) = (this.colors(), vec![0u32; width * height]);
            pixels.chunks_exact_mut(width).enumerate().for_each(|(y, line)| picture.colors(0, y, &colors, line));
            let bytes = std::slice::from_raw_parts(pixels.as_ptr() as *const u8, pixels.len() * 4);
            new_dc(bytes, this.width, this.height, 32, false)
        }
    };
    if dc == 0 {
        return CANNOT;
    }
    this.lock().dc = Some(dc);
    *out = dc;
    S_OK
}
unsafe extern "win64" fn ReleaseDC(this: S, dc: usize) -> Hresult {
    const NO_DC: Hresult = error(586);
    let this = this.object();
    if this.lock().dc.take_if(|d| *d == dc).is_none() {
        return NO_DC;
    }
    let picture = this.in_memory(true);
    let (width, height) = (this.width as usize, this.height as usize);
    let end_dc = HOST.get().unwrap().end_dc;
    match bits_for_gdi(this.format) {
        Some(bits) => {
            let row = (width * bits as usize / 8).next_multiple_of(4);
            let mut pixels = vec![0u8; row * height];
            end_dc(dc, &mut pixels);
            for (y, line) in pixels.chunks_exact(row).enumerate() {
                std::ptr::copy_nonoverlapping(line.as_ptr(), (picture.at + y * picture.row) as *mut u8, width * bits as usize / 8);
            }
        }
        None => {
            let (colors, mut pixels) = (this.colors(), vec![0u32; width * height]);
            end_dc(dc, std::slice::from_raw_parts_mut(pixels.as_mut_ptr() as *mut u8, width * height * 4));
            pixels.chunks_exact(width).enumerate().for_each(|(y, line)| picture.set_colors(y, &colors, line));
        }
    }
    this.written(this.whole());
    S_OK
}
unsafe extern "win64" fn SetSurfaceDesc<const NEW: bool>(this: S, desc: usize, _flags: u32) -> Hresult {
    if desc == 0 {
        return INVALID_PARAMETERS;
    }
    let desc = Desc::read(desc, NEW);
    if desc.has & has::MEMORY == 0 || desc.memory == 0 {
        once("only the memory of a surface can change".into());
        return INVALID_PARAMETERS;
    }
    {
        let mut inner = this.pixels();
        inner.content.at = desc.memory;
        inner.content.row = if desc.has & has::PITCH != 0 { desc.pitch as usize } else { pixels::row(this.format, this.width) };
    }
    this.object().written(this.whole());
    S_OK
}
unsafe extern "win64" fn PageLock(_this: S, _flags: u32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn PageUnlock(_this: S, _flags: u32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn IsLost(_this: S) -> Hresult {
    S_OK
}
unsafe extern "win64" fn Restore(_this: S) -> Hresult {
    S_OK
}
unsafe extern "win64" fn Initialize(_this: S, _object: usize, _desc: usize) -> Hresult {
    error(5) // it is already
}

// --- Questions ---

unsafe extern "win64" fn GetCaps<const NEW: bool>(this: S, out: usize) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    this.caps.iter().take(if NEW { 4 } else { 1 }).enumerate().for_each(|(i, c)| put(out, i * 4, *c));
    S_OK
}
unsafe extern "win64" fn GetPixelFormat(this: S, out: usize) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    pixels::description(this.format).iter().enumerate().for_each(|(i, n)| put(out, i * 4, *n));
    S_OK
}
unsafe extern "win64" fn GetSurfaceDesc<const NEW: bool>(this: S, out: usize) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    this.desc().write(out, NEW);
    S_OK
}
unsafe extern "win64" fn GetDDInterface(this: S, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    this.owner.give_to(out);
    S_OK
}
fn key_number(flags: u32) -> Option<usize> {
    const FLAGS: [u32; 4] = [4, 2, 0x10, 8];
    FLAGS.iter().position(|f| flags & f != 0)
}
unsafe extern "win64" fn GetColorKey(this: S, flags: u32, out: usize) -> Hresult {
    const NO_KEY: Hresult = error(215);
    let (Some(number), true) = (key_number(flags), out != 0) else { return INVALID_PARAMETERS };
    let Some(key) = this.lock().keys[number] else { return NO_KEY };
    put(out, 0, key[0]);
    put(out, 4, key[1]);
    S_OK
}
unsafe extern "win64" fn SetColorKey(this: S, flags: u32, key: usize) -> Hresult {
    let Some(number) = key_number(flags) else { return INVALID_PARAMETERS };
    let key = (key != 0).then(|| [get(key, 0), get(key, 4)]);
    // All levels of a texture have the same one.
    for level in this.object().levels() {
        level.lock().keys[number] = key;
    }
    S_OK
}
unsafe extern "win64" fn GetPalette(this: S, out: *mut usize) -> Hresult {
    const NO_PALETTE: Hresult = error(572);
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = 0;
    match this.palette() {
        Some(palette) => {
            palette.give_to(out);
            S_OK
        }
        None => NO_PALETTE,
    }
}
unsafe extern "win64" fn SetPalette(this: S, palette: This<Colors>) -> Hresult {
    let old = std::mem::replace(&mut this.lock().palette, palette.get());
    drop(old);
    S_OK
}
unsafe extern "win64" fn GetClipper(this: S, out: *mut usize) -> Hresult {
    const NO_CLIPPER: Hresult = error(568);
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = 0;
    match this.clipper() {
        Some(clipper) => {
            clipper.give_to(out);
            S_OK
        }
        None => NO_CLIPPER,
    }
}
unsafe extern "win64" fn SetClipper(this: S, clipper: This<Clipper>) -> Hresult {
    let old = std::mem::replace(&mut this.lock().clipper, clipper.get());
    drop(old);
    S_OK
}

// --- Surfaces that belong together ---

unsafe extern "win64" fn AddAttachedSurface(this: S, other: S) -> Hresult {
    const ALREADY: Hresult = error(410);
    const CANNOT: Hresult = error(10);
    let Some(other) = other.get() else { return CANNOT };
    let mut inner = this.lock();
    if inner.attached.contains(&other) {
        return ALREADY;
    }
    if other.is_depth() {
        inner.attached.retain(|a| !a.is_depth());
    }
    inner.attached.push(other);
    drop(inner);
    S_OK
}
unsafe extern "win64" fn DeleteAttachedSurface(this: S, _flags: u32, other: S) -> Hresult {
    const NOT_ATTACHED: Hresult = error(460);
    let removed: Vec<_> = {
        let mut inner = this.lock();
        let other = other.get();
        inner.attached.extract_if(.., |a| other.as_ref().is_none_or(|o| o == a) && a.root.is_none()).collect()
    };
    if removed.is_empty() {
        return NOT_ATTACHED;
    }
    S_OK
}
unsafe extern "win64" fn GetAttachedSurface<const NEW: bool>(this: S, wanted: usize, out: *mut usize) -> Hresult {
    if out.is_null() || wanted == 0 {
        return INVALID_PARAMETERS;
    }
    *out = 0;
    let first = get(wanted, 0);
    let second = if NEW { get(wanted, 4) } else { 0 };
    let fits = |s: &Ref<Surface>| s.caps[0] & first == first && s.caps[1] & second == second;
    let attached = this.lock().attached.iter().find(|a| fits(a)).cloned();
    // The last buffer leads back to the first one.
    let around = || this.root.as_ref().filter(|_| this.sub == 0).map(Back::get).filter(|r| fits(r));
    match attached.or_else(around) {
        Some(found) => {
            found.give_as(surface_id(NEW), out);
            S_OK
        }
        None => NOT_FOUND,
    }
}
unsafe extern "win64" fn EnumAttachedSurfaces<const NEW: bool>(this: S, context: usize, function: usize) -> Hresult {
    if function == 0 {
        return INVALID_PARAMETERS;
    }
    let f = narrow::function_at::<unsafe extern "win64" fn(usize, usize, usize) -> i32>(function);
    let all = this.lock().attached.clone();
    for surface in all {
        let mut address = 0;
        surface.give_as(surface_id(NEW), &mut address);
        if surface.desc().lend(NEW, |desc| f(address, desc, context)) == 0 {
            break;
        }
    }
    S_OK
}

// --- Overlays ---

const NOT_AN_OVERLAY: Hresult = error(580);
const NOT_VISIBLE: Hresult = error(577);
const NO_TARGET: Hresult = error(578);
impl Surface {
    fn is_overlay(&self) -> bool {
        self.caps[0] & caps::OVERLAY != 0
    }
}
/// An overlay that the program sees at the moment.
fn visible(this: S) -> Result<Overlay, Hresult> {
    if !this.is_overlay() {
        return Err(NOT_AN_OVERLAY);
    }
    this.owner.stage.overlay(&this.object()).filter(|o| o.is_visible).ok_or(NOT_VISIBLE)
}
unsafe extern "win64" fn AddOverlayDirtyRect(this: S, _part: usize) -> Hresult {
    if !this.is_overlay() {
        return NOT_AN_OVERLAY;
    }
    this.owner.stage.overlay_changed();
    S_OK
}
unsafe extern "win64" fn UpdateOverlayDisplay(this: S, _flags: u32) -> Hresult {
    AddOverlayDirtyRect(this, 0)
}
/// Lists them from the back to the front, or the other way round.
unsafe extern "win64" fn EnumOverlayZOrders<const NEW: bool>(this: S, flags: u32, context: usize, function: usize) -> Hresult {
    const FROM_FRONT: u32 = 1;
    if function == 0 || flags > FROM_FRONT {
        return INVALID_PARAMETERS;
    }
    let f = narrow::function_at::<unsafe extern "win64" fn(usize, usize, usize) -> i32>(function);
    let mut all = this.owner.stage.overlays();
    if flags == FROM_FRONT {
        all.reverse();
    }
    for overlay in all {
        let mut address = 0;
        overlay.surface.give_as(surface_id(NEW), &mut address);
        if overlay.surface.desc().lend(NEW, |desc| f(address, desc, context)) == 0 {
            break;
        }
    }
    S_OK
}
unsafe extern "win64" fn GetOverlayPosition(this: S, x: *mut i32, y: *mut i32) -> Hresult {
    if x.is_null() || y.is_null() {
        return INVALID_PARAMETERS;
    }
    match visible(this) {
        Ok(overlay) => {
            (*x, *y) = (overlay.layer.target[0], overlay.layer.target[1]);
            S_OK
        }
        Err(e) => e,
    }
}
unsafe extern "win64" fn SetOverlayPosition(this: S, x: i32, y: i32) -> Hresult {
    const INVALID_POSITION: Hresult = error(579);
    let mut overlay = match visible(this) {
        Ok(overlay) => overlay,
        Err(e) => return e,
    };
    let Some(primary) = this.owner.stage.primary() else { return NO_TARGET };
    let [left, top, right, bottom] = overlay.layer.target;
    let moved = [x, y, x.saturating_add(right - left), y.saturating_add(bottom - top)];
    if !is_inside(moved, &primary) {
        return INVALID_POSITION;
    }
    overlay.layer.target = moved;
    this.owner.stage.set_overlay(overlay);
    S_OK
}
unsafe extern "win64" fn UpdateOverlay(this: S, from: usize, target: S, to: usize, flags: u32, effects: usize) -> Hresult {
    const HIDE: u32 = 0x200;
    const TARGET_KEY: u32 = 0x400;
    const OTHER_TARGET_KEY: u32 = 0x800;
    const SOURCE_KEY: u32 = 0x1000;
    const OTHER_SOURCE_KEY: u32 = 0x2000;
    const SHOW: u32 = 0x4000;
    const EFFECTS: u32 = 0x8_0000;
    const KEY_MISSING: Hresult = error(215);
    if !this.is_overlay() {
        return NOT_AN_OVERLAY;
    }
    let this = this.object();
    let stage = &this.owner.stage;
    let known = stage.overlay(&this);
    if flags & HIDE != 0 {
        if let Some(known) = known {
            stage.set_overlay(Overlay { is_visible: false, ..known });
        }
        return S_OK;
    }
    if flags & (EFFECTS | OTHER_TARGET_KEY | OTHER_SOURCE_KEY) != 0 && effects == 0 {
        return INVALID_PARAMETERS;
    }
    let Some(target) = target.get().filter(|t| t.caps[0] & caps::PRIMARY != 0) else { return NO_TARGET };
    let (source, place) = (get_rect(from).unwrap_or(this.whole()), get_rect(to).unwrap_or(target.whole()));
    // Programs cut it themselves where it reaches past the screen.
    if !is_inside(source, &this) || !is_inside(place, &target) {
        return INVALID_RECT;
    }
    // Two addresses lie in front of the keys.
    let key_at = if narrow::is_on() { 32 } else { 48 };
    let key = |own: u32, other: u32, surface: &Surface, number: usize, offset: usize| match flags {
        f if f & other != 0 => Ok(Some([get(effects, offset), get(effects, offset + 4)])),
        f if f & own != 0 => surface.lock().keys[number].map(Some).ok_or(KEY_MISSING),
        _ => Ok(None),
    };
    let target_key = key(TARGET_KEY, OTHER_TARGET_KEY, &target, OVERLAY_TARGET_KEY, key_at);
    let source_key = key(SOURCE_KEY, OTHER_SOURCE_KEY, &this, OVERLAY_SOURCE_KEY, key_at + 8);
    let (target_key, source_key) = match (target_key, source_key) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    const LEFT_TO_RIGHT: u32 = 2;
    const UPSIDE_DOWN: u32 = 4;
    let effects = if flags & EFFECTS != 0 { get(effects, key_at + 16) } else { 0 };
    let mirrored = [effects & LEFT_TO_RIGHT != 0, effects & UPSIDE_DOWN != 0];
    let is_visible = flags & SHOW != 0 || known.is_some_and(|k| k.is_visible);
    let layer = Layer { source, target: place, source_key, target_key, mirrored };
    stage.set_overlay(Overlay { surface: this.clone(), layer, is_visible });
    S_OK
}
unsafe extern "win64" fn UpdateOverlayZOrder(this: S, flags: u32, other: S) -> Hresult {
    if !this.is_overlay() {
        return NOT_AN_OVERLAY;
    }
    let order = match (flags, other.get()) {
        (0, _) => Order::Front,
        (1, _) => Order::Back,
        (2, _) => Order::Forward,
        (3, _) => Order::Backward,
        (4, Some(other)) => Order::Above(other),
        (5, Some(other)) => Order::Below(other),
        _ => return INVALID_PARAMETERS,
    };
    if this.owner.stage.order_overlay(&this.object(), order) { S_OK } else { NOT_VISIBLE }
}
unsafe extern "win64" fn GetGammaRamp(this: S, _flags: u32, out: *mut Ramp) -> Hresult {
    let Some(out) = out.as_mut() else { return INVALID_PARAMETERS };
    *out = this.owner.ramp();
    S_OK
}
unsafe extern "win64" fn SetGammaRamp(this: S, _flags: u32, ramp: *const Ramp) -> Hresult {
    const NOT_EXCLUSIVE: Hresult = error(581);
    let Some(ramp) = ramp.as_ref() else { return INVALID_PARAMETERS };
    if !this.owner.is_fullscreen() {
        return NOT_EXCLUSIVE;
    }
    this.owner.set_ramp(ramp);
    this.owner.stage.overlay_changed();
    S_OK
}

// --- Of the later versions ---

unsafe extern "win64" fn SetPrivateData(this: S, id: *const Guid, data: usize, size: u32, flags: u32) -> Hresult {
    const IS_OBJECT: u32 = 1;
    if id.is_null() || data == 0 {
        return INVALID_PARAMETERS;
    }
    if flags & IS_OBJECT != 0 {
        return set_private_interface(this, id, data);
    }
    set_private(this, id, size, data as *const u8)
}
unsafe extern "win64" fn GetPrivateData(this: S, id: *const Guid, out: usize, size: *mut u32) -> Hresult {
    const MORE: Hresult = error(690);
    if id.is_null() || size.is_null() {
        return INVALID_PARAMETERS;
    }
    let room = *size;
    match get_private(this, id, size, out as *mut u8) {
        S_OK if out == 0 && room < *size => MORE,
        S_OK => S_OK,
        _ if *size == 0 => NOT_FOUND,
        _ => MORE,
    }
}
unsafe extern "win64" fn FreePrivateData(this: S, id: *const Guid) -> Hresult {
    if id.is_null() { INVALID_PARAMETERS } else { set_private(this, id, 0, std::ptr::null()) }
}
unsafe extern "win64" fn GetUniquenessValue(this: S, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = this.pixels().content.version;
    S_OK
}
unsafe extern "win64" fn ChangeUniquenessValue(this: S) -> Hresult {
    this.pixels().content.version = next_version();
    S_OK
}
unsafe extern "win64" fn SetPriority(_this: S, _priority: u32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetPriority(_this: S, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = 0;
    S_OK
}
unsafe extern "win64" fn SetLOD(this: S, lod: u32) -> Hresult {
    this.lod.store(lod, SeqCst);
    S_OK
}
unsafe extern "win64" fn GetLOD(this: S, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = this.lod.load(SeqCst);
    S_OK
}

// --- As textures of the older versions ---

unsafe extern "win64" fn InitializeTexture(_this: S, _device: usize, _surface: usize) -> Hresult {
    error(5) // it is already
}
unsafe extern "win64" fn UnloadTexture(_this: S) -> Hresult {
    UNSUPPORTED
}
unsafe extern "win64" fn GetHandle(this: S, _device: usize, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = this.object().number();
    S_OK
}
impl Ref<Surface> {
    /// Two textures exchange their numbers.
    pub fn swap_number(&self, other: &Ref<Surface>) {
        let (a, b) = (self.number(), other.number());
        self.handle.store(b, SeqCst);
        other.handle.store(a, SeqCst);
        drop(self.owner.change_handle(b, Some(Handle::Texture(self.clone()))));
        drop(self.owner.change_handle(a, Some(Handle::Texture(other.clone()))));
    }
    /// The number that stands for the texture.
    pub fn number(&self) -> u32 {
        match self.handle.load(SeqCst) {
            0 => {
                let new = self.owner.add_handle(Handle::Texture(self.clone()));
                self.handle.store(new, SeqCst);
                new
            }
            number => number,
        }
    }
    pub fn load(&self, from: &Ref<Surface>) {
        if let (Some(from), Some(to)) = (from.palette(), self.palette()) {
            to.take(&from.entries());
        }
        if let Some(key) = from.lock().keys[SOURCE_KEY] {
            self.lock().keys[SOURCE_KEY] = Some(key);
        }
        // The source may have larger levels that the target lacks.
        let sources = from.levels();
        for to in self.levels() {
            let fits = |f: &&Ref<Surface>| (f.width, f.height) == (to.width, to.height) && f.caps[1] & caps::ALL_FACES == to.caps[1] & caps::ALL_FACES;
            if let Some(from) = sources.iter().find(fits) {
                to.copy_all(from);
            }
        }
    }
}
unsafe extern "win64" fn PaletteChanged(_this: S, _first: u32, _count: u32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn Load(this: S, from: S) -> Hresult {
    let Some(from) = from.get() else { return INVALID_PARAMETERS };
    let this = this.object();
    if this != from {
        this.load(&from);
    }
    S_OK
}
