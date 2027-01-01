//! Textures and buffers that several devices of one program use, and `IDXGIKeyedMutex`, with which they take turns.
//!
//! All devices here draw with the same Metal device, so they can use the same Metal texture. But each has a queue of its
//! own, and Metal does not keep the order between queues. So devices that share something wait for each other on the
//! graphics card: before new work, for all that the other ones have sent off. See `meet_partners` in the context.
use crate::com::*;
use crate::device::{Device, Owner};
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
    /// Handles of the old kind are only numbers that nobody closes.
    number: usize,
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

impl Shared {
    /// None if the program does not want to share it.
    pub fn new(device: &Device, desc: &Desc, storage: &Storage) -> Option<Arc<Shared>> {
        if desc.misc & (misc::SHARED | misc::KEYED_MUTEX) == 0 {
            return None;
        }
        let contents = match storage {
            Storage::Buffer(memory) => Contents::Buffer(memory.lock().unwrap().clone()),
            Storage::Texture(planes) => Contents::Texture(planes.clone()),
            Storage::Linear(_) => return None,
        };
        let mut numbers = NUMBERS.lock().unwrap();
        let numbers = numbers.get_or_insert_default();
        numbers.retain(|_, shared| shared.strong_count() > 0);
        // Handles of Windows for this look similar. They must not be the same as those of other objects.
        const FIRST: usize = 0x4000_0002;
        const STEP: usize = 0x40;
        let number = (0..).map(|i| FIRST + i * STEP).find(|n| !numbers.contains_key(n))?;
        let shared = Arc::new(Shared {
            desc: *desc, contents, gpus: Mutex::new(vec![device.gpu.clone()]), number, turn: Mutex::default(), released: Condvar::new(),
        });
        numbers.insert(number, Arc::downgrade(&shared));
        Some(shared)
    }
    /// Makes a resource of another device, or of the same one, with the same contents.
    fn open(self: &Arc<Shared>, device: &Ref<Device>) -> Ref<Resource> {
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
        once("a shared resource was not found; those of other processes are not supported".into());
        return E_INVALIDARG;
    };
    let resource = shared.open(device);
    query(from_address::<Resource>(resource.address()), id, out)
}
fn of_any(thing: Option<Arc<dyn Any + Send + Sync>>) -> Option<Arc<Shared>> {
    thing?.downcast().ok()
}
pub unsafe extern "win64" fn OpenSharedResource(this: This<Device>, handle: usize, id: *const Guid, out: *mut usize) -> Hresult {
    let found = NUMBERS.lock().unwrap().as_ref().and_then(|numbers| numbers.get(&handle)?.upgrade());
    give(&this.object(), found, id, out)
}
pub unsafe extern "win64" fn OpenSharedResource1(this: This<Device>, handle: usize, id: *const Guid, out: *mut usize) -> Hresult {
    let found = HOST.get().and_then(|host| (host.shared)(handle));
    give(&this.object(), of_any(found), id, out)
}
pub unsafe extern "win64" fn OpenSharedResourceByName(
    this: This<Device>, name: *const u16, _access: u32, id: *const Guid, out: *mut usize,
) -> Hresult {
    if name.is_null() {
        return E_INVALIDARG;
    }
    let found = HOST.get().and_then(|host| (host.shared_by_name)(&text(name)));
    give(&this.object(), of_any(found), id, out)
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
    let Some(handle) = HOST.get().and_then(|host| (host.share)(shared, name)) else { return DXGI_ERROR_NAME_ALREADY_EXISTS };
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
        while turn.owner.is_some() || turn.key != key {
            let left = end.map(|end| end.saturating_duration_since(Instant::now()));
            if left.is_some_and(|left| left.is_zero()) {
                result = WAIT_TIMEOUT;
                return;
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
    this.owner.device().context().lock().flush();
    *shared.turn.lock().unwrap() = Turn { key, owner: None };
    shared.released.notify_all();
    S_OK
}
