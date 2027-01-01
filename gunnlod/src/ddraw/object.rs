//! The object where programs begin: what the graphics card can do, the size of the screen, and new surfaces.
use super::pixels::{self, depth_format, screen_format};
use super::scene::{self, Handle};
use super::small::{Clipper, Colors};
use super::stage::{wait_for_screen, Stage};
use super::surface::{self, Surface};
use super::{caps, error, get, has, put, Desc, INVALID_PARAMETERS, NOT_FOUND, UNSUPPORTED};
use crate::com::*;
use crate::d3d9::device::Device;
use crate::d3d9::swap::raster_status;
use crate::screen::{usual_ramp, Ramp};
use crate::{dxgi, once, HOST};
use std::sync::{Arc, Mutex, OnceLock};

pub const OBJECT1: Guid = guid(0x6c14db80, 0xa733, 0x11ce, 0xa521_0020af0be560);
pub const OBJECT2: Guid = guid(0xb3a6f3e0, 0x2b43, 0x11cf, 0xa2de_00aa00b93356);
pub const OBJECT4: Guid = guid(0x9c59509a, 0x39bd, 0x11d1, 0x8c4a_00c04fd930c5);
pub const OBJECT7: Guid = guid(0x15e65ec0, 0x3b9c, 0x11d2, 0xb92f_00609797ea5b);
/// What `CoCreateInstance` can make: both kinds of objects, and clippers.
pub const CLASSES: [Guid; 3] = [
    guid(0xd7b70ee0, 0x4340, 0x11cf, 0xb063_0020afc2cd35),
    guid(0x3c305196, 0x50db, 0x11d3, 0x9cfe_00c04fd930c5),
    guid(0x593817a0, 0x7db3, 0x11cf, 0xa2de_00aa00b93356),
];

