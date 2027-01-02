//! The device of Direct3D 8 and 9, as far as both have it in common. `nine` and `eight` have their methods.
use super::blit::{self, Tools};
use super::draw::{dirty, dirty_by, Inner, Target};
use super::factory::Factory;
use super::formats::{self, color};
use super::resource::*;
use super::settings::*;
use super::swap::{samples, Parameters, SwapChain};
use crate::com::*;
use crate::context::Region;
use crate::metal::Pool;
use crate::once;
use std::sync::{Mutex, MutexGuard};

pub struct Device {
    pub eleven: Ref<crate::device::Device>,
    pub is_eight: bool,
    pub is_ex: bool,
    pub factory: Ref<Factory>,
    /// What the program has asked for.
    pub creation: Creation,
    pub tools: Tools,
    inner: Mutex<Inner>,
}
/// D3DDEVICE_CREATION_PARAMETERS
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Creation {
    pub adapter: u32,
    pub kind: u32,
    pub window: usize,
    pub flags: u32,
}
narrow::shape!(Creation { adapter: u32, kind: u32, window: usize, flags: u32 });

impl Class for Device {
    fn interfaces(&self) -> &'static [Interface] {
        if self.is_eight { super::eight::interfaces() } else { super::nine::interfaces(self.is_ex) }
    }
}
impl Device {
    pub fn new(factory: &Ref<Factory>, creation: Creation, p: &mut Parameters) -> Result<Ref<Device>, Hresult> {
        let _pool = Pool::new();
        if p.window == 0 {
            p.window = creation.window;
        }
        let device = Device::without_window(factory, creation)?;
        let chain = SwapChain::new(&device, p)?;
        device.lock().chains.push(chain);
        device.start(p)?;
        Ok(device)
    }
    fn without_window(factory: &Ref<Factory>, creation: Creation) -> Result<Ref<Device>, Hresult> {
        let eleven = crate::device::Device::new(crate::dxgi::default_adapter(), &[], 0, false).map_err(|_| NOT_AVAILABLE)?;
        let tools = Tools::new(&eleven)?;
        let settings = Settings::new(factory.is_eight, false, 1, 1);
        Ok(Ref::new(Device {
            eleven, is_eight: factory.is_eight, is_ex: factory.is_ex, factory: factory.clone(), creation, tools,
            inner: Mutex::new(Inner::new(settings)),
        }))
    }
    /// For the older versions, which draw to surfaces of DirectDraw. The rest works as in Direct3D 8.
    pub fn for_directdraw() -> Result<Ref<Device>, Hresult> {
        let _pool = Pool::new();
        let factory = Ref::new(Factory { is_eight: true, is_ex: false });
        Device::without_window(&factory, Creation { adapter: 0, kind: 1, window: 0, flags: 0 })
    }
    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }
    pub fn chain(&self, index: u32) -> Option<Ref<SwapChain>> {
        self.lock().chains.get(index as usize).cloned()
    }
    pub fn textures_changed(&self) {
        self.lock().dirty |= dirty::TEXTURES;
    }

    // --- Settings ---

    pub fn set(&self, key: Key, dirty: u32, change: impl FnOnce(&mut Settings)) {
        let mut inner = self.lock();
        match &mut inner.recording {
            Some((settings, keys)) => {
                change(settings);
                keys.push(key);
            }
            None => {
                change(&mut inner.now);
                inner.dirty |= dirty;
            }
        }
    }
    pub fn now<R>(&self, f: impl FnOnce(&Settings) -> R) -> R {
        f(&self.lock().now)
    }
    pub fn set_render(&self, state: u32, value: u32) {
        let n = state as usize;
        if n >= rs::COUNT {
            return;
        }
        {
            let inner = self.lock();
            if inner.recording.is_none() && inner.now.render[n] == value {
                return;
            }
        }
        self.set(Key::Render(n), dirty_by(n), |s| s.render[n] = value);
    }
    pub fn set_stage(&self, stage: u32, state: u32, value: u32) {
        let (i, n) = (stage as usize, state as usize);
        if i >= 8 || n >= tss::COUNT {
            return;
        }
        let dirty = match n {
            tss::BUMP_MATRIX..=10 | tss::BUMP_SCALE | tss::BUMP_OFFSET => dirty::STATE,
            tss::CONSTANT => dirty::PIXEL_CONSTANTS,
            _ => dirty::SHADERS,
        };
        if self.now(|s| s.stages[i][n]) == value && self.lock().recording.is_none() {
            return;
        }
        self.set(Key::Stage(i, n), dirty, |s| s.stages[i][n] = value);
    }
    /// Vertex shaders have samplers of their own, with high numbers.
    pub fn sampler_slot(number: u32) -> Option<usize> {
        const FIRST_OF_VERTICES: u32 = 257;
        match number {
            0..=15 => Some(number as usize),
            FIRST_OF_VERTICES..=260 => Some((number - FIRST_OF_VERTICES) as usize + 16),
            _ => None,
        }
    }
    pub fn set_sampler(&self, i: usize, state: u32, value: u32) {
        let n = state as usize;
        if n >= sampler::COUNT || self.now(|s| s.samplers[i][n]) == value && self.lock().recording.is_none() {
            return;
        }
        self.set(Key::Sampler(i, n), dirty::TEXTURES, |s| s.samplers[i][n] = value);
    }
    pub fn set_texture(&self, i: usize, texture: Option<Ref<Texture>>) {
        if let Some(t) = &texture {
            if t.desc.pool == SYSTEM_MEMORY {
                return;
            }
        }
        // Another texture of the same kind does not lead to other shaders.
        let looks = |t: &Option<Ref<Texture>>| {
            t.as_ref().map(|t| (t.desc.kind, t.f.is_depth() && t.desc.format != formats::INTZ))
        };
        let old = self.now(|s| s.textures[i].clone());
        if old == texture && self.lock().recording.is_none() {
            return;
        }
        let dirty = if looks(&old) == looks(&texture) { dirty::TEXTURES } else { dirty::TEXTURES | dirty::SHADERS };
        self.set(Key::Texture(i), dirty, |s| s.textures[i] = texture);
    }
    pub fn set_transform(&self, which: u32, change: impl FnOnce(Matrix) -> Matrix) {
        // The fog depends on the kind of projection, and planes on both.
        let dirty = match which {
            VIEW => dirty::VERTEX_CONSTANTS | dirty::STATE,
            PROJECTION => dirty::VERTEX_CONSTANTS | dirty::STATE | dirty::SHADERS,
            _ => dirty::VERTEX_CONSTANTS,
        };
        self.set(Key::Transform(which), dirty, |s| {
            let new = change(s.transform(which));
            s.transforms.insert(which, new);
        });
    }
    pub fn light_on(&self, n: u32, on: bool) {
        self.set(Key::Light(n), dirty::SHADERS | dirty::VERTEX_CONSTANTS, |s| s.lights.entry(n).or_insert((Light::DEFAULT, false)).1 = on);
    }
    pub fn set_light(&self, n: u32, light: Light) -> Hresult {
        if !(1..=3).contains(&light.kind) {
            return INVALID_CALL;
        }
        self.set(Key::Light(n), dirty::SHADERS | dirty::VERTEX_CONSTANTS, |s| s.lights.entry(n).or_insert((light, false)).0 = light);
        S_OK
    }
    /// Constants for vertex shaders, 0, or pixel shaders, 1. Vectors of four numbers.
    pub unsafe fn set_floats(&self, stage: usize, start: u32, data: *const [f32; 4], count: u32) -> Hresult {
        let (start, count) = (start as usize, count as usize);
        if data.is_null() || start + count > 256 {
            return INVALID_CALL;
        }
        let values = std::slice::from_raw_parts(data, count);
        let mut inner = self.lock();
        let inner = &mut *inner;
        let settings = match &mut inner.recording {
            Some((settings, keys)) => {
                keys.extend((start..start + count).map(|n| Key::Float(stage, n)));
                settings
            }
            None => {
                inner.dirty |= constants_of(stage);
                &mut inner.now
            }
        };
        settings.constants[stage].floats[start..start + count].copy_from_slice(values);
        S_OK
    }
    pub unsafe fn get_floats(&self, stage: usize, start: u32, out: *mut [f32; 4], count: u32) -> Hresult {
        let (start, count) = (start as usize, count as usize);
        if out.is_null() || start + count > 256 {
            return INVALID_CALL;
        }
        self.now(|s| std::ptr::copy_nonoverlapping(s.constants[stage].floats[start..].as_ptr(), out, count));
        S_OK
    }

    // --- Blocks of settings ---

    pub fn begin_block(&self) -> Hresult {
        let mut inner = self.lock();
        if inner.recording.is_some() {
            return INVALID_CALL;
        }
        inner.recording = Some((inner.now.clone(), Vec::new()));
        S_OK
    }

    // --- Targets ---

    pub fn set_target(&self, index: usize, target: Option<Target>) -> Hresult {
        if index >= 4 || target.is_none() && index == 0 {
            return INVALID_CALL;
        }
        if target.as_ref().is_some_and(|t| t.texture.desc.usage & usage::RENDER_TARGET == 0) {
            return INVALID_CALL;
        }
        let mut inner = self.lock();
        if let Some(t) = target.as_ref().filter(|_| index == 0) {
            let [width, height, _] = t.texture.size(t.sub);
            inner.now.viewport = Viewport { x: 0, y: 0, width, height, least: 0.0, most: 1.0 };
            inner.now.scissor = [0, 0, width as i32, height as i32];
        }
        inner.targets[index] = target;
        inner.dirty |= dirty::TARGETS | dirty::VIEWPORT | dirty::FIXED | dirty::STATE | dirty::VERTEX_CONSTANTS;
        S_OK
    }
    pub fn set_depth(&self, target: Option<Target>) -> Hresult {
        if target.as_ref().is_some_and(|t| !t.texture.f.is_depth()) {
            return INVALID_CALL;
        }
        let mut inner = self.lock();
        inner.depth = target;
        inner.dirty |= dirty::TARGETS;
        S_OK
    }
    pub unsafe fn clear(&self, count: u32, rects: *const [i32; 4], flags: u32, value: u32, depth: f32, stencil: u32) -> Hresult {
        const TARGET: u32 = 1;
        const DEPTH: u32 = 2;
        const STENCIL: u32 = 4;
        let (targets, depth_target, v, scissor) = {
            let inner = self.lock();
            let scissor = (inner.now.render[rs::SCISSOR] != 0).then_some(inner.now.scissor);
            (inner.targets.clone(), inner.depth.clone(), inner.now.viewport, scissor)
        };
        let Some(first) = targets[0].as_ref().or(depth_target.as_ref()) else { return S_OK };
        if flags & (DEPTH | STENCIL) != 0 && depth_target.is_none() {
            return INVALID_CALL;
        }
        let cut = |a: [u32; 4], b: [u32; 4]| [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
        let positive = |r: [i32; 4]| r.map(|n| n.max(0) as u32);
        let [width, height, _] = first.texture.size(first.sub);
        let mut area = cut([0, 0, width, height], [v.x, v.y, v.x.saturating_add(v.width), v.y.saturating_add(v.height)]);
        if let Some(scissor) = scissor {
            area = cut(area, positive(scissor));
        }
        let mut parts = vec![area];
        if count > 0 && !rects.is_null() {
            parts = std::slice::from_raw_parts(rects, count as usize).iter().map(|r| cut(area, positive(*r))).collect();
        }
        parts.retain(|p| p[0] < p[2] && p[1] < p[3]);
        let _pool = Pool::new();
        let mut views = Vec::new();
        if flags & TARGET != 0 {
            for t in targets.iter().flatten() {
                views.extend(t.texture.target(t.sub, false));
                t.texture.was_drawn(t.sub);
            }
        }
        let depth_view = depth_target.filter(|_| flags & (DEPTH | STENCIL) != 0).and_then(|t| {
            t.texture.was_drawn(t.sub);
            t.texture.target(t.sub, false)
        });
        let depth = (flags & DEPTH != 0).then_some(depth.clamp(0.0, 1.0));
        let stencil = (flags & STENCIL != 0).then_some(stencil as u8);
        blit::clear(self, &views, depth_view.as_ref(), &parts, color(value), depth, stencil);
        S_OK
    }

    // --- Drawing ---


    // --- New objects ---

    /// Copies a part without changing its size.
    pub fn copy(&self, from: &Ref<Texture>, from_sub: u32, part: Option<Region>, to: &Ref<Texture>, to_sub: u32, at: [u32; 2]) -> Hresult {
        let _pool = Pool::new();
        if to.desc.pool != DEFAULT {
            return from.copy_to(from_sub, part, to, to_sub, at);
        }
        if from.desc.pool != DEFAULT && from.desc.format == to.desc.format {
            return if to.update_from(to_sub, [at[0], at[1], 0], from, from_sub, part).is_some() { S_OK } else { INVALID_CALL };
        }
        let [width, height, _] = from.size(from_sub);
        let part = part.unwrap_or(Region { left: 0, top: 0, front: 0, right: width, bottom: height, back: 1 });
        let (right, bottom) = (at[0] + part.right - part.left, at[1] + part.bottom - part.top);
        let target = Region { left: at[0], top: at[1], front: 0, right, bottom, back: 1 };
        if blit::stretch(self, from, from_sub, Some(part), to, to_sub, Some(target), false) { S_OK } else { INVALID_CALL }
    }
    pub fn set_palette(&self, n: u32, entries: [[u8; 4]; 256]) {
        let mut inner = self.lock();
        inner.palettes.insert(n, Box::new(entries));
    }
}
/// What needs the object itself, to give it to new ones.
impl Ref<Device> {
    /// Everything gets the values of a new device.
    fn start(&self, p: &Parameters) -> Result<(), Hresult> {
        let depth = if p.has_depth != 0 {
            let samples = samples(self, p.samples, p.quality).ok_or(INVALID_CALL)?;
            let desc = TextureDesc {
                kind: kind::SURFACE, width: p.width, height: p.height, depth: 1, levels: 1, usage: usage::DEPTH_STENCIL,
                format: p.depth_format, pool: DEFAULT, samples,
            };
            if !formats::of(p.depth_format).is_some_and(|f| f.is_depth()) {
                return Err(INVALID_CALL);
            }
            Some(Target { texture: Texture::new(self, desc)?, sub: 0 })
        } else {
            None
        };
        let mut inner = self.lock();
        let buffer = inner.chains[0].buffer();
        inner.now = Settings::new(self.is_eight, depth.is_some(), p.width, p.height);
        inner.recording = None;
        inner.targets = [Some(Target { texture: buffer, sub: 0 }), None, None, None];
        inner.depth = depth;
        inner.dirty = dirty::ALL;
        Ok(())
    }
    pub fn reset(&self, p: &mut Parameters) -> Hresult {
        let _pool = Pool::new();
        let chain = {
            let mut inner = self.lock();
            inner.targets = Default::default();
            inner.depth = None;
            inner.chains.truncate(1);
            inner.chains[0].clone()
        };
        match chain.reset(self, p).and_then(|_| self.start(p)) {
            Ok(()) => S_OK,
            Err(e) => e,
        }
    }
    pub fn end_block(&self) -> Option<Ref<StateBlock>> {
        let (settings, keys) = self.lock().recording.take()?;
        Some(StateBlock::new(self, keys, settings))
    }
    pub fn new_block(&self, kind: u32) -> Option<Ref<StateBlock>> {
        let now = self.now(Settings::clone);
        StateBlock::keys_of(kind, &now).map(|keys| StateBlock::new(self, keys, now))
    }
    pub fn draw(&self, primitive: u32, start: u32, count: u32) -> Hresult {
        self.lock().draw(self, primitive, start, count);
        S_OK
    }
    pub fn draw_indexed(&self, primitive: u32, base: i32, start: u32, count: u32) -> Hresult {
        self.lock().draw_indexed(self, primitive, base, start, count);
        S_OK
    }
    pub unsafe fn draw_given(&self, primitive: u32, count: u32, data: *const u8, stride: u32) -> Hresult {
        let Some(vertices) = super::draw::vertex_count(primitive, count) else { return INVALID_CALL };
        if data.is_null() {
            return INVALID_CALL;
        }
        let bytes = std::slice::from_raw_parts(data, vertices as usize * stride as usize);
        let mut inner = self.lock();
        inner.draw_given(self, primitive, bytes, stride, None, count);
        inner.now.streams[0] = Stream { buffer: None, offset: 0, stride: 0 };
        S_OK
    }
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn draw_given_indexed(
        &self, primitive: u32, first: u32, vertices: u32, count: u32, indices: *const u8, format: u32, data: *const u8,
        stride: u32,
    ) -> Hresult {
        let Some(number) = super::draw::vertex_count(primitive, count) else { return INVALID_CALL };
        if data.is_null() || indices.is_null() {
            return INVALID_CALL;
        }
        let is_wide = format == formats::INDEX32;
        let indices = std::slice::from_raw_parts(indices, number as usize * if is_wide { 4 } else { 2 });
        let bytes = std::slice::from_raw_parts(data, (first + vertices) as usize * stride as usize);
        let mut inner = self.lock();
        inner.draw_given(self, primitive, bytes, stride, Some((indices, is_wide)), count);
        inner.now.streams[0] = Stream { buffer: None, offset: 0, stride: 0 };
        inner.now.indices = None;
        S_OK
    }
    pub unsafe fn give_texture(&self, desc: TextureDesc, out: *mut usize) -> Hresult {
        self.give_shared_texture(desc, out, std::ptr::null_mut())
    }
    /// The handle is null for a texture that only this device uses. Others need a device of Direct3D 9Ex.
    pub unsafe fn give_shared_texture(&self, desc: TextureDesc, out: *mut usize, handle: *mut usize) -> Hresult {
        if out.is_null() || !handle.is_null() && !self.is_ex {
            return INVALID_CALL;
        }
        *out = 0;
        let _pool = Pool::new();
        let result = Texture::maybe_shared(self, desc, handle.as_mut());
        match result {
            Ok(texture) if desc.kind == kind::SURFACE => texture.surface(0).unwrap().give_to(out),
            Ok(texture) => texture.give_to(out),
            Err(e) => {
                once(format!("a program cannot have such a texture: {desc:?}"));
                return e;
            }
        }
        S_OK
    }
    pub unsafe fn give_buffer(&self, is_index: bool, size: u32, usage: u32, format: u32, pool: u32, out: *mut usize) -> Hresult {
        if out.is_null() {
            return INVALID_CALL;
        }
        *out = 0;
        let _pool = Pool::new();
        match Buffer::new(self, is_index, size, usage, format, pool) {
            Ok(buffer) => {
                buffer.give_to(out);
                S_OK
            }
            Err(e) => e,
        }
    }
}
pub fn constants_of(stage: usize) -> u32 {
    if stage == 0 { dirty::VERTEX_CONSTANTS } else { dirty::PIXEL_CONSTANTS }
}
