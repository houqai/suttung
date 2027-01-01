//! What the interfaces from ID3D12Device1 to ID3D12Device10 add.
use super::fence::Fence;
use super::list::new_list;
use super::memory::*;
use super::queue::{CreateCommandQueue, QueueDesc};
use super::*;
use crate::metal::Pool;
use crate::HOST;

const DXGI_ERROR_UNSUPPORTED: Hresult = 0x887a_0004;
const DXGI_ERROR_NOT_FOUND: Hresult = 0x887a_0002;

/// D3D12_RESOURCE_DESC1. The addition are three numbers for sampler feedback, which does not
/// exist here. The first one is in the last 4 bytes of the older structure, which it does not use.
#[repr(C)]
pub struct ResourceDesc1 {
    pub desc: ResourceDesc,
    feedback: [u32; 2],
}
narrow::same!(ResourceDesc1);
const _: () = assert!(size_of::<ResourceDesc1>() == 64);
impl ResourceDesc1 {
    pub unsafe fn write(out: *mut ResourceDesc1, desc: &ResourceDesc) {
        const FIRST: usize = 13;
        out.write(ResourceDesc1 { desc: *desc, feedback: [0; 2] });
        (out as *mut u32).add(FIRST).write(0);
    }
}
/// Nobody can ask for protected memory, since CheckFeatureSupport denies it.
pub unsafe extern "win64" fn GetProtectedResourceSession<T: Class>(
    _this: This<T>, _id: *const Guid, out: *mut usize,
) -> Hresult {
    if !out.is_null() {
        *out = 0;
    }
    DXGI_ERROR_NOT_FOUND
}

// --- ID3D12Device1 and ID3D12Device3 ---