pub struct DirectDraw {
    state: Mutex<State>,
    pub stage: Arc<Stage>,
    /// The device that draws, as soon as something needs it.
    engine: OnceLock<Option<Ref<Device>>>,
    /// What programs know by a number, which counts from 1.
    handles: Mutex<Vec<Option<Handle>>>,
    /// Those that the program has.
    surfaces: Mutex<Vec<Back<Surface>>>,
    /// What the program has set with `SetGammaRamp`.
    ramp: Mutex<Option<Ramp>>,
}
#[derive(Clone, Copy, Default)]
struct State {
    window: usize,
    is_fullscreen: bool,
    /// What the program has chosen with `SetDisplayMode`.
    mode: Option<(u32, u32)>,
    /// The bits of a pixel on the screen, or 0 for the usual number.
    bits: u32,
}
impl Class for DirectDraw {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(DirectDraw, "IDirectDraw";
            [OBJECT1] {
                Compact CreateClipper CreatePalette (CreateSurface::<false>) (DuplicateSurface::<false>) (EnumDisplayModes::<false>)
                (EnumSurfaces::<false>) FlipToGDISurface GetCaps (GetDisplayMode::<false>) GetFourCCCodes (GetGDISurface::<false>)
                GetMonitorFrequency GetScanLine GetVerticalBlankStatus Initialize RestoreDisplayMode SetCooperativeLevel
                SetDisplayMode WaitForVerticalBlank
            }
            [OBJECT2] {
                Compact CreateClipper CreatePalette (CreateSurface::<false>) (DuplicateSurface::<false>) (EnumDisplayModes::<false>)
                (EnumSurfaces::<false>) FlipToGDISurface GetCaps (GetDisplayMode::<false>) GetFourCCCodes (GetGDISurface::<false>)
                GetMonitorFrequency GetScanLine GetVerticalBlankStatus Initialize RestoreDisplayMode SetCooperativeLevel
                SetDisplayMode2 WaitForVerticalBlank GetAvailableVidMem
            }
            [OBJECT4] {
                Compact CreateClipper CreatePalette (CreateSurface::<true>) (DuplicateSurface::<true>) (EnumDisplayModes::<true>)
                (EnumSurfaces::<true>) FlipToGDISurface GetCaps (GetDisplayMode::<true>) GetFourCCCodes (GetGDISurface::<true>)
                GetMonitorFrequency GetScanLine GetVerticalBlankStatus Initialize RestoreDisplayMode SetCooperativeLevel
                SetDisplayMode2 WaitForVerticalBlank GetAvailableVidMem GetSurfaceFromDC RestoreAllSurfaces TestCooperativeLevel
                (GetDeviceIdentifier::<false>)
            }
            [OBJECT7] {
                Compact CreateClipper CreatePalette (CreateSurface::<true>) (DuplicateSurface::<true>) (EnumDisplayModes::<true>)
                (EnumSurfaces::<true>) FlipToGDISurface GetCaps (GetDisplayMode::<true>) GetFourCCCodes (GetGDISurface::<true>)
                GetMonitorFrequency GetScanLine GetVerticalBlankStatus Initialize RestoreDisplayMode SetCooperativeLevel
                SetDisplayMode2 WaitForVerticalBlank GetAvailableVidMem GetSurfaceFromDC RestoreAllSurfaces TestCooperativeLevel
                (GetDeviceIdentifier::<true>) StartModeTest EvaluateMode
            }
            [scene::DIRECT3D1] {
                (scene::InitializeDirect3D) (scene::EnumDevices) (scene::CreateLight) (scene::CreateMaterial::<false>)
                (scene::CreateViewport) (scene::FindDevice)
            }
            [scene::DIRECT3D2] {
                (scene::EnumDevices) (scene::CreateLight) (scene::CreateMaterial::<true>) (scene::CreateViewport) (scene::FindDevice)
                (scene::CreateDevice2)
            }
            [scene::DIRECT3D3] {
                (scene::EnumDevices) (scene::CreateLight) (scene::CreateMaterial::<true>) (scene::CreateViewport) (scene::FindDevice)
                (scene::CreateDevice3) (scene::CreateVertexBuffer3) (scene::EnumZBufferFormats) (scene::EvictManagedTextures)
            }
            [scene::DIRECT3D7] {
                (scene::EnumDevices7) (scene::CreateDevice7) (scene::CreateVertexBuffer7) (scene::EnumZBufferFormats)
                (scene::EvictManagedTextures)
            }
        )
    }
    fn used(&self, yes: bool) {
        if !yes {
            self.leave_fullscreen();
            self.restore_mode();
        }
    }
}
impl DirectDraw {
    fn new() -> Ref<DirectDraw> {
        Ref::new(DirectDraw {
            state: Mutex::default(), stage: Arc::default(), engine: OnceLock::new(), handles: Mutex::default(),
            surfaces: Mutex::default(), ramp: Mutex::new(None),
        })
    }
    /// The program has got a surface, or has let go of it.
    pub fn list(&self, surface: &Back<Surface>, is_new: bool) {
        let surface = surface.get();
        let mut all = self.surfaces.lock().unwrap();
        all.retain(|s| s.get() != surface);
        if is_new {
            all.push(Back::new(&surface));
        }
    }
    fn state(&self) -> State {
        *self.state.lock().unwrap()
    }
    pub fn window(&self) -> usize {
        self.state().window
    }
    pub fn is_fullscreen(&self) -> bool {
        self.state().is_fullscreen
    }
    pub fn screen(&self) -> (u32, u32, u32) {
        let (width, height, _) = (HOST.get().unwrap().screen)();
        let bits = match self.state().bits {
            0 => 32,
            bits => bits,
        };
        (width, height, bits)
    }
    pub fn engine(&self) -> Option<Ref<Device>> {
        self.engine.get_or_init(|| Device::for_directdraw().ok()).clone()
    }
    pub fn ramp(&self) -> Ramp {
        self.ramp.lock().unwrap().unwrap_or_else(usual_ramp)
    }
    /// How bright colours are as long as the window fills the screen.
    pub fn set_ramp(&self, ramp: &Ramp) {
        *self.ramp.lock().unwrap() = Some(*ramp);
        crate::screen::set_ramp(self.window(), Some(ramp));
    }
    fn leave_fullscreen(&self) {
        let (window, was) = {
            let mut state = self.state.lock().unwrap();
            (state.window, std::mem::take(&mut state.is_fullscreen))
        };
        if was {
            *self.ramp.lock().unwrap() = None;
            crate::screen::set_ramp(window, None);
            (HOST.get().unwrap().set_fullscreen)(window, false);
        }
    }
    fn restore_mode(&self) {
        let was = {
            let mut state = self.state.lock().unwrap();
            state.bits = 0;
            state.mode.take()
        };
        if was.is_some() {
            (HOST.get().unwrap().set_mode)(None);
        }
    }
    // --- Numbers for objects ---

