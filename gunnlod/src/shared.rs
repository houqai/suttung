//! Textures and buffers that several devices use, and `IDXGIKeyedMutex`, with which they take turns.
//!
//! All devices here draw with the same Metal device, so they can use the same Metal texture. But each has a queue of its
//! own, and Metal does not keep the order between queues. So devices that share something wait for each other on the
//! graphics card: before new work, for all that the other ones have sent off. See `meet_partners` in the context.
//!
//! What other processes can open is in an IOSurface, see `global`. Devices of different processes do not wait for each
//! other. As in Windows, programs have to do that themselves, or use `IDXGIKeyedMutex`.
use crate::com::*;
use crate::device::{Device, Owner};
use crate::global::{Global, Name};
use crate::memory::{Gpu, Memory};
use crate::metal::Obj;
use crate::resource::*;
use crate::{once, HOST};
use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

pub const IDXGI_RESOURCE: Guid = guid(0x035f3ab4, 0x482e, 0x4e50, 0xb41f_8a7f8bd8960b);
pub const IDXGI_RESOURCE1: Guid = guid(0x30961379, 0x4609, 0x4a41, 0x998e_54fe567ee0c1);
pub const IDXGI_KEYED_MUTEX: Guid = guid(0x9d8e1289, 0xd7b3, 0x465f, 0x8126_250e349af85d);

const DXGI_ERROR_INVALID_CALL: Hresult = 0x887a_0001;
const DXGI_ERROR_NAME_ALREADY_EXISTS: Hresult = 0x887a_002c;

enum Contents {
    Buffer(Memory),
    Texture(Vec<Obj>),
}
/// What the resources of all devices have in common.
pub struct Shared {
    desc: Desc,
    contents: Contents,
    /// Of all devices that have opened it.
    gpus: Mutex<Vec<Arc<Gpu>>>,
    /// Handles of the old kind are only numbers that nobody closes. They are the same in all processes.
    number: usize,
    /// The memory, if other processes can open it.
    global: Option<Global>,
    turn: Mutex<Turn>,
    released: Condvar,
}
// The objects of Metal may be used on all threads.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}
/// Who may use it. At first this is whoever asks with the key 0.
#[derive(Default)]
struct Turn {
    key: u64,
    /// The address of the resource that has it at the moment.
    owner: Option<usize>,
}
static NUMBERS: Mutex<Option<HashMap<usize, Weak<Shared>>>> = Mutex::new(None);

// Handles of Windows for this look similar. They must not be the same as those of other objects.
const FIRST: usize = 0x4000_0002;
const FIRST_OF_PROCESS: usize = 0x4000_0022;
const STEP: usize = 0x40;
/// The number of an IOSurface is in the handle, as long as it fits into 32 bits.
fn number_of(surface: u32) -> Option<usize> {
    const MOST: u32 = 1 << 24;
    (surface < MOST).then_some(FIRST + surface as usize * STEP)
}
fn surface_of(number: usize) -> Option<u32> {
    let offset = number.checked_sub(FIRST)?;
    (offset % STEP == 0).then(|| u32::try_from(offset / STEP).ok())?
}

impl Shared {
    /// `number` is the handle if another process has made it.
    pub fn new(
        gpu: &Arc<Gpu>, desc: &Desc, storage: &Storage, global: Option<Global>, number: Option<usize>,
    ) -> Option<Arc<Shared>> {
        let contents = match storage {
            Storage::Buffer(memory) => Contents::Buffer(memory.lock().unwrap().clone()),
            Storage::Texture(planes) => Contents::Texture(planes.clone()),
            Storage::Linear(_) => return None,
        };
        let mut numbers = NUMBERS.lock().unwrap();
        let numbers = numbers.get_or_insert_default();
        numbers.retain(|_, shared| shared.strong_count() > 0);
        let number = number.or_else(|| number_of(global.as_ref()?.id()))
            .or_else(|| (0..).map(|i| FIRST_OF_PROCESS + i * STEP).find(|n| !numbers.contains_key(n)))?;
        let shared = Arc::new(Shared {
            desc: *desc, contents, gpus: Mutex::new(vec![gpu.clone()]), number, global, turn: Mutex::default(),
            released: Condvar::new(),
        });
        numbers.insert(number, Arc::downgrade(&shared));
        Some(shared)
    }
    /// What belongs to a handle, which may be from another process.
    pub fn find(number: usize, device: &Device) -> Option<Arc<Shared>> {
        let known = NUMBERS.lock().unwrap().as_ref().and_then(|numbers| numbers.get(&number)?.upgrade());
        if known.is_some() {
            return known;
        }
        let (global, desc) = Global::open(surface_of(number)?)?;
        let storage = storage_in(&global, &device.gpu, &desc)?;
        Shared::new(&device.gpu, &desc, &storage, Some(global), Some(number))
    }
    pub fn number(&self) -> usize {
        self.number
    }
    pub fn desc(&self) -> &Desc {
        &self.desc
    }
    /// Makes a resource of another device, or of the same one, with the same contents.
    pub fn open(self: &Arc<Shared>, device: &Ref<Device>) -> Ref<Resource> {
        {
            let mut gpus = self.gpus.lock().unwrap();
            if !gpus.iter().any(|gpu| Arc::ptr_eq(gpu, &device.gpu)) {
                gpus.iter().for_each(|gpu| Gpu::share(gpu, &device.gpu));
                gpus.push(device.gpu.clone());
            }
        }
        let storage = match &self.contents {
            Contents::Buffer(memory) => Storage::Buffer(Mutex::new(memory.clone())),
            Contents::Texture(planes) => Storage::Texture(planes.clone()),
        };
        Ref::new(Resource::new(Owner::new(device), self.desc, storage, Some(self.clone())))
    }
}

