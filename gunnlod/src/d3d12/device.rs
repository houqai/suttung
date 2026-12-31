//! The device, which makes all other objects.
use super::*;
use super::debug::*;
use super::{descriptors::*, fence::*, list::*, memory::*, newer::*, pipeline::*, queue::*, rays::*, root::*, state_object::*, tiles::*};
use crate::dxgi::{Adapter, LUID};
use crate::metal::{self, Obj};
use crate::state::{Code, SamplerDesc};
use crate::{device, once};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

const ID3D12_DEVICE: Guid = guid(0x189819f1, 0x1db6, 0x4b57, 0xbe54_1821339b85f7);
const ID3D12_DEVICE1: Guid = guid(0x77acce80, 0x638e, 0x4e65, 0x8895_c1f23386863e);
const ID3D12_DEVICE2: Guid = guid(0x30baa41e, 0xb15b, 0x475c, 0xa0bb_1af5c5b64328);
const ID3D12_DEVICE3: Guid = guid(0x81dadc15, 0x2bad, 0x4392, 0x93c5_101345c4aa98);
const ID3D12_DEVICE4: Guid = guid(0xe865df17, 0xa9ee, 0x46f9, 0xa463_3098315aa2e5);
const ID3D12_DEVICE5: Guid = guid(0x8b4f173b, 0x2fea, 0x4b80, 0x8f58_4307191ab95d);
const ID3D12_DEVICE6: Guid = guid(0xc70b221b, 0x40e4, 0x4a17, 0x89af_025a0727a6dc);
const ID3D12_DEVICE7: Guid = guid(0x5c014b53, 0x68a1, 0x4b9b, 0x8bd1_dd6046b9358b);
const ID3D12_DEVICE8: Guid = guid(0x9218e6bb, 0xf944, 0x4f7e, 0xa75c_b1b2c7b701f3);
const ID3D12_DEVICE9: Guid = guid(0x4c80e962, 0xf032, 0x4f60, 0xbc9e_ebc2cfa1d83c);
const ID3D12_DEVICE10: Guid = guid(0x517f8718, 0xaa66, 0x49f9, 0xb02b_a7ab89c06031);
const DXGI_ERROR_UNSUPPORTED: Hresult = 0x887a_0004;
const LEVEL_11_0: u32 = 0xb000;
/// Only reserved resources are missing for this one.
const LEVEL_12_0: u32 = 0xc000;

