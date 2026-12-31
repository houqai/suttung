//! Fences, which tell how far a queue has got.
use super::*;
use crate::metal::{self, Id, Obj, Pool};
use crate::HOST;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

const ID3D12_FENCE: Guid = guid(0x0a753dcf, 0xc4d8, 0x4b91, 0xadf6_be5a60d95a76);
const ID3D12_FENCE1: Guid = guid(0x433685fe, 0xe22b, 0x4ca0, 0xa8db_b5b4f4dd0e4a);

pub struct Fence {
    device: Back<Device>,
    pub values: Values,
    flags: u32,
}
/// The value of a fence. An MTLSharedEvent ignores a value that is smaller than the one it has, but a fence takes it:
/// programs start to count again from 0. Then another event takes the place of the last one.
pub struct Values(Mutex<Vec<Stage>>);
struct Stage {
    /// An MTLSharedEvent with the value plus 1, or 0 as long as nothing has set it.
    event: Obj,
    /// The largest value that was sent, which the graphics card may not have reached yet.
    highest: u64,
    /// The address of the queue that has sent it, or 0.
    queue: usize,
    /// The largest number that somebody waits for.
    awaited: u64,
}
/// The number of an event for a value. The two largest values share one.
fn number(value: u64) -> u64 {
    value.saturating_add(1)
}
impl Stage {
    fn new(value: u64, queue: usize) -> Option<Stage> {
        let event = metal::device().and_then(|d| Obj::owned(msg!(d, "newSharedEvent"; Id)))?;
        Some(Stage { event, highest: value, queue, awaited: 0 })
    }
    fn reached(&self) -> u64 {
        msg!(self.event.0, "signaledValue"; u64)
    }
}
impl Values {
    fn new(value: u64) -> Option<Values> {
        let first = Stage::new(value, 0)?;
        msg!(first.event.0, "setSignaledValue:", number(value) => u64; ());
        Some(Values(Mutex::new(vec![first])))
    }
    pub fn completed(&self) -> u64 {
        Values::completed_of(&self.0.lock().unwrap())
    }
    fn completed_of(stages: &[Stage]) -> u64 {
        match stages.iter().rev().map(Stage::reached).find(|n| *n != 0) {
            Some(u64::MAX) => u64::MAX,
            other => other.unwrap_or(1) - 1,
        }
    }
    /// The events that have to get a number now, so that the fence has this value.
    pub fn signal(&self, value: u64, queue: usize) -> Vec<(Obj, u64)> {
        let mut stages = self.0.lock().unwrap();
        let last = stages.last_mut().unwrap();
        // Values of several queues may also arrive in another order than they were sent.
        let goes_back = value < last.highest && (last.queue == queue || last.reached() >= number(last.highest));
        if goes_back {
            if let Some(next) = Stage::new(value, queue) {
                stages.push(next);
            }
        } else if value >= last.highest {
            (last.highest, last.queue) = (value, queue);
        }
        // An old event is only needed until the last one has a value, and while somebody waits for it.
        let first_needed = stages.iter().rposition(|s| s.reached() != 0).unwrap_or(0);
        let mut index = 0;
        stages.retain(|s| {
            index += 1;
            index > first_needed || s.reached() < s.awaited.max(number(s.highest))
        });
        // Whoever waits for a larger value than the fence had before it went back also gets it from here.
        stages.iter().map(|s| (s.event.clone(), number(value))).collect()
    }
    /// The event and the number to wait for, or None if the fence has the value already. Commands of `queue` run after
    /// the ones that it got before.
    pub fn wait_for(&self, value: u64, queue: usize) -> Option<(Obj, u64)> {
        let mut stages = self.0.lock().unwrap();
        let last = stages.last().unwrap();
        let comes_back = last.reached() == 0 && (last.highest >= value || queue != 0 && last.queue == queue);
        if !comes_back && Values::completed_of(&stages) >= value {
            return None;
        }
        let is_sent = |s: &Stage| s.highest >= value && s.reached() < number(value);
        let index = stages.iter().position(is_sent).filter(|_| !comes_back).unwrap_or(stages.len() - 1);
        let stage = &mut stages[index];
        stage.awaited = stage.awaited.max(number(value));
        Some((stage.event.clone(), number(value)))
    }
}
/// Whether an event has this number.
pub fn has_number(event: &Obj, number: u64) -> bool {
    msg!(event.0, "signaledValue"; u64) >= number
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
impl Fence {
    /// Sets the value from the processor.
    pub fn signal_now(&self, value: u64) {
        let _pool = Pool::new();
        for (event, number) in self.values.signal(value, 0) {
            msg!(event.0, "setSignaledValue:", number => u64; ());
        }
    }
}
unsafe extern "win64" fn GetCompletedValue(this: This<Fence>) -> u64 {
    this.values.completed()
}
unsafe extern "win64" fn Signal(this: This<Fence>, value: u64) -> Hresult {
    this.signal_now(value);
    S_OK
}
unsafe extern "win64" fn GetCreationFlags(this: This<Fence>) -> u32 {
    this.flags
}
unsafe extern "win64" fn SetEventOnCompletion(this: This<Fence>, value: u64, event: usize) -> Hresult {
    let host = HOST.get().unwrap();
    let _pool = Pool::new();
    match this.values.wait_for(value, 0) {
        None if event == 0 => {}
        None => (host.signal)(event),
        // Without an event the call itself waits.
        Some((metal, number)) if event == 0 => (host.blocking)(&mut || {
            while !msg!(metal.0, "waitUntilSignaledValue:timeoutMS:", number => u64, 1000 => u64; bool) {}
        }),
        Some((metal, number)) => notify(metal.0, number, event),
    }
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
    let Some(values) = Values::new(value) else { return E_FAIL };
    give(Ref::new(Fence { device: Back::new(&this.object()), values, flags }), id, out)
}