// --- Handles ---

unsafe fn give(device: &Ref<Device>, shared: Option<Arc<Shared>>, id: *const Guid, out: *mut usize) -> Hresult {
    if out.is_null() || id.is_null() {
        return E_INVALIDARG;
    }
    *out = 0;
    let Some(shared) = shared else {
        once("a shared resource was not found; other processes only share flat textures without depth, and buffers".into());
        return E_INVALIDARG;
    };
    let resource = shared.open(device);
    query(from_address::<Resource>(resource.address()), id, out)
}
/// What a handle of the newer kind stands for. It has the name until the program closes it.
struct Handle {
    shared: Arc<Shared>,
    _name: Option<Name>,
}
fn of_any(thing: Option<Arc<dyn Any + Send + Sync>>) -> Option<Arc<Shared>> {
    Some(thing?.downcast::<Handle>().ok()?.shared.clone())
}
/// The handle that another process can use for the same thing, if this is a resource.
pub fn handle_elsewhere(thing: Arc<dyn Any + Send + Sync>) -> Option<usize> {
    let shared = of_any(Some(thing))?;
    shared.global.is_some().then_some(shared.number)
}
pub unsafe extern "win64" fn OpenSharedResource(this: This<Device>, handle: usize, id: *const Guid, out: *mut usize) -> Hresult {
    let found = Shared::find(handle, &this).filter(|shared| shared.desc.misc & misc::SHARED_NT_HANDLE == 0);
    give(&this.object(), found, id, out)
}
pub unsafe extern "win64" fn OpenSharedResource1(this: This<Device>, handle: usize, id: *const Guid, out: *mut usize) -> Hresult {
    let found = HOST.get().and_then(|host| (host.shared)(handle));
    // Another process may have put the handle into this one.
    let found = of_any(found).or_else(|| Shared::find(handle, &this).filter(|s| s.desc.misc & misc::SHARED_NT_HANDLE != 0));
    give(&this.object(), found, id, out)
}
pub unsafe extern "win64" fn OpenSharedResourceByName(
    this: This<Device>, name: *const u16, _access: u32, id: *const Guid, out: *mut usize,
) -> Hresult {
    if name.is_null() {
        return E_INVALIDARG;
    }
    let name = text(name);
    let found = HOST.get().and_then(|host| (host.shared_by_name)(&name));
    let found = of_any(found).or_else(|| Shared::find(number_of(Name::find(&name)?)?, &this));
    give(&this.object(), found, id, out)
}
unsafe fn text(name: *const u16) -> String {
    let len = (0..).take_while(|i| *name.add(*i) != 0).count();
    String::from_utf16_lossy(std::slice::from_raw_parts(name, len))
}

// --- IDXGIResource ---