pub struct Device {
    /// The length and two different hashes of the bytes. Programs use a shader in many pipelines.
    codes: Mutex<HashMap<(usize, u64, u64), Arc<Code>>>,
    samplers: Mutex<HashMap<[u32; 13], Obj>>,
    /// What descriptors of samplers refer to, since they have no resource.
    pub nothing: Arc<Body>,
    pub(crate) debug: Mutex<DebugState>,
    is_removed: AtomicBool,
}
impl Class for Device {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Device, "ID3D12Device"; [ID3D12_DEVICE, ID3D12_DEVICE1, ID3D12_DEVICE2, ID3D12_DEVICE3, ID3D12_DEVICE4,
            ID3D12_DEVICE5, ID3D12_DEVICE6, ID3D12_DEVICE7, ID3D12_DEVICE8, ID3D12_DEVICE9, ID3D12_DEVICE10, ID3D12_OBJECT] {
            (get_private::<Device>) (set_private::<Device>) (set_private_interface::<Device>) (SetName::<Device>)
            GetNodeCount CreateCommandQueue CreateCommandAllocator CreateGraphicsPipelineState CreateComputePipelineState
            CreateCommandList CheckFeatureSupport CreateDescriptorHeap GetDescriptorHandleIncrementSize CreateRootSignature
            CreateConstantBufferView CreateShaderResourceView CreateUnorderedAccessView CreateRenderTargetView
            CreateDepthStencilView CreateSampler CopyDescriptors CopyDescriptorsSimple GetResourceAllocationInfo
            GetCustomHeapProperties CreateCommittedResource CreateHeap CreatePlacedResource CreateReservedResource
            "CreateSharedHandle" "OpenSharedHandle" "OpenSharedHandleByName" MakeResident Evict CreateFence
            GetDeviceRemovedReason GetCopyableFootprints CreateQueryHeap SetStablePowerState CreateCommandSignature
            GetResourceTiling GetAdapterLuid
            CreatePipelineLibrary SetEventOnMultipleFenceCompletion SetResidencyPriority
            CreatePipelineState
            OpenExistingHeapFromAddress OpenExistingHeapFromFileMapping EnqueueMakeResident
            CreateCommandList1 "CreateProtectedResourceSession" CreateCommittedResource1 CreateHeap1 CreateReservedResource1
            GetResourceAllocationInfo1
            "CreateLifetimeTracker" RemoveDevice EnumerateMetaCommands "EnumerateMetaCommandParameters" "CreateMetaCommand"
            CreateStateObject GetRaytracingAccelerationStructurePrebuildInfo CheckDriverMatchingIdentifier
            SetBackgroundProcessingMode
            AddToStateObject "CreateProtectedResourceSession1"
            GetResourceAllocationInfo2 CreateCommittedResource2 CreatePlacedResource1
            "CreateSamplerFeedbackUnorderedAccessView" GetCopyableFootprints1
            CreateShaderCacheSession ShaderCacheControl CreateCommandQueue1
            CreateCommittedResource3 CreatePlacedResource2 CreateReservedResource2
        }
        [ID3D12_DEBUG_DEVICE, ID3D12_DEBUG_DEVICE2] {
            DebugDeviceSetFeatureMask DebugDeviceGetFeatureMask DebugDeviceReportLive
            DebugDeviceSetParameter DebugDeviceGetParameter
        }
        [ID3D12_DEBUG_DEVICE1] {
            DebugDeviceSetParameter DebugDeviceGetParameter DebugDeviceReportLive
        }
        [ID3D12_INFO_QUEUE, ID3D12_INFO_QUEUE1] {
            InfoQueueSetMessageCountLimit InfoQueueClearStoredMessages InfoQueueGetMessage
            InfoQueueGetNumMessagesAllowedByStorageFilter InfoQueueGetNumMessagesDeniedByStorageFilter
            InfoQueueGetNumStoredMessages InfoQueueGetNumStoredMessagesAllowedByRetrievalFilter
            InfoQueueGetNumMessagesDiscardedByMessageCountLimit InfoQueueGetMessageCountLimit
            InfoQueueAddStorageFilterEntries InfoQueueGetStorageFilter InfoQueueClearStorageFilter
            InfoQueuePushEmptyStorageFilter InfoQueuePushCopyOfStorageFilter InfoQueuePushStorageFilter
            InfoQueuePopStorageFilter InfoQueueGetStorageFilterStackSize InfoQueueAddRetrievalFilterEntries
            InfoQueueGetRetrievalFilter InfoQueueClearRetrievalFilter InfoQueuePushEmptyRetrievalFilter
            InfoQueuePushCopyOfRetrievalFilter InfoQueuePushRetrievalFilter InfoQueuePopRetrievalFilter
            InfoQueueGetRetrievalFilterStackSize InfoQueueAddMessage InfoQueueAddApplicationMessage
            InfoQueueSetBreakOnCategory InfoQueueSetBreakOnSeverity InfoQueueSetBreakOnID
            InfoQueueGetBreakOnCategory InfoQueueGetBreakOnSeverity InfoQueueGetBreakOnID
            InfoQueueSetMuteDebugOutput InfoQueueGetMuteDebugOutput InfoQueueRegisterMessageCallback
            InfoQueueUnregisterMessageCallback
        }
        )
    }
}
impl Device {
    /// The shader with these bytes, which `make` only reads the first time.
    pub fn code(&self, bytes: &[u8], make: impl FnOnce() -> Result<Code, Hresult>) -> Result<Arc<Code>, Hresult> {
        let hash = |start: u8| {
            let mut hasher = DefaultHasher::new();
            (start, bytes).hash(&mut hasher);
            hasher.finish()
        };
        let key = (bytes.len(), hash(0), hash(1));
        if let Some(code) = self.codes.lock().unwrap().get(&key) {
            return Ok(code.clone());
        }
        let code = Arc::new(make()?);
        Ok(self.codes.lock().unwrap().entry(key).or_insert(code).clone())
    }
    pub fn sampler(&self, desc: &SamplerDesc) -> Option<Obj> {
        if !desc.is_valid() {
            return None;
        }
        let key = unsafe { std::mem::transmute::<SamplerDesc, [u32; 13]>(*desc) };
        let mut samplers = self.samplers.lock().unwrap();
        if let Some(sampler) = samplers.get(&key) {
            return Some(sampler.clone());
        }
        let sampler = desc.object(metal::device()?)?;
        samplers.insert(key, sampler.clone());
        Some(sampler)
    }
}

