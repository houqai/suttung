//! Swap chains: the pictures that a program draws to, and how they get into a window.
use super::blit;
use super::device::Device;
use super::formats;
use super::resource::{kind, owned, usage, GetDevice, Owned, Texture, TextureDesc, DEFAULT, INVALID_CALL, NOT_AVAILABLE};
use crate::com::*;
use crate::context::Region;
use crate::dxgi::{self, Chain};
use crate::screen::{self, usual_ramp, Ramp};
use crate::HOST;
use std::sync::Mutex;

const SWAP_CHAIN9: Guid = guid(0x794950f2, 0xadfc, 0x458a, 0x905e_10a10b0b503b);
const SWAP_CHAIN9_EX: Guid = guid(0x91886caf, 0x1c3d, 0x4d2e, 0xa0ab_3e4c7d8d3303);
const SWAP_CHAIN8: Guid = guid(0x928c088b, 0x76b9, 0x4c6b, 0xa536_a590853876cd);

/// D3DPRESENT_PARAMETERS
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parameters {
    pub width: u32,
    pub height: u32,
    pub format: u32,
    pub count: u32,
    pub samples: u32,
    pub quality: u32,
    pub effect: u32,
    pub window: usize,
    pub windowed: i32,
    pub has_depth: i32,
    pub depth_format: u32,
    pub flags: u32,
    pub refresh: u32,
    pub interval: u32,
}
narrow::shape!(Parameters { width: u32, height: u32, format: u32, count: u32, samples: u32, quality: u32, effect: u32,
    window: usize, windowed: i32, has_depth: i32, depth_format: u32, flags: u32, refresh: u32, interval: u32 });
/// The same in Direct3D 8.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Parameters8 {
    width: u32,
    height: u32,
    format: u32,
    count: u32,
    samples: u32,
    effect: u32,
    window: usize,
    windowed: i32,
    has_depth: i32,
    depth_format: u32,
    flags: u32,
    refresh: u32,
    interval: u32,
}
narrow::shape!(Parameters8 { width: u32, height: u32, format: u32, count: u32, samples: u32, effect: u32,
    window: usize, windowed: i32, has_depth: i32, depth_format: u32, flags: u32, refresh: u32, interval: u32 });
impl Parameters8 {
    pub fn newer(&self) -> Parameters {
        let p = *self;
        Parameters {
            width: p.width, height: p.height, format: p.format, count: p.count, samples: p.samples, quality: 0,
            effect: p.effect, window: p.window, windowed: p.windowed, has_depth: p.has_depth, depth_format: p.depth_format,
            flags: p.flags, refresh: p.refresh, interval: p.interval,
        }
    }
    /// The program learns what has been chosen for it.
    pub fn take(&mut self, p: &Parameters) {
        (self.width, self.height, self.format, self.count, self.window) = (p.width, p.height, p.format, p.count, p.window);
    }
}

/// How many samples a type with a quality has, D3DMULTISAMPLE_TYPE.
pub fn samples(device: &Device, kind: u32, quality: u32) -> Option<u32> {
    const NOT_MASKABLE: u32 = 1;
    let count = match kind {
        0 => 1,
        NOT_MASKABLE => 2u32.checked_shl(quality)?,
        n => n,
    };
    (count == 1 || device.eleven.has_samples(count)).then_some(count)
}

