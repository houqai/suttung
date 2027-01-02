//! Metal through the Objective-C runtime.
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::OnceLock;

pub type Id = *mut c_void;
type Selector = *const c_void;

#[link(name = "Metal", kind = "framework")]
#[link(name = "QuartzCore", kind = "framework")]
#[link(name = "Foundation", kind = "framework")]
extern "C" {
    pub fn objc_msgSend();
    fn objc_getClass(name: *const c_char) -> Id;
    pub fn sel_registerName(name: *const c_char) -> Selector;
    fn objc_retain(object: Id) -> Id;
    fn objc_release(object: Id);
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn MTLCreateSystemDefaultDevice() -> Id;
}

/// Sends a message: `msg!(object, "name:with:", a: Type, b: Type => Result)`.
#[macro_export]
macro_rules! msg {
    ($object:expr, $name:literal $(, $a:expr => $t:ty)* ; $r:ty) => {{
        static SELECTOR: std::sync::atomic::AtomicPtr<std::ffi::c_void> =
            std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());
        let mut selector = SELECTOR.load(std::sync::atomic::Ordering::Relaxed);
        #[allow(unused_unsafe)]
        unsafe {
            let _qos = $crate::host_qos();
            if selector.is_null() {
                selector = $crate::metal::sel_registerName(concat!($name, "\0").as_ptr() as *const _) as *mut _;
                SELECTOR.store(selector, std::sync::atomic::Ordering::Relaxed);
            }
            let f: unsafe extern "C" fn($crate::metal::Id, *const std::ffi::c_void $(, $t)*) -> $r =
                std::mem::transmute($crate::metal::objc_msgSend as *const ());
            f($object, selector $(, $a)*)
        }
    }};
}

/// MTLSparsePageSize64
pub const PAGE_64_KB: usize = 102;

/// Temporary objects of macOS live until this is dropped. Threads of the program have no
/// pool of their own, so every function that makes such objects needs one.
pub struct Pool {
    pool: *mut c_void,
    _qos: crate::HostQos,
}
impl Pool {
    pub fn new() -> Pool {
        let _qos = crate::host_qos();
        Pool { pool: unsafe { objc_autoreleasePoolPush() }, _qos }
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        unsafe { objc_autoreleasePoolPop(self.pool) }
    }
}

/// A reference to an object of macOS.
#[derive(Debug, PartialEq, Eq)]
pub struct Obj(pub Id);
// Metal objects may be used by any thread. Command encoders are guarded by the lock of the context.
unsafe impl Send for Obj {}
unsafe impl Sync for Obj {}
impl Obj {
    /// Takes over the reference that `new…` and `alloc` methods return.
    pub fn owned(id: Id) -> Option<Obj> {
        (!id.is_null()).then_some(Obj(id))
    }
    pub fn id(&self) -> Id {
        self.0
    }
    /// Adds a reference to a temporary object.
    pub fn retain(id: Id) -> Option<Obj> {
        Obj::owned(unsafe { objc_retain(id) })
    }
}
impl Clone for Obj {
    fn clone(&self) -> Self {
        Obj(unsafe { objc_retain(self.0) })
    }
}
impl Drop for Obj {
    fn drop(&mut self) {
        unsafe { objc_release(self.0) }
    }
}

pub fn class(name: &CStr) -> Id {
    unsafe { objc_getClass(name.as_ptr()) }
}
/// `[[class alloc] init]`
pub fn new(name: &CStr) -> Obj {
    Obj::owned(msg!(class(name), "new"; Id)).expect("a class of macOS is missing")
}
/// A temporary string.
pub fn string(text: &str) -> Id {
    let text = CString::new(text).unwrap_or_default();
    msg!(class(c"NSString"), "stringWithUTF8String:", text.as_ptr() => *const c_char; Id)
}
pub fn text(string: Id) -> String {
    if string.is_null() {
        return String::new();
    }
    let p = msg!(string, "UTF8String"; *const c_char);
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}
/// The text of an NSError.
pub fn error(error: Id) -> String {
    if error.is_null() { "unknown error".into() } else { text(msg!(error, "localizedDescription"; Id)) }
}