pub unsafe extern "win64" fn GetSharedHandle(this: This<Resource>, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = 0;
    // With that flag only the newer function gives handles.
    match &this.shared {
        Some(shared) if this.desc.misc & misc::SHARED_NT_HANDLE == 0 => *out = shared.number,
        _ => return E_INVALIDARG,
    }
    S_OK
}
pub unsafe extern "win64" fn GetUsage(this: This<Resource>, out: *mut u32) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    const SHADER_INPUT: u32 = 0x10;
    const TARGET: u32 = 0x20;
    const UNORDERED_ACCESS: u32 = 0x400;
    let bound = [(bind::SHADER_RESOURCE, SHADER_INPUT), (bind::RENDER_TARGET, TARGET), (bind::UNORDERED_ACCESS, UNORDERED_ACCESS)];
    *out = bound.iter().filter(|(bind, _)| this.desc.bind & bind != 0).map(|(_, usage)| usage).sum();
    S_OK
}
pub unsafe extern "win64" fn SetPriority(this: This<Resource>, priority: u32) -> Hresult {
    SetEvictionPriority(this, priority);
    S_OK
}
pub unsafe extern "win64" fn GetPriority(this: This<Resource>, out: *mut u32) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = GetEvictionPriority(this);
    S_OK
}
pub unsafe extern "win64" fn CreateSharedHandle(
    this: This<Resource>, _security: usize, _access: u32, name: *const u16, out: *mut usize,
) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    *out = 0;
    let Some(shared) = this.shared.clone().filter(|_| this.desc.misc & misc::SHARED_NT_HANDLE != 0) else { return E_INVALIDARG };
    let name = (!name.is_null()).then(|| text(name));
    let Some(host) = HOST.get() else { return E_FAIL };
    if name.as_ref().is_some_and(|name| (host.shared_by_name)(name).is_some()) {
        return DXGI_ERROR_NAME_ALREADY_EXISTS;
    }
    let for_others = match (&name, &shared.global) {
        (Some(name), Some(global)) => match Name::new(name, global) {
            Some(name) => Some(name),
            None => return DXGI_ERROR_NAME_ALREADY_EXISTS,
        },
        _ => None,
    };
    let Some(handle) = (host.share)(Arc::new(Handle { shared, _name: for_others }), name) else {
        return DXGI_ERROR_NAME_ALREADY_EXISTS;
    };
    *out = handle;
    S_OK
}

// --- IDXGIKeyedMutex ---

pub unsafe extern "win64" fn AcquireSync(this: This<Resource>, key: u64, ms: u32) -> Hresult {
    const INFINITE: u32 = u32::MAX;
    const WAIT_TIMEOUT: Hresult = 0x102;
    let Some(shared) = this.shared.clone() else { return E_FAIL };
    let me = this.object().address();
    let end = (ms != INFINITE).then(|| Instant::now() + Duration::from_millis(ms.into()));
    let mut result = S_OK;
    let mut wait = || {
        let mut turn = shared.turn.lock().unwrap();
        if turn.owner == Some(me) {
            result = DXGI_ERROR_INVALID_CALL;
            return;
        }
        // Other processes only change the memory, and nobody tells this one.
        const PAUSE: Duration = Duration::from_micros(500);
        let global = shared.global.as_ref();
        while turn.owner.is_some() || !global.map_or(turn.key == key, |global| global.take(key)) {
            let mut left = end.map(|end| end.saturating_duration_since(Instant::now()));
            if left.is_some_and(|left| left.is_zero()) {
                result = WAIT_TIMEOUT;
                return;
            }
            if global.is_some() {
                left = Some(left.map_or(PAUSE, |left| left.min(PAUSE)));
            }
            turn = match left {
                Some(left) => shared.released.wait_timeout(turn, left).unwrap().0,
                None => shared.released.wait(turn).unwrap(),
            };
        }
        turn.owner = Some(me);
    };
    match HOST.get() {
        Some(host) => (host.blocking)(&mut wait),
        None => wait(),
    }
    result
}
pub unsafe extern "win64" fn ReleaseSync(this: This<Resource>, key: u64) -> Hresult {
    let Some(shared) = this.shared.clone() else { return E_FAIL };
    let me = this.object().address();
    if shared.turn.lock().unwrap().owner != Some(me) {
        return DXGI_ERROR_INVALID_CALL;
    }
    // What this device has drawn must be on its way before another one goes on.
    let _pool = crate::metal::Pool::new();
    let device = this.owner.device();
    device.context().lock().flush();
    if let Some(global) = shared.global.as_ref() {
        if global.is_open_elsewhere() {
            // Devices of other processes do not wait for the work of this one.
            device.gpu.wait(device.gpu.open.load(std::sync::atomic::Ordering::SeqCst) - 1);
        }
        global.release(key);
    }
    *shared.turn.lock().unwrap() = Turn { key, owner: None };
    shared.released.notify_all();
    S_OK
}
