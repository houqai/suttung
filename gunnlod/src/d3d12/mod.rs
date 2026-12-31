//! Direct3D 12.
//!
//! Command lists only note what the program wants. A queue turns them into commands of Metal
//! when the program executes them, since only then the contents of descriptors are final.
mod descriptors;
mod debug;
mod device;
mod direct;
mod fence;
mod list;
mod memory;
mod newer;
mod pipeline;
mod player;
mod queue;
mod rays;
mod root;
mod state_object;
mod tiles;

pub use device::{D3D12CreateDevice, D3D12GetDebugInterface, Device};
pub use memory::Resource;
pub use queue::{Queue, ID3D12_COMMAND_QUEUE};
pub use root::{D3D12SerializeRootSignature, D3D12SerializeVersionedRootSignature};

use crate::com::*;

/// Whether reserved resources can exist, and shaders can see which of their tiles are mapped.
pub(crate) fn supports_tiles() -> bool {
    tiles::has_tiles()
}

const ID3D12_OBJECT: Guid = guid(0xc4fec28f, 0x7966, 0x4e95, 0x9f94_f431cb56c3b8);
const ID3D12_DEVICE_CHILD: Guid = guid(0x905db94b, 0xa00c, 0x4140, 0x9df5_2b64ca9ea357);
const ID3D12_PAGEABLE: Guid = guid(0x63ee58fb, 0x1268, 0x4835, 0x86da_f008ce62f0d6);
const ID3D_BLOB: Guid = guid(0x8ba5fb08, 0x5195, 0x40e2, 0xac58_0d989c3a0102);

/// What all objects of a device have.
trait Child: Class {
    fn device(&self) -> &Back<Device>;
    /// Only count objects that the application still references. Holding a reference
    /// here would keep the device alive after the last application release.
    fn track(&self, yes: bool, id: u32, name: &'static str) where Self: Sized {
        // Programs make and release objects from many threads at once, so only the debug layer pays for the list.
        if !debug::lists_objects() {
            return self.device().used(yes);
        }
        let device = self.device().get();
        self.device().used(yes);
        let address = self as *const Self as usize;
        let mut state = device.debug.lock().unwrap();
        if yes {
            state.live.insert(address, (id, name));
        } else {
            state.live.remove(&address);
        }
    }
}
unsafe extern "win64" fn GetDevice<T: Child>(this: This<T>, id: *const Guid, out: *mut usize) -> Hresult {
    query(from_address::<Device>(this.device().get().address()), id, out)
}
/// Names only help with looking into problems.
unsafe extern "win64" fn SetName<T: Class>(_this: This<T>, _name: *const u16) -> Hresult {
    S_OK
}
/// Hands a new object to the program. Without a place for it, the program only wants to know
/// whether it could be made.
unsafe fn give<T: Class>(object: Ref<T>, id: *const Guid, out: *mut usize) -> Hresult {
    if out.is_null() {
        return S_FALSE;
    }
    query(from_address::<T>(object.address()), id, out)
}

/// Some bytes that the program gets.
pub struct Blob(pub Vec<u8>);
impl Class for Blob {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Blob, "ID3DBlob"; [ID3D_BLOB] { GetBufferPointer GetBufferSize })
    }
}
unsafe extern "win64" fn GetBufferPointer(this: This<Blob>) -> *const u8 {
    this.0.as_ptr()
}
unsafe extern "win64" fn GetBufferSize(this: This<Blob>) -> usize {
    this.0.len()
}
