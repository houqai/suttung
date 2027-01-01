//! Command queues.
use super::fence::Fence;
use super::list::List;
use super::memory::{new_resource, reach_from, Resource, ResourceDesc, ALLOW_RENDER_TARGET, ALLOW_UNORDERED_ACCESS};
use super::player::{Player, SHOWN};
use super::tiles::{CopyTileMappings, Mappings, UpdateTileMappings};
use super::*;
use crate::context::{frame_file, write_frame, PATIENCE};
use crate::metal::{self, Id, Obj, Pool};
use crate::screen::Screen;
use crate::{once, HOST};
use std::collections::VecDeque;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::Mutex;

pub const ID3D12_COMMAND_QUEUE: Guid = guid(0x0ec870a6, 0x5d7e, 0x4c22, 0x8cfc_5baae07616ed);
/// Units of 100 ns.
const CLOCK: u64 = 10_000_000;

/// D3D12_COMMAND_QUEUE_DESC
#[repr(C)]
#[derive(Clone, Copy)]
pub struct QueueDesc {
    kind: u32,
    priority: i32,
    flags: u32,
    nodes: u32,
}
narrow::same!(QueueDesc);
pub struct Queue {
    pub device: Back<Device>,
    desc: QueueDesc,
    player: Mutex<Player>,
    /// An MTLSharedEvent that counts frames, and the last frames that the program does not wait for.
    frames: Obj,
    waiting: Mutex<VecDeque<u64>>,
    pub mappings: Mutex<Mappings>,
}
impl Child for Queue {
    fn device(&self) -> &Back<Device> {
        &self.device
    }
}
impl Class for Queue {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Queue, "ID3D12CommandQueue";
            [ID3D12_COMMAND_QUEUE, ID3D12_PAGEABLE, ID3D12_DEVICE_CHILD, ID3D12_OBJECT] {
                (get_private::<Queue>) (set_private::<Queue>) (set_private_interface::<Queue>) (SetName::<Queue>)
                (GetDevice::<Queue>) UpdateTileMappings CopyTileMappings ExecuteCommandLists SetMarker SetMarker EndEvent
                Signal Wait GetTimestampFrequency GetClockCalibration GetQueueDesc
            })
    }
    fn used(&self, yes: bool) {
        self.track(yes, 0x23a, "Command queue");
    }
}
pub unsafe extern "win64" fn CreateCommandQueue(
    this: This<Device>, desc: *const QueueDesc, id: *const Guid, out: *mut usize,
) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    let _pool = Pool::new();
    let make = || {
        const COMMAND_BUFFERS: usize = 256;
        let device = metal::device()?;
        let queue = Obj::owned(msg!(device, "newCommandQueueWithMaxCommandBufferCount:", COMMAND_BUFFERS => usize; Id))?;
        reach_from(queue.0);
        let owner = this.object();
        Some(Queue {
            device: Back::new(&owner),
            desc: QueueDesc { nodes: 1, ..*desc },
            player: Mutex::new(Player::new(queue, &owner)?),
            frames: Obj::owned(msg!(device, "newSharedEvent"; Id))?,
            waiting: Mutex::default(),
            mappings: Mutex::default(),
        })
    };
    match make() {
        Some(queue) => give(Ref::new(queue), id, out),
        None => E_FAIL,
    }
}
unsafe extern "win64" fn ExecuteCommandLists(this: This<Queue>, count: u32, lists: narrow::List<This<List>>) {
    let _pool = Pool::new();
    let mut player = this.player.lock().unwrap();
    this.mappings.lock().unwrap().send(&mut player);
    for list in list(lists, count).iter().flatten() {
        if !list.executable() {
            once("a command list was executed that did not close successfully".into());
            continue;
        }
        player.play(list);
    }
    player.commit();
}
unsafe extern "win64" fn Signal(this: This<Queue>, fence: This<Fence>, value: u64) -> Hresult {
    let Some(fence) = fence.get() else { return E_INVALIDARG };
    let _pool = Pool::new();
    let mut player = this.player.lock().unwrap();
    this.mappings.lock().unwrap().send(&mut player);
    player.end_encoder();
    let commands = player.commands();
    for (event, number) in fence.values.signal(value, this.object().address()) {
        msg!(commands, "encodeSignalEvent:value:", event.0 => Id, number => u64; ());
    }
    player.commit();
    S_OK
}
unsafe extern "win64" fn Wait(this: This<Queue>, fence: This<Fence>, value: u64) -> Hresult {
    let Some(fence) = fence.get() else { return E_INVALIDARG };
    let _pool = Pool::new();
    let Some((event, number)) = fence.values.wait_for(value, this.object().address()) else { return S_OK };
    // The next commands go into the same command buffer, after this.
    let mut player = this.player.lock().unwrap();
    this.mappings.lock().unwrap().send(&mut player);
    player.end_encoder();
    let commands = player.commands();
    msg!(commands, "encodeWaitForEvent:value:", event.0 => Id, number => u64; ());
    crate::watch::waits(event.0, number);
    S_OK
}
unsafe extern "win64" fn GetTimestampFrequency(_this: This<Queue>, out: *mut u64) -> Hresult {
    *out = CLOCK;
    S_OK
}
unsafe extern "win64" fn GetClockCalibration(_this: This<Queue>, graphics: *mut u64, processor: *mut u64) -> Hresult {
    let now = (HOST.get().unwrap().clock)();
    (*graphics, *processor) = (now, now);
    S_OK
}
unsafe extern "win64" fn GetQueueDesc(this: This<Queue>, out: *mut QueueDesc) -> *mut QueueDesc {
    out.write(this.desc);
    out
}
unsafe extern "win64" fn SetMarker(_this: This<Queue>, _kind: u32, _data: usize, _len: u32) {}
unsafe extern "win64" fn EndEvent(_this: This<Queue>) {}