    pub fn add_handle(&self, handle: Handle) -> u32 {
        let mut all = self.handles.lock().unwrap();
        let free = all.iter().position(Option::is_none).unwrap_or_else(|| {
            all.push(None);
            all.len() - 1
        });
        all[free] = Some(handle);
        free as u32 + 1
    }
    pub fn handle(&self, number: u32) -> Option<Handle> {
        self.handles.lock().unwrap().get((number as usize).checked_sub(1)?)?.clone()
    }
    pub fn change_handle(&self, number: u32, new: Option<Handle>) -> Option<Handle> {
        let mut all = self.handles.lock().unwrap();
        let place = all.get_mut((number as usize).checked_sub(1)?)?;
        // Whoever lets go of the old one must not hold the lock.
        std::mem::replace(place, new)
    }
}

// --- Functions of the DLL ---

pub unsafe extern "win64" fn DirectDrawCreate(_guid: usize, out: *mut usize, outer: usize) -> Hresult {
    if out.is_null() || outer != 0 {
        return INVALID_PARAMETERS;
    }
    DirectDraw::new().give_to(out);
    S_OK
}
pub unsafe extern "win64" fn DirectDrawCreateEx(_guid: usize, out: *mut usize, id: *const Guid, outer: usize) -> Hresult {
    if out.is_null() || outer != 0 || id.is_null() || *id != OBJECT7 {
        return INVALID_PARAMETERS;
    }
    query(from_address::<DirectDraw>(DirectDraw::new().address()), id, out)
}
pub unsafe extern "win64" fn DirectDrawCreateClipper(_flags: u32, out: *mut usize, outer: usize) -> Hresult {
    if out.is_null() || outer != 0 {
        return INVALID_PARAMETERS;
    }
    Clipper::new().give_to(out);
    S_OK
}
/// For `CoCreateInstance` with one of the classes.
pub unsafe fn create_instance(class: &Guid, id: *const Guid, out: *mut usize) -> Hresult {
    if *class == CLASSES[2] {
        return query(from_address::<Clipper>(Clipper::new().address()), id, out);
    }
    query(from_address::<DirectDraw>(DirectDraw::new().address()), id, out)
}
const NAMES: [&std::ffi::CStr; 2] = [c"Primary Display Driver", c"display"];
fn wide(text: &std::ffi::CStr) -> Vec<u16> {
    text.to_bytes_with_nul().iter().map(|b| u16::from(*b)).collect()
}
/// There is one graphics card, which has no identifier here.
unsafe fn tell(function: usize, context: usize, names: [usize; 2], with_screen: bool) -> Hresult {
    if function == 0 {
        return INVALID_PARAMETERS;
    }
    if with_screen {
        let f = narrow::function_at::<unsafe extern "win64" fn(usize, usize, usize, usize, usize) -> i32>(function);
        f(0, names[0], names[1], context, 0);
    } else {
        let f = narrow::function_at::<unsafe extern "win64" fn(usize, usize, usize, usize) -> i32>(function);
        f(0, names[0], names[1], context);
    }
    S_OK
}
pub unsafe extern "win64" fn DirectDrawEnumerateA(function: usize, context: usize) -> Hresult {
    tell(function, context, NAMES.map(|n| n.as_ptr() as usize), false)
}
pub unsafe extern "win64" fn DirectDrawEnumerateExA(function: usize, context: usize, _flags: u32) -> Hresult {
    tell(function, context, NAMES.map(|n| n.as_ptr() as usize), true)
}
pub unsafe extern "win64" fn DirectDrawEnumerateW(function: usize, context: usize) -> Hresult {
    let names = NAMES.map(wide);
    tell(function, context, [names[0].as_ptr() as usize, names[1].as_ptr() as usize], false)
}
pub unsafe extern "win64" fn DirectDrawEnumerateExW(function: usize, context: usize, _flags: u32) -> Hresult {
    let names = NAMES.map(wide);
    tell(function, context, [names[0].as_ptr() as usize, names[1].as_ptr() as usize], true)
}

// --- New objects ---