/// Whether drawing can depend on the depth that is already there. It came with macOS 26, but the driver ends the program
/// on graphics cards that cannot do it, such as the A18 Pro of the family 9.
pub fn has_depth_bounds() -> bool {
    #[repr(C)]
    struct Version {
        major: isize,
        minor: isize,
        patch: isize,
    }
    const APPLE_10: usize = 1010;
    static ANSWER: OnceLock<bool> = OnceLock::new();
    *ANSWER.get_or_init(|| {
        if !device().is_some_and(|d| msg!(d, "supportsFamily:", APPLE_10 => usize; bool)) {
            return false;
        }
        let process = msg!(class(c"NSProcessInfo"), "processInfo"; Id);
        let least = Version { major: 26, minor: 0, patch: 0 };
        msg!(process, "isOperatingSystemAtLeastVersion:", least => Version; bool)
    })
}
/// Whether shaders can store the greater or the lesser one of two numbers with 64 bits.
pub fn has_long_atomics() -> bool {
    const APPLE_9: usize = 1009;
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(|| device().is_some_and(|d| msg!(d, "supportsFamily:", APPLE_9 => usize; bool)))
}
/// What a texture that shaders write to needs for that, in addition to its usage.
pub fn long_atomic_usage(pixel: u32) -> usize {
    const RG32_UINT: u32 = 103;
    const SHADER_ATOMIC: usize = 0x20;
    if pixel == RG32_UINT && has_long_atomics() { SHADER_ATOMIC } else { 0 }
}
/// Whether shaders can run atomic functions on textures. Metal can from macOS 14 on.
fn has_texture_atomics() -> bool {
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(|| {
        extern "C" {
            fn sysctlbyname(
                name: *const c_char, old: *mut c_void, size: *mut usize, new: *const c_void, new_size: usize,
            ) -> i32;
        }
        let mut version = [0u8; 32];
        let mut size = version.len();
        let found = unsafe {
            sysctlbyname(c"kern.osproductversion".as_ptr(), version.as_mut_ptr() as *mut c_void, &mut size,
                std::ptr::null(), 0) == 0
        };
        if !found || size == 0 {
            return false;
        }
        let text = std::str::from_utf8(&version[..size - 1]).unwrap_or("");
        text.split('.').next().and_then(|n| n.parse::<u32>().ok()).is_some_and(|major| major >= 14)
    })
}
/// What a texture needs for atomic functions on its texels, in addition to its usage.
pub fn texture_atomic_usage(pixel: u32) -> usize {
    const R32_UINT: u32 = 53;
    const R32_SINT: u32 = 54;
    const SHADER_ATOMIC: usize = 0x20;
    if has_texture_atomics() && matches!(pixel, R32_UINT | R32_SINT) { SHADER_ATOMIC } else { 0 }
}
/// The graphics card. None if there is no usable one.
pub fn device() -> Option<Id> {
    static DEVICE: OnceLock<Option<Obj>> = OnceLock::new();
    DEVICE.get_or_init(|| {
        let _qos = crate::host_qos();
        Obj::owned(unsafe { MTLCreateSystemDefaultDevice() })
    }).as_ref().map(|d| d.0)
}

/// MTLAccelerationStructureSizes: of the structure, and of the memory for building and for updating it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct StructureSizes {
    pub structure: usize,
    pub build: usize,
    pub update: usize,
}
pub fn structure_sizes(device: Id, descriptor: Id) -> StructureSizes {
    extern "C" {
        // For structures that are returned in memory.
        fn objc_msgSend_stret();
    }
    const NAME: &CStr = c"accelerationStructureSizesWithDescriptor:";
    unsafe {
        let _qos = crate::host_qos();
        let f: unsafe extern "C" fn(Id, Selector, Id) -> StructureSizes = std::mem::transmute(objc_msgSend_stret as *const ());
        f(device, sel_registerName(NAME.as_ptr()), descriptor)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub width: usize,
    pub height: usize,
    pub depth: usize,
}
/// CGSize
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayerSize {
    pub width: f64,
    pub height: f64,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Origin {
    pub x: usize,
    pub y: usize,
    pub z: usize,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Range {
    pub start: usize,
    pub len: usize,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Viewport {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub near: f64,
    pub far: f64,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScissorRect {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClearColor(pub [f64; 4]);

/// How exact the calculations of a shader are. In both cases infinities and NaN are what Direct3D says.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Math {
    /// Exactly as written.
    Exact,
    /// The compiler may do them in another order, which big shaders gain a lot from.
    Reordered,
}
/// Compiles a function of a shader.
pub fn compile(source: &str, name: &str) -> Result<Obj, String> {
    compile_with(source, name, Math::Exact)
}
pub fn compile_with(source: &str, name: &str, math: Math) -> Result<Obj, String> {
    let _pool = Pool::new();
    let library = compile_library(source, math)?;
    Obj::owned(msg!(library.0, "newFunctionWithName:", string(name) => Id; Id)).ok_or_else(|| "no such function".into())
}
/// Compiles a function that others call, down to the code of the graphics card. Pipelines then
/// only need to link it.
pub fn compile_visible(source: &str, name: &str) -> Result<Obj, String> {
    const TO_BINARY: usize = 1;
    let _pool = Pool::new();
    let library = compile_library(source, Math::Exact)?;
    let d = new(c"MTLFunctionDescriptor");
    msg!(d.0, "setName:", string(name) => Id; ());
    msg!(d.0, "setOptions:", TO_BINARY => usize; ());
    let mut problem: Id = std::ptr::null_mut();
    Obj::owned(msg!(library.0, "newFunctionWithDescriptor:error:", d.0 => Id, &mut problem => *mut Id; Id)).ok_or_else(|| error(problem))
}
fn compile_library(source: &str, math: Math) -> Result<Obj, String> {
    let _pool = Pool::new();
    let device = device().ok_or("no graphics card")?;
    let options = new(c"MTLCompileOptions");
    // Direct3D has exact rules for infinities and NaN.
    msg!(options.0, "setFastMathEnabled:", false => bool; ());
    // Older versions of macOS only know all or nothing.
    let selector = unsafe { sel_registerName(c"setMathMode:".as_ptr()) };
    if math == Math::Reordered && msg!(options.0, "respondsToSelector:", selector => *const c_void; bool) {
        const KEEPS_INFINITIES: isize = 1;
        const EXACT_FUNCTIONS: isize = 1;
        msg!(options.0, "setMathMode:", KEEPS_INFINITIES => isize; ());
        // The fast functions may return anything for 0, infinities and NaN.
        msg!(options.0, "setMathFloatingPointFunctions:", EXACT_FUNCTIONS => isize; ());
    }
    // The same calculation must give the same position in different shaders.
    msg!(options.0, "setPreserveInvariance:", true => bool; ());
    let mut problem: Id = std::ptr::null_mut();
    let library = Obj::owned(msg!(device, "newLibraryWithSource:options:error:",
        string(source) => Id, options.0 => Id, &mut problem => *mut Id; Id));
    library.ok_or_else(|| error(problem))
}