/// Sets the event when all fences have their values, or when the first one has.
pub unsafe extern "win64" fn SetEventOnMultipleFenceCompletion(
    _this: This<Device>, fences: narrow::List<This<Fence>>, values: *const u64, count: u32, flags: u32, event: usize,
) -> Hresult {
    const ANY: u32 = 1;
    if fences.is_null() || values.is_null() || count == 0 {
        return E_INVALIDARG;
    }
    let values = std::slice::from_raw_parts(values, count as usize);
    let fences: Vec<_> = list(fences, count).into_iter().flatten().collect();
    if fences.len() != count as usize {
        return E_INVALIDARG;
    }
    // None stands for a fence that has its value already.
    let waits: Vec<_> = fences.iter().zip(values).map(|(fence, value)| fence.values.wait_for(*value, 0)).collect();
    let is_done = move || {
        let mut all = waits.iter().map(|w| w.as_ref().is_none_or(|(event, number)| fence::has_number(event, *number)));
        if flags & ANY != 0 { all.any(|done| done) } else { all.all(|done| done) }
    };
    let wait = move || {
        while !is_done() {
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
    };
    let host = HOST.get().unwrap();
    if event == 0 {
        (host.blocking)(&mut || wait());
    } else {
        std::thread::spawn(move || {
            let _pool = Pool::new();
            wait();
            (host.signal)(event);
        });
    }
    S_OK
}
/// Everything is always in memory, so this is done at once.
pub unsafe extern "win64" fn EnqueueMakeResident(
    _this: This<Device>, _flags: u32, _count: u32, _objects: usize, fence: This<Fence>, value: u64,
) -> Hresult {
    if let Some(fence) = fence.get() {
        fence.signal_now(value);
    }
    S_OK
}

// --- ID3D12Device4 ---

pub unsafe extern "win64" fn CreateCommandList1(
    this: This<Device>, _nodes: u32, kind: u32, _flags: u32, id: *const Guid, out: *mut usize,
) -> Hresult {
    give(new_list(&this.object(), kind, None, false), id, out)
}
pub unsafe extern "win64" fn CreateCommittedResource1(
    this: This<Device>, properties: *const [u32; 5], flags: u32, desc: *const ResourceDesc, state: u32, clear: usize,
    _session: usize, id: *const Guid, out: *mut usize,
) -> Hresult {
    CreateCommittedResource(this, properties, flags, desc, state, clear, id, out)
}
pub unsafe extern "win64" fn CreateHeap1(
    this: This<Device>, desc: *const HeapDesc, _session: usize, id: *const Guid, out: *mut usize,
) -> Hresult {
    CreateHeap(this, desc, id, out)
}
pub unsafe extern "win64" fn GetResourceAllocationInfo1(
    _this: This<Device>, out: *mut [u64; 2], _mask: u32, count: u32, descs: *const ResourceDesc, each: *mut [u64; 3],
) -> *mut [u64; 2] {
    allocation(out, (0..count as usize).map(|i| &*descs.add(i)), each)
}

// --- ID3D12Device5 and ID3D12Device6 ---

/// There are none.
pub unsafe extern "win64" fn EnumerateMetaCommands(_this: This<Device>, count: *mut u32, _descs: usize) -> Hresult {
    if count.is_null() {
        return E_INVALIDARG;
    }
    *count = 0;
    S_OK
}
pub unsafe extern "win64" fn SetBackgroundProcessingMode(
    _this: This<Device>, _mode: u32, _action: u32, event: usize, more: *mut i32,
) -> Hresult {
    if !more.is_null() {
        *more = 0;
    }
    if event != 0 {
        (HOST.get().unwrap().signal)(event);
    }
    S_OK
}

// --- ID3D12Device8 ---

pub unsafe extern "win64" fn GetResourceAllocationInfo2(
    _this: This<Device>, out: *mut [u64; 2], _mask: u32, count: u32, descs: *const ResourceDesc1, each: *mut [u64; 3],
) -> *mut [u64; 2] {
    allocation(out, (0..count as usize).map(|i| &(*descs.add(i)).desc), each)
}
pub unsafe extern "win64" fn CreateCommittedResource2(
    this: This<Device>, properties: *const [u32; 5], flags: u32, desc: *const ResourceDesc1, state: u32, clear: usize,
    _session: usize, id: *const Guid, out: *mut usize,
) -> Hresult {
    CreateCommittedResource(this, properties, flags, desc.cast(), state, clear, id, out)
}
pub unsafe extern "win64" fn CreatePlacedResource1(
    this: This<Device>, heap: This<Heap>, offset: u64, desc: *const ResourceDesc1, state: u32, clear: usize, id: *const Guid,
    out: *mut usize,
) -> Hresult {
    CreatePlacedResource(this, heap, offset, desc.cast(), state, clear, id, out)
}
pub unsafe extern "win64" fn GetCopyableFootprints1(
    this: This<Device>, desc: *const ResourceDesc1, first: u32, count: u32, base: u64, layouts: *mut Footprint, rows: *mut u32,
    row_sizes: *mut u64, total: *mut u64,
) {
    GetCopyableFootprints(this, desc.cast(), first, count, base, layouts, rows, row_sizes, total);
}

// --- ID3D12Device9 and ID3D12Device10 ---

/// macOS has its own cache for shaders.
pub unsafe extern "win64" fn CreateShaderCacheSession(
    _this: This<Device>, _desc: usize, _id: *const Guid, out: *mut usize,
) -> Hresult {
    if !out.is_null() {
        *out = 0;
    }
    DXGI_ERROR_UNSUPPORTED
}
pub unsafe extern "win64" fn CreateCommandQueue1(
    this: This<Device>, desc: *const QueueDesc, _creator: *const Guid, id: *const Guid, out: *mut usize,
) -> Hresult {
    CreateCommandQueue(this, desc, id, out)
}
pub unsafe extern "win64" fn CreateCommittedResource3(
    this: This<Device>, properties: *const [u32; 5], flags: u32, desc: *const ResourceDesc1, layout: u32, clear: usize,
    _session: usize, _formats: u32, _castable: usize, id: *const Guid, out: *mut usize,
) -> Hresult {
    CreateCommittedResource(this, properties, flags, desc.cast(), layout, clear, id, out)
}
pub unsafe extern "win64" fn CreatePlacedResource2(
    this: This<Device>, heap: This<Heap>, offset: u64, desc: *const ResourceDesc1, layout: u32, clear: usize, _formats: u32,
    _castable: usize, id: *const Guid, out: *mut usize,
) -> Hresult {
    CreatePlacedResource(this, heap, offset, desc.cast(), layout, clear, id, out)
}