type D = This<DirectDraw>;
unsafe extern "win64" fn Compact(_this: D) -> Hresult {
    S_OK
}
unsafe extern "win64" fn Initialize(_this: D, _guid: usize) -> Hresult {
    error(5) // it is already
}
unsafe extern "win64" fn CreateClipper(_this: D, flags: u32, out: *mut usize, outer: usize) -> Hresult {
    DirectDrawCreateClipper(flags, out, outer)
}
unsafe extern "win64" fn CreatePalette(_this: D, flags: u32, entries: usize, out: *mut usize, outer: usize) -> Hresult {
    if out.is_null() || outer != 0 {
        return INVALID_PARAMETERS;
    }
    *out = 0;
    match Colors::new(flags, entries) {
        Ok(palette) => {
            palette.give_to(out);
            S_OK
        }
        Err(e) => e,
    }
}
/// The interface of surfaces that belongs to this version.
pub fn surface_id(is_new: bool) -> &'static Guid {
    if is_new { &surface::SURFACE7 } else { &surface::SURFACE1 }
}
unsafe extern "win64" fn CreateSurface<const NEW: bool>(this: D, desc: usize, out: *mut usize, outer: usize) -> Hresult {
    if out.is_null() || desc == 0 || outer != 0 {
        return INVALID_PARAMETERS;
    }
    *out = 0;
    let desc = Desc::read(desc, NEW);
    match Surface::create(&this.object(), desc) {
        Ok(surface) => {
            surface.give_as(surface_id(NEW), out);
            S_OK
        }
        Err(e) => {
            // Programs try these without need, and then go on.
            if desc.caps[0] & (caps::OVERLAY | caps::PRIMARY) == 0 {
                once(format!("a surface cannot be made: {desc:x?}"));
            }
            e
        }
    }
}
unsafe extern "win64" fn DuplicateSurface<const NEW: bool>(this: D, from: This<Surface>, out: *mut usize) -> Hresult {
    const CANNOT: Hresult = error(583);
    let Some(from) = from.get().filter(|_| !out.is_null()) else { return INVALID_PARAMETERS };
    if from.caps[0] & (caps::PRIMARY | caps::DEPTH | caps::TEXTURE | caps::TARGET) != 0 {
        return CANNOT;
    }
    // Programs do that to have another colour key or palette for the same picture.
    let _ = this;
    Surface::duplicate(&from).give_as(surface_id(NEW), out);
    S_OK
}
/// Lists the surfaces that exist, or answers whether one could be made.
unsafe extern "win64" fn EnumSurfaces<const NEW: bool>(this: D, flags: u32, desc: usize, context: usize, function: usize) -> Hresult {
    const MATCHING: u32 = 2;
    const OTHERS: u32 = 4;
    const COULD_BE: u32 = 8;
    const COMPARED: u32 = has::WIDTH | has::HEIGHT | has::FORMAT | has::CAPS;
    if function == 0 || flags & (MATCHING | OTHERS) != 0 && desc == 0 {
        return INVALID_PARAMETERS;
    }
    let f = narrow::function_at::<unsafe extern "win64" fn(usize, usize, usize) -> i32>(function);
    let wanted = (desc != 0).then(|| Desc::read(desc, NEW));
    if flags & COULD_BE != 0 {
        let Some(wanted) = wanted else { return INVALID_PARAMETERS };
        if let Ok(new) = Surface::create(&this.object(), wanted) {
            new.desc().lend(NEW, |desc| f(0, desc, context));
        }
        return S_OK;
    }
    let mut all: Vec<Ref<Surface>> = this.surfaces.lock().unwrap().iter().map(Back::get).collect();
    let mut next = 0;
    while let Some(surface) = all.get(next).cloned() {
        next += 1;
        // Lower levels and back buffers come along with the one that has them.
        for other in surface.attached() {
            if !all.contains(&other) {
                all.push(other);
            }
        }
        let has = surface.desc();
        let fits = wanted.is_none_or(|w| {
            let same = |flag: u32, is: bool| w.has & flag == 0 || is;
            w.has & COMPARED != 0 && same(has::WIDTH, w.width == has.width) && same(has::HEIGHT, w.height == has.height)
                && same(has::FORMAT, pixels::from_description(w.format) == Some(surface.format))
                && same(has::CAPS, w.caps[0] & has.caps[0] == w.caps[0])
        });
        if flags & MATCHING != 0 && !fits || flags & OTHERS != 0 && fits {
            continue;
        }
        let mut address = 0;
        surface.give_as(surface_id(NEW), &mut address);
        if has.lend(NEW, |desc| f(address, desc, context)) == 0 {
            break;
        }
    }
    S_OK
}
unsafe extern "win64" fn GetGDISurface<const NEW: bool>(this: D, out: *mut usize) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    match this.stage.primary() {
        Some(primary) => {
            primary.give_as(surface_id(NEW), out);
            S_OK
        }
        None => {
            *out = 0;
            NOT_FOUND
        }
    }
}
unsafe extern "win64" fn GetSurfaceFromDC(_this: D, _dc: usize, out: *mut usize) -> Hresult {
    if !out.is_null() {
        *out = 0;
    }
    NOT_FOUND
}
unsafe extern "win64" fn RestoreAllSurfaces(_this: D) -> Hresult {
    S_OK
}
unsafe extern "win64" fn FlipToGDISurface(_this: D) -> Hresult {
    S_OK
}

