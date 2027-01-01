//! Textures that the program reads and writes itself, without a command list.
//!
//! That needs a heap with a description of its own, whose memory the processor sees. Metal keeps textures in an order that
//! only the graphics card knows, so these functions use its copy commands and wait for them.
use super::memory::{Block, Resource, Sub};
use super::*;
use crate::metal::{self, Id, Obj, Origin, Pool, Size};
use std::sync::OnceLock;

/// D3D12_BOX
#[repr(C)]
pub struct Bounds {
    left: u32,
    top: u32,
    front: u32,
    right: u32,
    bottom: u32,
    back: u32,
}
narrow::same!(Bounds);

pub unsafe extern "win64" fn WriteToSubresource(
    this: This<Resource>, sub: u32, bounds: *const Bounds, data: *mut u8, row: u32, slice: u32,
) -> Hresult {
    copy(&this, sub, bounds, data, [row, slice], true)
}
pub unsafe extern "win64" fn ReadFromSubresource(
    this: This<Resource>, data: *mut u8, row: u32, slice: u32, sub: u32, bounds: *const Bounds,
) -> Hresult {
    copy(&this, sub, bounds, data, [row, slice], false)
}

unsafe fn copy(
    resource: &Resource, sub: u32, bounds: *const Bounds, data: *mut u8, [row, slice]: [u32; 2], is_writing: bool,
) -> Hresult {
    const CUSTOM: u32 = 4;
    const WRITE_COMBINE: u32 = 2;
    let [kind, page, ..] = resource.properties;
    let Some(desc) = resource.body.desc() else { return E_INVALIDARG };
    if kind != CUSTOM || page < WRITE_COMBINE || data.is_null() || desc.samples > 1 {
        return E_INVALIDARG;
    }
    let sub = Sub::of(desc, sub);
    let Some(texture) = resource.body.texture(sub.plane) else { return E_INVALIDARG };
    if sub.level >= desc.mips || sub.slice >= desc.array.max(1) {
        return E_INVALIDARG;
    }
    let (width, height, depth) = desc.size(sub.level);
    let all = Bounds { left: 0, top: 0, front: 0, right: width, bottom: height, back: depth };
    let b = bounds.as_ref().unwrap_or(&all);
    if b.left >= b.right || b.top >= b.bottom || b.front >= b.back {
        return S_OK;
    }
    if b.right > width.next_multiple_of(4) || b.bottom > height.next_multiple_of(4) || b.back > depth {
        return E_INVALIDARG;
    }

    let f = desc.plane_format(sub.plane);
    let len = ((b.right - b.left).div_ceil(f.block) * f.bytes) as usize;
    let rows = (b.bottom - b.top).div_ceil(f.block) as usize;
    let slices = (b.back - b.front) as usize;
    let _pool = Pool::new();
    let Some(block) = Block::new(len * rows * slices) else { return E_OUTOFMEMORY };
    let each_row = |copy: &dyn Fn(*mut u8, *mut u8)| {
        for z in 0..slices {
            for y in 0..rows {
                copy(data.add(z * slice as usize + y * row as usize), (block.contents as *mut u8).add((z * rows + y) * len));
            }
        }
    };
    if is_writing {
        each_row(&|own, ours| std::ptr::copy_nonoverlapping(own, ours, len));
    }

    static QUEUE: OnceLock<Option<Obj>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| Obj::owned(msg!(metal::device()?, "newCommandQueue"; Id)));
    let Some(queue) = queue else { return E_FAIL };
    let commands = msg!(queue.0, "commandBuffer"; Id);
    let e = msg!(commands, "blitCommandEncoder"; Id);
    let size = Size {
        width: (b.right.min(width) - b.left) as usize, height: (b.bottom.min(height) - b.top) as usize, depth: slices,
    };
    let origin = Origin { x: b.left as usize, y: b.top as usize, z: b.front as usize };
    let option = super::player::plane_option(texture, sub.plane);
    if is_writing {
        msg!(e,
            "copyFromBuffer:sourceOffset:sourceBytesPerRow:sourceBytesPerImage:sourceSize:toTexture:destinationSlice:destinationLevel:destinationOrigin:options:",
            block.buffer.0 => Id, 0 => usize, len => usize, len * rows => usize, size => Size, texture => Id,
            sub.slice as usize => usize, sub.level as usize => usize, origin => Origin, option => usize; ());
    } else {
        msg!(e,
            "copyFromTexture:sourceSlice:sourceLevel:sourceOrigin:sourceSize:toBuffer:destinationOffset:destinationBytesPerRow:destinationBytesPerImage:options:",
            texture => Id, sub.slice as usize => usize, sub.level as usize => usize, origin => Origin, size => Size,
            block.buffer.0 => Id, 0 => usize, len => usize, len * rows => usize, option => usize; ());
    }
    msg!(e, "endEncoding"; ());
    msg!(commands, "commit"; ());
    msg!(commands, "waitUntilCompleted"; ());
    if !is_writing {
        each_row(&|own, ours| std::ptr::copy_nonoverlapping(ours, own, len));
    }
    S_OK
}