unsafe extern "win64" fn GetNodeCount(_this: This<Device>) -> u32 {
    1
}
unsafe extern "win64" fn GetCustomHeapProperties(
    _this: This<Device>, out: *mut [u32; 5], _node: u32, kind: u32,
) -> *mut [u32; 5] {
    const CUSTOM: u32 = 4;
    // Not reachable for the processor, write-combined, and written back.
    let page = match kind {
        1 => 1,
        2 => 2,
        _ => 3,
    };
    const SYSTEM_MEMORY: u32 = 1;
    const VIDEO_MEMORY: u32 = 2;
    *out = [CUSTOM, page, if kind == 1 { VIDEO_MEMORY } else { SYSTEM_MEMORY }, 1, 1];
    out
}
// Everything is always in memory.
unsafe extern "win64" fn MakeResident(_this: This<Device>, _count: u32, _objects: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn Evict(_this: This<Device>, _count: u32, _objects: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn SetResidencyPriority(_this: This<Device>, _count: u32, _objects: usize, _priorities: usize) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetDeviceRemovedReason(this: This<Device>) -> Hresult {
    const DXGI_ERROR_DEVICE_REMOVED: Hresult = 0x887a_0005_u32 as Hresult;
    if this.is_removed.load(SeqCst) { DXGI_ERROR_DEVICE_REMOVED } else { S_OK }
}
/// Programs test with this what they do about a lost graphics card. Ours goes on working.
unsafe extern "win64" fn RemoveDevice(this: This<Device>) {
    this.is_removed.store(true, SeqCst);
}
/// macOS looks after its cache of shaders itself.
unsafe extern "win64" fn ShaderCacheControl(_this: This<Device>, _kinds: u32, _control: u32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn SetStablePowerState(_this: This<Device>, _on: i32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetAdapterLuid(_this: This<Device>, out: *mut u64) -> *mut u64 {
    *out = LUID;
    out
}
unsafe extern "win64" fn CheckFeatureSupport(_this: This<Device>, feature: u32, out: *mut u32, len: u32) -> Hresult {
    let Some(gpu) = metal::device() else { return E_FAIL };
    if out.is_null() {
        return E_INVALIDARG;
    }
    let words = len as usize / 4;
    let data = std::slice::from_raw_parts_mut(out, words);
    const FEATURE_LEVELS: u32 = 2;
    // Structures of numbers, in the order of the header.
    let answer: &[u32] = match (feature, &mut *data) {
        // Resources can be bound freely, and heaps can have all kinds of them.
        (0, _) if has_tiles() => &[1, 0, 0, 2, 3, 0, 1, 0, 0, 40, 0, 0, 0, 1, 2],
        (0, _) => &[1, 0, 0, 0, 3, 0, 1, 0, 0, 40, 0, 0, 0, 1, 2],
        (1, _) => &[0, 0, 0, 0],
        (FEATURE_LEVELS, [count, _, low, high, most, ..]) => {
            let levels = (u64::from(*low) | u64::from(*high) << 32) as *const u32;
            if *count == 0 || levels.is_null() {
                return E_INVALIDARG;
            }
            let all = std::slice::from_raw_parts(levels, *count as usize);
            let Some(best) = all.iter().copied().filter(|l| *l <= LEVEL_12_0).max() else { return E_INVALIDARG };
            *most = best;
            return S_OK;
        }
        (3, [dxgi, first, second]) => {
            (*first, *second) = device::support(gpu, *dxgi);
            return if *first == 0 { E_FAIL } else { S_OK };
        }
        (4, [dxgi, samples, _flags, levels]) => {
            *levels = device::supports_samples(gpu, *dxgi, *samples) as u32;
            return S_OK;
        }
        (5, [dxgi, count]) => {
            if crate::format::format(*dxgi).is_none() {
                return E_INVALIDARG;
            }
            *(count as *mut u32 as *mut u8) = planes(*dxgi) as u8;
            return S_OK;
        }
        (6, _) => &[40, 40],
        (7, [model]) => {
            // Without residency sets, shaders cannot choose descriptors.
            const MODEL_5_1: u32 = 0x51;
            const MODEL_6_6: u32 = 0x66;
            *model = (*model).min(if has_reachable() { MODEL_6_6 } else { MODEL_5_1 });
            return S_OK;
        }
        // Waves of 32 threads, whose total number is a guess, and whole numbers of 64 bits.
        (8, _) if has_reachable() => &[1, 32, 32, 1024, 0, 1],
        (8, _) => &[0, 0, 0, 0, 0, 0],
        (12, [version]) => {
            const VERSION_1_1: u32 = 2;
            *version = (*version).min(VERSION_1_1);
            return S_OK;
        }
        (16, _) => &[0, 0, 0, 0, 0],
        // Depth bounds, but no other places of samples.
        (18, _) => if metal::has_depth_bounds() { &[1, 0] } else { &[0, 0] },
        (19, _) => &[0],
        (20, [_kind, _priority, supported]) => {
            *supported = 1;
            return S_OK;
        }
        // WriteBufferImmediate works in lists for drawing, computing and copying.
        (21, _) => &[0, 0, 1 | 4 | 8, 0, 0],
        (22, _) => &[1], // heaps in memory of the program
        // The last one: numbers of 16 bits.
        (23, _) => if has_reachable() { &[0, 0, 1] } else { &[0, 0, 0] },
        (27, _) => if has_rays() { &[0, 0, 11] } else { &[0, 0, 0] },
        (30, _) => &[0, 0, 0, 0, 0],
        (32, _) => if has_mesh_shaders() { &[10, 0] } else { &[0, 0] },
        (36, _) => &[1], // sizes of compressed textures that are no multiple of 4
        // Atomic functions with 64 bits, also on textures and in the memory of a group.
        (37, _) => if metal::has_long_atomics() { &[0, 0, 1, 1, 0, 0] } else { &[0, 0, 0, 0, 0, 0] },
        (39, _) => &[0, 0],
        // The same for resources out of the heap.
        (40, _) => if metal::has_long_atomics() { &[1] } else { &[0] },
        // The newer kind of barriers.
        (41, _) => &[0, 1, 0],
        (42, _) => &[0, 0, 0, 0, 0, 0],
        (43, _) => &[0, 0, 0],
        (44, _) => &[0, 0],
        (45, _) => &[0, 0],
        (46, _) => &[0, 0],
        (47, _) => &[1],
        // Without targets only one sample. Then the largest heaps: samplers twice, and views.
        (48, _) => &[0, 1, 0, 0, 0, 0, 2048, 2048, 1_000_000, 0],
        (49, _) => &[0, 0],
        // No work graphs, and the first tier of indirect commands.
        (53, _) => &[0, 10, 0, 0],
        (54, _) => &[0],
        _ => return E_INVALIDARG,
    };
    if words != answer.len() {
        return E_INVALIDARG;
    }
    // The number of the node belongs to the program.
    let first = if matches!(feature, 1 | 16) { 1 } else { 0 };
    data[first..].copy_from_slice(&answer[first..]);
    S_OK
}

pub unsafe extern "win64" fn D3D12CreateDevice(
    _adapter: This<Adapter>, level: u32, id: *const Guid, out: *mut usize,
) -> Hresult {
    if !out.is_null() {
        *out = 0;
    }
    if metal::device().is_none() || !(LEVEL_11_0..=LEVEL_12_0).contains(&level) {
        if level > LEVEL_12_0 {
            return DXGI_ERROR_UNSUPPORTED;
        }
        once("there is no graphics card for Metal, or the program wants a wrong feature level".into());
        return E_INVALIDARG;
    }
    let Some(nothing) = Block::new(256).map(|block| Body::hidden(block, 256)) else { return E_OUTOFMEMORY };
    let device = Device {
        codes: Mutex::default(),
        samplers: Mutex::default(),
        nothing,
        debug: Mutex::new(DebugState::default()),
        is_removed: AtomicBool::new(false),
    };
    give(Ref::new(device), id, out)
}
pub unsafe extern "win64" fn D3D12GetDebugInterface(id: *const Guid, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    give(Ref::new(Debug), id, out)
}
