//! Fences, which tell how far a queue has got.
use super::*;
use crate::metal::{self, Id, Obj, Pool};
use crate::HOST;
use std::ffi::c_void;
use std::sync::OnceLock;

const ID3D12_FENCE: Guid = guid(0x0a753dcf, 0xc4d8, 0x4b91, 0xadf6_be5a60d95a76);
const ID3D12_FENCE1: Guid = guid(0x433685fe, 0xe22b, 0x4ca0, 0xa8db_b5b4f4dd0e4a);

pub struct Fence {
    device: Back<Device>,
    /// An MTLSharedEvent
    pub event: Obj,
    flags: u32,
}
impl Child for Fence {
    fn device(&self) -> &Back<Device> {
        &self.device
    }
}
impl Class for Fence {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Fence, "ID3D12Fence";
            [ID3D12_FENCE, ID3D12_FENCE1, ID3D12_PAGEABLE, ID3D12_DEVICE_CHILD, ID3D12_OBJECT] {
                (get_private::<Fence>) (set_private::<Fence>) (set_private_interface::<Fence>) (SetName::<Fence>)
                (GetDevice::<Fence>) GetCompletedValue SetEventOnCompletion Signal GetCreationFlags
            })
    }
    fn used(&self, yes: bool) {
        self.track(yes, 0x244, "Fence");
    }
}
unsafe extern "win64" fn GetCompletedValue(this: This<Fence>) -> u64 {
    msg!(this.event.0, "signaledValue"; u64)
}
unsafe extern "win64" fn Signal(this: This<Fence>, value: u64) -> Hresult {
    msg!(this.event.0, "setSignaledValue:", value => u64; ());
    S_OK
}
unsafe extern "win64" fn GetCreationFlags(this: This<Fence>) -> u32 {
    this.flags
}
unsafe extern "win64" fn SetEventOnCompletion(this: This<Fence>, value: u64, event: usize) -> Hresult {
    let host = HOST.get().unwrap();
    let is_done = || msg!(this.event.0, "signaledValue"; u64) >= value;
    if event == 0 {
        // Without an event the call itself waits.
        if !is_done() {
            (host.blocking)(&mut || {
                while !msg!(this.event.0, "waitUntilSignaledValue:timeoutMS:", value => u64, 1000 => u64; bool) {}
            });
        }
        return S_OK;
    }
    if is_done() {
        (host.signal)(event);
        return S_OK;
    }
    let _pool = Pool::new();
    notify(this.event.0, value, event);
    S_OK
}

/// A block of Objective-C that remembers the event of the program.
#[repr(C)]
struct Block {
    class: *const c_void,
    flags: i32,
    reserved: i32,
    function: extern "C" fn(*const Block, Id, u64),
    description: *const [usize; 2],
    event: usize,
}
/// Sets the event of the program as soon as the fence has the value.
fn notify(fence: Id, value: u64, event: usize) {
    extern "C" {
        static _NSConcreteStackBlock: c_void;
    }
    extern "C" fn done(block: *const Block, _fence: Id, _value: u64) {
        (HOST.get().unwrap().signal)(unsafe { (*block).event });
    }
    /// Nothing, and the size that has to be copied.
    static DESCRIPTION: [usize; 2] = [0, size_of::<Block>()];
    static LISTENER: OnceLock<Obj> = OnceLock::new();
    let listener = LISTENER.get_or_init(|| metal::new(c"MTLSharedEventListener"));
    let block = Block {
        class: std::ptr::addr_of!(_NSConcreteStackBlock), flags: 0, reserved: 0, function: done, description: &DESCRIPTION, event,
    };
    msg!(fence, "notifyListener:atValue:block:", listener.0 => Id, value => u64, &block => *const Block; ());
}

pub unsafe extern "win64" fn CreateFence(
    this: This<Device>, value: u64, flags: u32, id: *const Guid, out: *mut usize,
) -> Hresult {
    let _pool = Pool::new();
    let Some(event) = metal::device().and_then(|d| Obj::owned(msg!(d, "newSharedEvent"; Id))) else { return E_FAIL };
    msg!(event.0, "setSignaledValue:", value => u64; ());
    give(Ref::new(Fence { device: Back::new(&this.object()), event, flags }), id, out)
}
