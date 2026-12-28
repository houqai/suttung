//! The device, which makes all other objects.
use super::*;
use super::{descriptors::*, fence::*, list::*, memory::*, pipeline::*, queue::*, root::*};
use crate::dxgi::{Adapter, LUID};
use crate::metal::{self, Obj};
use crate::state::{Code, SamplerDesc};
use crate::{device, once};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};

const ID3D12_DEVICE: Guid = guid(0x189819f1, 0x1db6, 0x4b57, 0xbe54_1821339b85f7);
const ID3D12_DEVICE1: Guid = guid(0x77acce80, 0x638e, 0x4e65, 0x8895_c1f23386863e);
const DXGI_ERROR_UNSUPPORTED: Hresult = 0x887a_0004;
const DXGI_ERROR_SDK_COMPONENT_MISSING: Hresult = 0x887a_002d;
const LEVEL_11_0: u32 = 0xb000;

pub struct Device {
    /// The length and two different hashes of the bytes. Programs use a shader in many pipelines.
    codes: Mutex<HashMap<(usize, u64, u64), Arc<Code>>>,
    samplers: Mutex<HashMap<[u32; 13], Obj>>,
    /// What descriptors of samplers refer to, since they have no resource.
    pub nothing: Arc<Body>,
}
impl Class for Device {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Device, "ID3D12Device"; [ID3D12_DEVICE, ID3D12_DEVICE1, ID3D12_OBJECT] {
            (get_private::<Device>) (set_private::<Device>) (set_private_interface::<Device>) (SetName::<Device>)
            GetNodeCount CreateCommandQueue CreateCommandAllocator CreateGraphicsPipelineState CreateComputePipelineState
            CreateCommandList CheckFeatureSupport CreateDescriptorHeap GetDescriptorHandleIncrementSize CreateRootSignature
            CreateConstantBufferView CreateShaderResourceView CreateUnorderedAccessView CreateRenderTargetView
            CreateDepthStencilView CreateSampler CopyDescriptors CopyDescriptorsSimple GetResourceAllocationInfo
            GetCustomHeapProperties CreateCommittedResource CreateHeap CreatePlacedResource "CreateReservedResource"
            "CreateSharedHandle" "OpenSharedHandle" "OpenSharedHandleByName" MakeResident Evict CreateFence
            GetDeviceRemovedReason GetCopyableFootprints CreateQueryHeap SetStablePowerState CreateCommandSignature
            "GetResourceTiling" GetAdapterLuid
            CreatePipelineLibrary "SetEventOnMultipleFenceCompletion" SetResidencyPriority
        })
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
unsafe extern "win64" fn GetDeviceRemovedReason(_this: This<Device>) -> Hresult {
    S_OK
}
unsafe extern "win64" fn SetStablePowerState(_this: This<Device>, _on: i32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetAdapterLuid(_this: This<Device>, out: *mut u64) -> *mut u64 {
    *out = LUID;
    out
}
/// This is what graphics cards without such libraries answer.
unsafe extern "win64" fn CreatePipelineLibrary(
    _this: This<Device>, _data: *const u8, _len: usize, _id: *const Guid, out: *mut usize,
) -> Hresult {
    if !out.is_null() {
        *out = 0;
    }
    DXGI_ERROR_UNSUPPORTED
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
        (0, _) => &[0, 0, 0, 0, 3, 0, 1, 0, 0, 40, 0, 0, 0, 1, 2],
        (1, _) => &[0, 0, 0, 0],
        (FEATURE_LEVELS, [count, _, low, high, most, ..]) => {
            let levels = (u64::from(*low) | u64::from(*high) << 32) as *const u32;
            if *count == 0 || levels.is_null() {
                return E_INVALIDARG;
            }
            let all = std::slice::from_raw_parts(levels, *count as usize);
            let Some(best) = all.iter().copied().filter(|l| *l <= LEVEL_11_0).max() else { return E_INVALIDARG };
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
        (18, _) => &[0, 0],
        (19, _) => &[0],
        (20, [_kind, _priority, supported]) => {
            *supported = 1;
            return S_OK;
        }
        (21, _) => &[0, 0, 0, 0, 0],
        (22, _) => &[0],
        // The last one: numbers of 16 bits.
        (23, _) => if has_reachable() { &[0, 0, 1] } else { &[0, 0, 0] },
        (27, _) => &[0, 0, 0],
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
    if metal::device().is_none() || !(LEVEL_11_0..=LEVEL_11_0).contains(&level) {
        if level > LEVEL_11_0 {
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
    };
    give(Ref::new(device), id, out)
}
/// There is no debug layer, as on computers without the tools for developers.
pub unsafe extern "win64" fn D3D12GetDebugInterface(_id: *const Guid, out: *mut usize) -> Hresult {
    if !out.is_null() {
        *out = 0;
    }
    DXGI_ERROR_SDK_COMPONENT_MISSING
}