// --- The screen ---

/// The sizes that the screen can have. Old games want small ones, which real ones of today do not have any more.
fn modes() -> Vec<(u32, u32)> {
    const SMALL: [(u32, u32); 6] = [(320, 200), (320, 240), (400, 300), (512, 384), (640, 400), (640, 480)];
    let mut all = dxgi::modes();
    all.extend(SMALL);
    all.sort();
    all.dedup();
    all
}
fn describe_mode(width: u32, height: u32, bits: u32, rate: u32) -> Desc {
    let format = screen_format(bits);
    Desc {
        has: has::HEIGHT | has::WIDTH | has::PITCH | has::FORMAT | has::REFRESH_RATE, width, height,
        pitch: pixels::row(format, width) as u32, number: rate, format: pixels::description(format), ..Desc::default()
    }
}
unsafe extern "win64" fn EnumDisplayModes<const NEW: bool>(this: D, flags: u32, desc: usize, context: usize, function: usize) -> Hresult {
    const WITH_RATES: u32 = 1;
    if function == 0 {
        return INVALID_PARAMETERS;
    }
    let wanted = (desc != 0).then(|| Desc::read(desc, NEW));
    let (_, _, rate) = (HOST.get().unwrap().screen)();
    let rate = if flags & WITH_RATES != 0 { rate } else { 0 };
    let f = narrow::function_at::<unsafe extern "win64" fn(usize, usize) -> i32>(function);
    let _ = this;
    for (width, height) in modes() {
        for bits in [8, 16, 32] {
            let mode = describe_mode(width, height, bits, rate);
            let fits = wanted.is_none_or(|w| {
                (w.has & has::WIDTH == 0 || w.width == width) && (w.has & has::HEIGHT == 0 || w.height == height)
                    && (w.has & has::FORMAT == 0 || w.format[3] == bits)
            });
            if fits && mode.lend(NEW, |at| f(at, context)) == 0 {
                return S_OK;
            }
        }
    }
    S_OK
}
unsafe extern "win64" fn GetDisplayMode<const NEW: bool>(this: D, out: usize) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    let (width, height, bits) = this.screen();
    describe_mode(width, height, bits, (HOST.get().unwrap().screen)().2).write(out, NEW);
    S_OK
}
unsafe extern "win64" fn SetDisplayMode(this: D, width: u32, height: u32, bits: u32) -> Hresult {
    const INVALID_MODE: Hresult = error(120);
    let host = HOST.get().unwrap();
    let now = (host.screen)();
    if !matches!(bits, 8 | 16 | 24 | 32) || !modes().contains(&(width, height)) && (now.0, now.1) != (width, height) {
        return INVALID_MODE;
    }
    let state = {
        let mut state = this.state.lock().unwrap();
        (state.mode, state.bits) = (Some((width, height)), bits);
        *state
    };
    (host.set_mode)(Some((width, height)));
    if state.is_fullscreen {
        (host.resize)(state.window, width, height);
    }
    S_OK
}
unsafe extern "win64" fn SetDisplayMode2(this: D, width: u32, height: u32, bits: u32, _rate: u32, _flags: u32) -> Hresult {
    SetDisplayMode(this, width, height, bits)
}
unsafe extern "win64" fn RestoreDisplayMode(this: D) -> Hresult {
    this.restore_mode();
    if this.is_fullscreen() {
        let host = HOST.get().unwrap();
        let (width, height, _) = (host.screen)();
        (host.resize)(this.window(), width, height);
    }
    S_OK
}
unsafe extern "win64" fn SetCooperativeLevel(this: D, window: usize, flags: u32) -> Hresult {
    const FULLSCREEN: u32 = 1;
    const NORMAL: u32 = 8;
    const EXCLUSIVE: u32 = 0x10;
    const FOCUS_WINDOW: u32 = 0x80;
    if flags & EXCLUSIVE != 0 && (flags & FULLSCREEN == 0 || window == 0) || flags & (NORMAL | EXCLUSIVE | FOCUS_WINDOW) == 0 {
        return INVALID_PARAMETERS;
    }
    let old = this.state();
    let is_fullscreen = flags & EXCLUSIVE != 0;
    if old.is_fullscreen && (!is_fullscreen || old.window != window) {
        this.leave_fullscreen();
        if !is_fullscreen {
            this.restore_mode();
        }
    }
    if flags & (NORMAL | EXCLUSIVE) == 0 {
        return S_OK;
    }
    {
        let mut state = this.state.lock().unwrap();
        (state.window, state.is_fullscreen) = (window, is_fullscreen);
    }
    if is_fullscreen && (!old.is_fullscreen || old.window != window) {
        (HOST.get().unwrap().set_fullscreen)(window, true);
    }
    S_OK
}
unsafe extern "win64" fn TestCooperativeLevel(_this: D) -> Hresult {
    S_OK
}
unsafe extern "win64" fn GetMonitorFrequency(_this: D, out: *mut u32) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    *out = (HOST.get().unwrap().screen)().2;
    S_OK
}
unsafe extern "win64" fn GetScanLine(_this: D, out: *mut u32) -> Hresult {
    const BETWEEN_PICTURES: Hresult = error(537);
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    let mut now = [0; 2];
    raster_status(&mut now);
    *out = now[1];
    if now[0] != 0 { BETWEEN_PICTURES } else { S_OK }
}
unsafe extern "win64" fn GetVerticalBlankStatus(_this: D, out: *mut i32) -> Hresult {
    if out.is_null() {
        return INVALID_PARAMETERS;
    }
    let mut now = [0; 2];
    raster_status(&mut now);
    *out = now[0] as i32;
    S_OK
}
unsafe extern "win64" fn WaitForVerticalBlank(_this: D, flags: u32, _event: usize) -> Hresult {
    const WITH_EVENT: u32 = 2;
    if flags & WITH_EVENT != 0 {
        return UNSUPPORTED;
    }
    wait_for_screen();
    S_OK
}
unsafe extern "win64" fn StartModeTest(_this: D, _modes: usize, _count: u32, _flags: u32) -> Hresult {
    S_OK
}
unsafe extern "win64" fn EvaluateMode(_this: D, _flags: u32, _seconds: usize) -> Hresult {
    const FINISHED: Hresult = error(692);
    FINISHED
}

