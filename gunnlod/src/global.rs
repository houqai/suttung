//! Memory for textures and buffers that other processes can open.
//!
//! An IOSurface is memory of macOS with a number that is the same in all processes. Metal makes textures and buffers
//! around it. What they look like is stored with the surface, and behind the texels there is a place for the turns of
//! `IDXGIKeyedMutex`. Metal allows this only for flat textures with one level, and not for depth or packed formats.
use crate::metal::{class, string, Id, Obj, Pool};
use crate::resource::{Desc, Dimension};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};

#[link(name = "IOSurface", kind = "framework")]
extern "C" {
    static kIOSurfaceWidth: Id;
    static kIOSurfaceHeight: Id;
    static kIOSurfaceBytesPerElement: Id;
    static kIOSurfaceBytesPerRow: Id;
    static kIOSurfaceAllocSize: Id;
    static kIOSurfaceIsGlobal: Id;
    fn IOSurfaceCreate(properties: Id) -> Id;
    fn IOSurfaceLookup(id: u32) -> Id;
    fn IOSurfaceGetID(surface: Id) -> u32;
    fn IOSurfaceGetBaseAddress(surface: Id) -> usize;
    fn IOSurfaceGetBytesPerRow(surface: Id) -> usize;
    fn IOSurfaceGetHeight(surface: Id) -> usize;
    fn IOSurfaceAlignProperty(property: Id, value: usize) -> usize;
    fn IOSurfaceSetValue(surface: Id, key: Id, value: Id);
    fn IOSurfaceCopyValue(surface: Id, key: Id) -> Id;
}
extern "C" {
    fn objc_setAssociatedObject(object: Id, key: *const c_void, value: Id, policy: usize);
    fn kill(id: i32, signal: i32) -> i32;
}

/// Who may use the surface. It starts as zeros.
#[repr(C)]
struct Turn {
    /// The process that has it at the moment, or 0.
    owner: AtomicU32,
    /// How often other processes have opened it.
    opened: AtomicU32,
    key: AtomicU64,
}
const ROOM_FOR_TURN: usize = 64;

pub struct Global(Obj);
// Both the surface and the memory in it may be used on all threads.
unsafe impl Send for Global {}
unsafe impl Sync for Global {}

fn number(n: u64) -> Id {
    msg!(class(c"NSNumber"), "numberWithUnsignedLongLong:", n => u64; Id)
}
fn own_id() -> u32 {
    std::process::id()
}
fn is_alive(process: u32) -> bool {
    unsafe { kill(process as i32, 0) == 0 }
}

impl Global {
    fn new(bytes: usize, width: usize, height: usize, desc: &Desc) -> Option<Global> {
        let properties = crate::metal::new(c"NSMutableDictionary");
        unsafe {
            let row = IOSurfaceAlignProperty(kIOSurfaceBytesPerRow, width * bytes);
            let size = (row * height).next_multiple_of(ROOM_FOR_TURN) + ROOM_FOR_TURN;
            let all = [
                (kIOSurfaceWidth, width), (kIOSurfaceHeight, height), (kIOSurfaceBytesPerElement, bytes),
                (kIOSurfaceBytesPerRow, row), (kIOSurfaceAllocSize, size),
            ];
            for (key, value) in all {
                msg!(properties.0, "setObject:forKey:", number(value as u64) => Id, key => Id; ());
            }
            // The number 1 would not do here.
            let yes = msg!(class(c"NSNumber"), "numberWithBool:", true => bool; Id);
            msg!(properties.0, "setObject:forKey:", yes => Id, kIOSurfaceIsGlobal => Id; ());
            let surface = Global(Obj::owned(IOSurfaceCreate(properties.0))?);
            let words = crate::metal::new(c"NSMutableArray");
            for word in words_of(desc) {
                msg!(words.0, "addObject:", number(word.into()) => Id; ());
            }
            IOSurfaceSetValue(surface.0 .0, string("Suttung"), words.0);
            Some(surface)
        }
    }
    /// A surface for a texture, if Metal can use one for it.
    pub fn for_texture(desc: &Desc) -> Option<Global> {
        let _pool = Pool::new();
        let f = desc.plane_format(0);
        let is_possible = desc.dimension == Dimension::D2 && desc.mips == 1 && desc.array == 1 && desc.samples <= 1
            && desc.planes() == 1 && f.block == 1 && desc.bind & crate::resource::bind::DEPTH_STENCIL == 0
            && !crate::format::is_depth(f.pixel);
        is_possible.then(|| Global::new(f.bytes as usize, desc.width as usize, desc.height as usize, desc))?
    }
    /// The same for a buffer, whose size becomes a multiple of a page.
    pub fn for_buffer(desc: &Desc) -> Option<Global> {
        const ROW: usize = 0x4000;
        const MOST_ROWS: usize = 0x4000;
        let _pool = Pool::new();
        let rows = (desc.width as usize).div_ceil(ROW);
        (rows <= MOST_ROWS).then(|| Global::new(16, ROW / 16, rows, desc))?
    }
    /// One that another process has made, and how its texture or buffer looks.
    pub fn open(id: u32) -> Option<(Global, Desc)> {
        let _pool = Pool::new();
        let surface = Global(Obj::owned(unsafe { IOSurfaceLookup(id) })?);
        let words = Obj::owned(unsafe { IOSurfaceCopyValue(surface.0 .0, string("Suttung")) })?;
        let count = msg!(words.0, "count"; usize);
        let word = |i: usize| {
            let n = msg!(words.0, "objectAtIndex:", i => usize; Id);
            msg!(n, "unsignedLongLongValue"; u64) as u32
        };
        let desc = desc_from(&(0..count).map(word).collect::<Vec<_>>())?;
        surface.turn().opened.fetch_add(1, SeqCst);
        Some((surface, desc))
    }
    pub fn id(&self) -> u32 {
        unsafe { IOSurfaceGetID(self.0 .0) }
    }
    fn size(&self) -> usize {
        unsafe { IOSurfaceGetBytesPerRow(self.0 .0) * IOSurfaceGetHeight(self.0 .0) }
    }
    pub fn address(&self) -> usize {
        unsafe { IOSurfaceGetBaseAddress(self.0 .0) }
    }
    pub fn texture(&self, device: Id, descriptor: &Obj) -> Option<Obj> {
        const PLANE: usize = 0;
        Obj::owned(msg!(device, "newTextureWithDescriptor:iosurface:plane:", descriptor.0 => Id, self.0 .0 => Id, PLANE => usize; Id))
    }
    pub fn buffer(&self, device: Id) -> Option<Obj> {
        const SHARED: usize = 0;
        const NOTHING: usize = 0;
        const RETAIN: usize = 0x301;
        static KEY: u8 = 0;
        let buffer = Obj::owned(msg!(device, "newBufferWithBytesNoCopy:length:options:deallocator:",
            self.address() => usize, self.size() => usize, SHARED => usize, NOTHING => usize; Id))?;
        // Commands keep the buffer, and so the buffer has to keep its memory.
        unsafe { objc_setAssociatedObject(buffer.0, &raw const KEY as *const c_void, self.0 .0, RETAIN) };
        Some(buffer)
    }