// --- For swap chains ---

impl Queue {
    pub fn new_buffer(&self, width: u32, height: u32, format: u32, can_access: bool) -> Result<Ref<Resource>, Hresult> {
        const TEXTURE_2D: u32 = 3;
        const DEFAULT_HEAP: [u32; 5] = [1, 0, 0, 1, 1];
        let desc = ResourceDesc {
            dimension: TEXTURE_2D, alignment: 0, width: width.into(), height, depth_or_array: 1, mips: 1, format,
            samples: [1, 0], layout: 0, flags: ALLOW_RENDER_TARGET | if can_access { ALLOW_UNORDERED_ACCESS } else { 0 },
        };
        new_resource(&self.device.get(), &desc, DEFAULT_HEAP, 0, None)
    }
    /// Shows a texture in a layer. Without a layer it only finishes the frame. The program may
    /// be `latency` frames ahead of the screen.
    pub fn present(
        &self, source: &Ref<Resource>, screen: Option<&Screen>, interval: u32, latency: usize, color_space: u32,
    ) {
        let _pool = Pool::new();
        crate::time_frame();
        let Some(desc) = source.body.desc() else { return };
        let drawable = screen.and_then(|s| s.next(desc.width, desc.height, interval));
        let frame = SHOWN.fetch_add(1, SeqCst) + 1;
        let file = frame_file();
        let mut saved = None;
        {
            let mut player = self.player.lock().unwrap();
            if let Some(drawable) = &drawable {
                player.show(&source.body, drawable, color_space);
            }
            player.end_encoder();
            let commands = player.commands();
            msg!(commands, "encodeSignalEvent:value:", self.frames.0 => Id, frame => u64; ());
            player.commit();
            player.patience = PATIENCE;
            if file.is_some() {
                saved = player.save(&source.body);
            }
        }
        if let (Some(file), Some((block, row))) = (file, saved) {
            unsafe { write_frame(&file, desc.format, desc.width, desc.height, block.contents as *const u8, row) };
            crate::restart_frame_time(); // saving is slow
        }
        let wait_for = {
            let mut waiting = self.waiting.lock().unwrap();
            waiting.push_back(frame);
            if waiting.len() > latency { waiting.pop_front() } else { None }
        };
        let Some(old) = wait_for else { return };
        let is_done = || msg!(self.frames.0, "signaledValue"; u64) >= old;
        if !is_done() {
            crate::timed("waiting for the graphics card", || (HOST.get().unwrap().blocking)(&mut || {
                while !msg!(self.frames.0, "waitUntilSignaledValue:timeoutMS:", old => u64, 1000 => u64; bool) {}
            }));
        }
    }
}