// --- The graphics card ---

/// Programs take the numbers for ones with a sign, and some add them up.
fn video_memory() -> u32 {
    const MOST: usize = 0x2000_0000;
    dxgi::video_memory().min(MOST) as u32
}
unsafe extern "win64" fn GetAvailableVidMem(_this: D, _caps: usize, total: *mut u32, free: *mut u32) -> Hresult {
    for out in [total, free] {
        if !out.is_null() {
            *out = video_memory();
        }
    }
    S_OK
}
unsafe extern "win64" fn GetFourCCCodes(_this: D, count: *mut u32, out: usize) -> Hresult {
    if count.is_null() {
        return INVALID_PARAMETERS;
    }
    let all = pixels::codes();
    let room = std::mem::replace(&mut *count, all.len() as u32) as usize;
    if out != 0 {
        all.iter().take(room).enumerate().for_each(|(i, c)| put(out, i * 4, *c));
    }
    S_OK
}
/// DDCAPS as far as it is not zero: places and values.
fn capabilities() -> [(usize, u32); 30] {
    // Overlays, also with the formats of films and in all sizes.
    const OVERLAYS: u32 = 0x800 | 0x2000 | 0x4000;
    const MOST_OVERLAYS: u32 = 16;
    const CAPS: u32 = 1 | 0x40 | 0x80 | 0x100 | 0x200 | 0x400 | 0x8000 | 0x1_0000 | 0x2_0000 | 0x40_0000 | 0x400_0000 | 0x1000_0000
        | 0x2000_0000 | 0x4000_0000 | 0x8000_0000 | OVERLAYS;
    // No lock for the system, wide surfaces, in windows, frames without waiting, and textures that we look after.
    // The brightness of the screen can change.
    const CAPS_2: u32 = 0x800 | 0x1000 | 0x8000 | 0x2_0000 | 0x8_0000 | 0x40_0000 | 0x80_0000;
    // For copies and for overlays, for the target and for the source.
    const KEYS: u32 = 1 | 0x10 | 0x200 | 0x2000;
    // Sizes of all kinds, mirrors, and turns by 90 degrees. The high ones are for overlays.
    const EFFECTS: u32 = 0x3_fef0 | 0x1ff8_0000;
    const PALETTES: u32 = 4 | 0x40;
    const SURFACES: u32 = caps::BACK_BUFFER | caps::COMPLEX | caps::FLIP | caps::FRONT_BUFFER | caps::PLAIN | caps::PRIMARY
        | caps::SYSTEM_MEMORY | caps::TEXTURE | caps::TARGET | caps::VIDEO_MEMORY | caps::DEPTH | caps::MIPS | caps::LOCAL_MEMORY
        | caps::OVERLAY;
    // Of the 256 operations: black, a copy, and white.
    const COPY: (usize, u32) = (6, 1 << 12);
    const WHITE: (usize, u32) = (7, 1 << 31);
    let operations = |at: usize| [(at, 1), (at + COPY.0 * 4, COPY.1), (at + WHITE.0 * 4, WHITE.1)];
    let [a, b, c] = operations(100);
    let between = CAPS & !(1 | 0x400 | 0x1_0000 | 0x2_0000 | OVERLAYS);
    [
        // The sizes of overlays count in thousandths.
        (68, MOST_OVERLAYS), (136, 1), (140, 32000),
        (4, CAPS), (8, CAPS_2), (12, KEYS), (16, EFFECTS), (24, PALETTES), (56, 0x400 | 0x200 | 0x100), (60, video_memory()),
        (64, video_memory()), (76, pixels::codes().len() as u32), a, b, c, (132, SURFACES),
        // From memory to the graphics card, back, and inside of memory.
        (172, between), (176, KEYS), (180, EFFECTS), (184, 1), (184 + COPY.0 * 4, COPY.1), (216, between), (220, KEYS),
        (224, EFFECTS), (228 + COPY.0 * 4, COPY.1), (260, between), (264, KEYS), (268, EFFECTS), (272 + COPY.0 * 4, COPY.1),
        (364, SURFACES),
    ]
}
unsafe extern "win64" fn GetCaps(_this: D, card: usize, software: usize) -> Hresult {
    if card == 0 && software == 0 {
        return INVALID_PARAMETERS;
    }
    for at in [card, software].into_iter().filter(|at| *at != 0) {
        // Each version of DirectX has added something at the end.
        let size = get(at, 0) as usize;
        if !(100..=1024).contains(&size) {
            return INVALID_PARAMETERS;
        }
        std::ptr::write_bytes((at + 4) as *mut u8, 0, size - 4);
        for (place, value) in capabilities().into_iter().filter(|(place, _)| place + 4 <= size) {
            put(at, place, value);
        }
    }
    S_OK
}
/// DDDEVICEIDENTIFIER: names of 512 characters, the version, numbers, and the last one only in version 7.
unsafe extern "win64" fn GetDeviceIdentifier<const LONG: bool>(_this: D, out: usize, _flags: u32) -> Hresult {
    if out == 0 {
        return INVALID_PARAMETERS;
    }
    let all = crate::d3d9::factory::identifier(false);
    let size = if LONG { 1072 } else { 1064 };
    std::ptr::write_bytes(out as *mut u8, 0, size);
    std::ptr::copy_nonoverlapping(all.as_ptr(), out as *mut u8, all.len().min(size));
    S_OK
}
/// A depth buffer described by its number of bits.
pub fn depth_from(desc: &Desc) -> Option<u32> {
    if desc.has & has::FORMAT != 0 { pixels::from_description(desc.format) } else { depth_format(desc.number) }
}