    // --- Turns ---

    fn turn(&self) -> &Turn {
        unsafe { &*((self.address() + self.size().next_multiple_of(ROOM_FOR_TURN)) as *const Turn) }
    }
    /// Whether another process may be using it.
    pub fn is_open_elsewhere(&self) -> bool {
        self.turn().opened.load(SeqCst) != 0
    }
    /// Takes it if it is free and was released with this key.
    pub fn take(&self, key: u64) -> bool {
        let turn = self.turn();
        if let Err(owner) = turn.owner.compare_exchange(0, own_id(), SeqCst, SeqCst) {
            if owner != own_id() && !is_alive(owner) {
                let _ = turn.owner.compare_exchange(owner, 0, SeqCst, SeqCst);
            }
            return false;
        }
        let is_right = turn.key.load(SeqCst) == key;
        if !is_right {
            turn.owner.store(0, SeqCst);
        }
        is_right
    }
    pub fn release(&self, key: u64) {
        self.turn().key.store(key, SeqCst);
        self.turn().owner.store(0, SeqCst);
    }
}

fn words_of(d: &Desc) -> [u32; 14] {
    [
        d.dimension as u32, d.width, d.height, d.depth, d.mips, d.array, d.format, d.samples, d.quality, d.usage, d.bind, d.cpu,
        d.misc, d.stride,
    ]
}
fn desc_from(words: &[u32]) -> Option<Desc> {
    let [dimension, width, height, depth, mips, array, format, samples, quality, usage, bind, cpu, misc, stride] = *words else {
        return None;
    };
    let dimension = if dimension == Dimension::Buffer as u32 { Dimension::Buffer } else { Dimension::D2 };
    Some(Desc { dimension, width, height, depth, mips, array, format, samples, quality, usage, bind, cpu, misc, stride })
}

// --- Names ---

/// A name that other processes can find: a file with the number of the surface and that of the process.
pub struct Name(PathBuf);
impl Name {
    fn place(name: &str) -> PathBuf {
        // Names of Windows do not depend on the case, and may have characters that files cannot have.
        let name: String = name.to_lowercase().bytes().map(|b| format!("{b:02x}")).collect();
        std::env::temp_dir().join("suttung-shared").join(&name[..name.len().min(240)])
    }
    /// None if another process has something with this name.
    pub fn new(name: &str, global: &Global) -> Option<Name> {
        if Name::find(name).is_some() {
            return None;
        }
        let place = Name::place(name);
        let _ = std::fs::create_dir_all(place.parent()?);
        let _ = std::fs::write(&place, format!("{} {}", global.id(), own_id()));
        Some(Name(place))
    }
    /// The number of the surface.
    pub fn find(name: &str) -> Option<u32> {
        let text = std::fs::read_to_string(Name::place(name)).ok()?;
        let (id, process) = text.split_once(' ')?;
        // A process that has crashed leaves its file behind.
        is_alive(process.parse().ok()?).then(|| id.parse().ok())?
    }
}
impl Drop for Name {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