pub struct SwapChain {
    owner: Back<Device>,
    is_eight: bool,
    is_ex: bool,
    state: Mutex<State>,
}
struct State {
    parameters: Parameters,
    /// There is only one, which keeps its contents.
    buffer: Ref<Texture>,
    /// The connection to the window.
    chain: Ref<Chain>,
    is_fullscreen: bool,
    presents: u32,
    ramp: Ramp,
    /// For `Present` with the handle of another window.
    others: Vec<(usize, Ref<Chain>)>,
    /// What a window shows if the program has chosen a part of it, with the handle of the window.
    canvas: Option<(usize, Ref<Texture>)>,
}
owned!(SwapChain);
impl Class for SwapChain {
    fn interfaces(&self) -> &'static [Interface] {
        macro_rules! nine {
            ($($id:expr),*) => {
                interfaces!(SwapChain, "IDirect3DSwapChain9"; [$($id),*] {
                    Present GetFrontBufferData GetBackBuffer GetRasterStatus GetDisplayMode (GetDevice::<SwapChain>)
                    GetPresentParameters GetLastPresentCount GetPresentStats GetDisplayModeEx
                })
            };
        }
        match (self.is_eight, self.is_ex) {
            (true, _) => interfaces!(SwapChain, "IDirect3DSwapChain8"; [SWAP_CHAIN8] { Present8 GetBackBuffer }),
            (_, true) => nine!(SWAP_CHAIN9, SWAP_CHAIN9_EX),
            _ => nine!(SWAP_CHAIN9),
        }
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}
impl Drop for SwapChain {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap();
        if state.is_fullscreen {
            leave_fullscreen(state.parameters.window);
        }
    }
}
fn leave_fullscreen(window: usize) {
    let host = HOST.get().unwrap();
    screen::set_ramp(window, None);
    (host.set_mode)(None);
    (host.set_fullscreen)(window, false);
}
/// Chooses what the program has left open.
fn complete(p: &mut Parameters) -> Result<(), Hresult> {
    let host = HOST.get().unwrap();
    if p.window == 0 {
        return Err(INVALID_CALL);
    }
    p.count = p.count.max(1);
    if p.windowed != 0 {
        let (width, height) = (host.client_size)(p.window);
        if p.width == 0 {
            p.width = width.max(1);
        }
        if p.height == 0 {
            p.height = height.max(1);
        }
    } else if p.width == 0 || p.height == 0 {
        return Err(INVALID_CALL);
    }
    if p.format == 0 {
        p.format = formats::X8R8G8B8;
    }
    if !formats::of(p.format).is_some_and(|f| f.is_target()) {
        return Err(NOT_AVAILABLE);
    }
    Ok(())
}
fn new_buffer(device: &Ref<Device>, p: &Parameters) -> Result<Ref<Texture>, Hresult> {
    let desc = TextureDesc {
        kind: kind::SURFACE, width: p.width, height: p.height, depth: 1, levels: 1, usage: usage::RENDER_TARGET, format: p.format,
        pool: DEFAULT, samples: samples(device, p.samples, p.quality).ok_or(INVALID_CALL)?,
    };
    let texture = Texture::new(device, desc)?;
    // Its contents are not defined, but black is expected.
    if let Some(view) = texture.target(0, false) {
        device.eleven.context().lock().clear(view, [0.0, 0.0, 0.0, 1.0], None, None);
    }
    Ok(texture)
}
impl SwapChain {
    pub fn new(device: &Ref<Device>, p: &mut Parameters) -> Result<Ref<SwapChain>, Hresult> {
        complete(p)?;
        let buffer = new_buffer(device, p)?;
        let chain = dxgi::new_plain_chain(&device.eleven, p.window)?;
        let state = State {
            parameters: *p, buffer, chain, is_fullscreen: false, presents: 0, ramp: usual_ramp(), others: Vec::new(), canvas: None,
        };
        let chain = Ref::new(SwapChain {
            owner: Back::new(device), is_eight: device.is_eight, is_ex: device.is_ex, state: Mutex::new(state),
        });
        chain.set_fullscreen(p);
        Ok(chain)
    }
    fn set_fullscreen(&self, p: &Parameters) {
        let wanted = p.windowed == 0;
        // The program gets messages about it, so the lock must be free.
        let was = std::mem::replace(&mut self.state.lock().unwrap().is_fullscreen, wanted);
        if wanted {
            let host = HOST.get().unwrap();
            (host.set_mode)(Some((p.width, p.height)));
            if !was {
                (host.set_fullscreen)(p.window, true);
            }
        } else if was {
            leave_fullscreen(p.window);
        }
        self.use_ramp();
    }
    pub fn ramp(&self) -> Ramp {
        self.state.lock().unwrap().ramp
    }
    pub fn set_ramp(&self, ramp: &Ramp) {
        self.state.lock().unwrap().ramp = *ramp;
        self.use_ramp();
    }
    /// Windows that do not fill the screen show their colours as they are.
    fn use_ramp(&self) {
        let state = self.state.lock().unwrap();
        screen::set_ramp(state.parameters.window, Some(&state.ramp).filter(|_| state.is_fullscreen));
    }
    pub fn reset(&self, device: &Ref<Device>, p: &mut Parameters) -> Result<(), Hresult> {
        let window = self.state.lock().unwrap().parameters.window;
        if p.window == 0 {
            p.window = window;
        }
        complete(p)?;
        let buffer = new_buffer(device, p)?;
        // The chain belongs to its window.
        let chain = if p.window == window { None } else { Some(dxgi::new_plain_chain(&device.eleven, p.window)?) };
        {
            let mut state = self.state.lock().unwrap();
            (state.parameters, state.buffer) = (*p, buffer);
            (state.others, state.canvas) = (Vec::new(), None);
            if let Some(chain) = chain {
                state.chain = chain;
            }
        }
        self.set_fullscreen(p);
        Ok(())
    }
    pub fn parameters(&self) -> Parameters {
        self.state.lock().unwrap().parameters
    }
    pub fn buffer(&self) -> Ref<Texture> {
        self.state.lock().unwrap().buffer.clone()
    }
    /// The connection to another window than that of the device. Programs with several views have one of each.
    fn chain_for(&self, window: usize) -> Result<Ref<Chain>, Hresult> {
        if let Some((_, chain)) = self.state.lock().unwrap().others.iter().find(|(w, _)| *w == window) {
            return Ok(chain.clone());
        }
        if (HOST.get().unwrap().client_size)(window) == (0, 0) {
            return Err(INVALID_CALL);
        }
        let chain = dxgi::new_plain_chain(&self.owner.get().eleven, window).map_err(|_| INVALID_CALL)?;
        self.state.lock().unwrap().others.push((window, chain.clone()));
        Ok(chain)
    }
    /// Draws a frame to a part of a window. The rest keeps what it has.
    fn draw_part(
        &self, device: &Ref<Device>, window: usize, [width, height]: [u32; 2], frame: &Ref<Texture>, source: Option<Region>,
        target: Region,
    ) -> Option<Ref<crate::resource::Resource>> {
        let known = self.state.lock().unwrap().canvas.take();
        let canvas = match known.filter(|(w, t)| *w == window && t.size(0)[..2] == [width, height]) {
            Some((_, canvas)) => canvas,
            None => {
                let p = Parameters { width, height, samples: 0, quality: 0, ..self.parameters() };
                new_buffer(device, &p).ok()?
            }
        };
        let target = Region { right: target.right.min(width), bottom: target.bottom.min(height), ..target };
        blit::stretch(device, frame, 0, source, &canvas, 0, Some(target), false);
        let resource = canvas.ready(None);
        self.state.lock().unwrap().canvas = Some((window, canvas));
        resource
    }
    pub fn present(&self, source: Option<Region>, target: Option<Region>, window: usize) -> Hresult {
        const IMMEDIATE: u32 = 0x8000_0000;
        let (buffer, chain, p) = {
            let mut state = self.state.lock().unwrap();
            state.presents += 1;
            (state.buffer.clone(), state.chain.clone(), state.parameters)
        };
        let (window, chain) = if window == 0 || window == p.window { (p.window, chain) } else {
            match self.chain_for(window) {
                Ok(chain) => (window, chain),
                Err(e) => return e,
            }
        };
        let interval = match p.interval {
            IMMEDIATE => 0,
            n => n.clamp(1, 4),
        };
        let device = self.owner.get();
        let whole = Region { left: 0, top: 0, front: 0, right: p.width, bottom: p.height, back: 1 };
        let is_part = |r: &Region| (r.left, r.top, r.right, r.bottom) != (0, 0, p.width, p.height);
        let source = source.filter(is_part);
        if let Some(target) = target {
            let (width, height) = (HOST.get().unwrap().client_size)(window);
            if (target.left, target.top, target.right, target.bottom) != (0, 0, width, height) && width > 0 && height > 0 {
                if let Some(resource) = self.draw_part(&device, window, [width, height], &buffer, source, target) {
                    chain.show(&resource, interval);
                }
                return S_OK;
            }
        }
        let shown = match source {
            Some(part) if part.right <= whole.right && part.bottom <= whole.bottom && part.left < part.right && part.top < part.bottom => {
                let desc = TextureDesc { width: part.right - part.left, height: part.bottom - part.top, samples: 1, ..buffer.desc };
                let Ok(small) = Texture::new(&device, desc) else { return S_OK };
                blit::stretch(&device, &buffer, 0, Some(part), &small, 0, None, false);
                small
            }
            _ => buffer,
        };
        if let Some(resource) = shown.ready(None) {
            chain.show(&resource, interval);
        }
        S_OK
    }
}
pub unsafe extern "win64" fn Present(
    this: This<SwapChain>, source: *const [i32; 4], target: *const [i32; 4], window: usize, _dirty: usize, _flags: u32,
) -> Hresult {
    this.present(super::resource::region_of(source), super::resource::region_of(target), window)
}
unsafe extern "win64" fn Present8(
    this: This<SwapChain>, source: *const [i32; 4], target: *const [i32; 4], window: usize, dirty: usize,
) -> Hresult {
    Present(this, source, target, window, dirty, 0)
}
unsafe extern "win64" fn GetFrontBufferData(this: This<SwapChain>, to: This<super::resource::Surface>) -> Hresult {
    let Some(to) = to.get() else { return INVALID_CALL };
    this.buffer().copy_to(0, None, &to.texture(), to.sub, [0; 2])
}
pub unsafe extern "win64" fn GetBackBuffer(this: This<SwapChain>, index: u32, _kind: u32, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    *out = 0;
    let (buffer, count) = {
        let state = this.state.lock().unwrap();
        (state.buffer.clone(), state.parameters.count)
    };
    if index >= count {
        return INVALID_CALL;
    }
    buffer.surface(0).unwrap().give_to(out);
    S_OK
}
/// Whether the screen is between two pictures, and its current line.
unsafe extern "win64" fn GetRasterStatus(_this: This<SwapChain>, out: *mut [u32; 2]) -> Hresult {
    raster_status(out)
}
pub unsafe fn raster_status(out: *mut [u32; 2]) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let (_, height, rate) = (HOST.get().unwrap().screen)();
    let part = (START.get_or_init(std::time::Instant::now).elapsed().as_secs_f64() * f64::from(rate.max(1))).fract();
    let line = (part * f64::from(height) * 1.05) as u32;
    *out = if line >= height { [1, 0] } else { [0, line] };
    S_OK
}
unsafe extern "win64" fn GetDisplayMode(_this: This<SwapChain>, out: *mut [u32; 4]) -> Hresult {
    super::factory::display_mode(out)
}
unsafe extern "win64" fn GetPresentParameters(this: This<SwapChain>, out: *mut Parameters) -> Hresult {
    if out.is_null() {
        return INVALID_CALL;
    }
    out.write(this.parameters());
    S_OK
}
unsafe extern "win64" fn GetLastPresentCount(this: This<SwapChain>, out: *mut u32) -> Hresult {
    *out = this.state.lock().unwrap().presents;
    S_OK
}
unsafe extern "win64" fn GetPresentStats(_this: This<SwapChain>, _out: usize) -> Hresult {
    NOT_AVAILABLE
}
unsafe extern "win64" fn GetDisplayModeEx(_this: This<SwapChain>, out: *mut [u32; 6], rotation: *mut u32) -> Hresult {
    super::factory::display_mode_ex(out, rotation)
}
