//! Fills and copies parts of pictures by drawing a rectangle, for what Metal can only do with whole ones.
use super::asm::{Assembler, Result, Shape};
use super::device::Device;
use super::draw::dirty;
use super::formats;
use super::resource::{kind, new_buffer, Texture};
use crate::com::*;
use crate::context::{Constants, Mapped, Region, VertexBuffer, PIXEL, VERTEX};
use crate::dxbc::{system, Component, Stage};
use crate::metal::Pool;
use crate::once;
use crate::resource::{bind, create, create_view, Desc, Resource, View, ViewKind};
use crate::state::*;

/// What these functions need again and again.
pub struct Tools {
    vertex: Ref<Shader>,
    fill: Ref<Shader>,
    copy: Ref<Shader>,
    /// Leaves out texels without alpha.
    copy_keyed: Ref<Shader>,
    layout: Ref<InputLayout>,
    buffer: Ref<Resource>,
    raster: Ref<Raster>,
    blend: Ref<Blend>,
    /// By whether depth and the stencil are written.
    depths: [Ref<Depth>; 4],
    samplers: [Ref<Sampler>; 2],
}
impl Tools {
    pub fn new(device: &Ref<crate::device::Device>) -> std::result::Result<Tools, Hresult> {
        let shader = |stage, write: fn(&mut Assembler) -> Result| {
            let mut a = Assembler::new(stage, 0);
            let made = write(&mut a).and_then(|_| a.finish()).map_err(|e| {
                once(format!("a shader for copies is wrong: {e}"));
                E_FAIL
            });
            made.map(|s| Shader::from_tokens(device, s))
        };
        let vertex = shader(Stage::Vertex, |a| {
            let position = a.input("POSITION", 0, Component::Float);
            let from = a.input("TEXCOORD", 0, Component::Float);
            let to = a.output("SV_POSITION", 0);
            let out = a.output("TEXCOORD", 0);
            a.lines(&format!("mov {to}.xyzw, {position}.xyzw\nmov {out}.xyzw, {from}.xyzw"))
        })?;
        let fill = shader(Stage::Pixel, |a| {
            a.input_from("SV_POSITION", 0, system::POSITION, Component::Float, super::asm::LINEAR);
            let color = a.input("TEXCOORD", 0, Component::Float);
            let to = a.output("SV_TARGET", 0);
            a.line(&format!("mov {to}.xyzw, {color}.xyzw"))
        })?;
        let copy = shader(Stage::Pixel, |a| {
            a.input_from("SV_POSITION", 0, system::POSITION, Component::Float, super::asm::LINEAR);
            let from = a.input("TEXCOORD", 0, Component::Float);
            let to = a.output("SV_TARGET", 0);
            a.texture(0, Shape::Flat);
            a.line(&format!("sample {to}.xyzw, {from}.xyxx, t0.xyzw, s0"))
        })?;
        let copy_keyed = shader(Stage::Pixel, |a| {
            a.input_from("SV_POSITION", 0, system::POSITION, Component::Float, super::asm::LINEAR);
            let from = a.input("TEXCOORD", 0, Component::Float);
            let to = a.output("SV_TARGET", 0);
            a.texture(0, Shape::Flat);
            let t = a.temporary();
            a.lines(&format!("
                sample {t}.xyzw, {from}.xyxx, t0.xyzw, s0
                mov {to}.xyzw, {t}.xyzw
                lt {t}.x, {t}.w, l(0.002)
                discard_nz {t}.x"))
        })?;
        const FLOATS: u32 = 2;
        let attribute = |name, offset| Attribute::new(name, 0, FLOATS, 0, offset, None).unwrap();
        let address = device.address();
        let depth = |i: usize| {
            const ALWAYS: u32 = 8;
            const KEEP: u32 = 1;
            const REPLACE: u32 = 3;
            let face = [KEEP, KEEP, REPLACE, ALWAYS];
            let desc = DepthDesc {
                enabled: (i & 1 != 0) as i32, writes: 1, compare: ALWAYS, stencil: (i & 2 != 0) as i32, read_mask: 255,
                write_mask: 255, faces: [face; 2],
            };
            made(|out| unsafe { CreateDepthStencilState(from_address(address), &desc, out) })
        };
        let sampler = |filter| {
            const CLAMP: u32 = 3;
            let desc = SamplerDesc {
                filter, address: [CLAMP; 3], bias: 0.0, anisotropy: 1, compare: 8, border: [0.0; 4], min_lod: 0.0, max_lod: f32::MAX,
            };
            made(|out| unsafe { CreateSamplerState(from_address(address), &desc, out) })
        };
        let raster = RasterDesc { cull: 1, depth_clip: 0, ..RasterDesc::DEFAULT };
        let blend = BlendDesc { alpha_to_coverage: 0, independent: 0, targets: [TargetBlend::DEFAULT; 8] };
        const LINEAR_FILTER: u32 = 0x14;
        Ok(Tools {
            vertex, fill, copy, copy_keyed, layout: InputLayout::from_attributes(device, vec![attribute("POSITION", 0), attribute("TEXCOORD", 16)]),
            buffer: new_buffer(device, 4 * 32)?,
            raster: made(|out| unsafe { CreateRasterizerState1(from_address(address), &raster, out) })?,
            blend: made(|out| unsafe { CreateBlendState1(from_address(address), &blend, out) })?,
            depths: [depth(0)?, depth(1)?, depth(2)?, depth(3)?],
            samplers: [sampler(0)?, sampler(LINEAR_FILTER)?],
        })
    }
}
/// Draws a rectangle. `corners` has what the pixel shader gets at the left upper and at the right lower corner.
fn draw(
    device: &Device, targets: [Option<&Ref<View>>; 2], size: [u32; 2], part: [u32; 4], depth: f32, corners: [[f32; 4]; 2],
    what: impl FnOnce(&Tools, &mut crate::context::Bound),
) {
    let tools = &device.tools;
    let context = device.eleven.context();
    let x = |n: u32| n as f32 / size[0] as f32 * 2.0 - 1.0;
    let y = |n: u32| 1.0 - n as f32 / size[1] as f32 * 2.0;
    let [left, top, right, bottom] = part;
    let corner = |is_right: bool, is_bottom: bool| {
        let [a, b] = corners;
        let from = [if is_right { b[0] } else { a[0] }, if is_bottom { b[1] } else { a[1] }, a[2], a[3]];
        [[x(if is_right { right } else { left }), y(if is_bottom { bottom } else { top }), depth, 1.0], from]
    };
    let vertices = [corner(false, false), corner(true, false), corner(false, true), corner(true, true)];
    const DISCARD: u32 = 4;
    let mut mapped = Mapped::default();
    if context.map(&tools.buffer, 0, DISCARD, 0, &mut mapped) != S_OK {
        return;
    }
    unsafe { (mapped.memory as *mut [[[f32; 4]; 2]; 4]).write(vertices) };
    {
        let mut state = context.change();
        let b = &mut state.bound;
        b.targets = std::array::from_fn(|i| if i == 0 { targets[0].cloned() } else { None });
        b.depth_target = targets[1].cloned();
        b.viewports = vec![[0.0, 0.0, size[0] as f32, size[1] as f32, 0.0, 1.0]];
        b.vertices[0] = Some(VertexBuffer { buffer: tools.buffer.clone(), stride: 32, offset: 0 });
        b.stages[VERTEX].shader = Some(tools.vertex.clone());
        b.stages[PIXEL].constants = [const { None::<Constants> }; 14];
        b.stages[PIXEL].views = [const { None }; 128];
        (b.layout, b.raster, b.blend) = (Some(tools.layout.clone()), Some(tools.raster.clone()), Some(tools.blend.clone()));
        const STRIP: u32 = 5;
        (b.topology, b.sample_mask) = (STRIP, !0);
        what(tools, b);
        state.targets_change();
        state.draw(4, 0, 1, 0);
        // The targets may be read next.
        state.bound.stages[PIXEL].views[0] = None;
    }
}
/// Fills parts of pictures of the same size with a colour, and depth and the stencil with numbers.
pub fn clear(
    device: &Device, colors: &[Ref<View>], depth_view: Option<&Ref<View>>, parts: &[[u32; 4]], color: [f32; 4], depth: Option<f32>,
    stencil: Option<u8>,
) {
    let _pool = Pool::new();
    let size = |v: &Ref<View>| {
        let size = v.resource.desc.size(v.first_level);
        [size.0, size.1]
    };
    let is_whole = |v: &Ref<View>, part: &[u32; 4]| part[..2] == [0, 0] && part[2] >= size(v)[0] && part[3] >= size(v)[1];
    for part in parts {
        for view in colors {
            if is_whole(view, part) {
                device.eleven.context().lock().clear(view.clone(), color, None, None);
                continue;
            }
            draw(device, [Some(view), None], size(view), *part, 0.0, [color; 2], |tools, bound| {
                bound.stages[PIXEL].shader = Some(tools.fill.clone());
                bound.depth = Some(tools.depths[0].clone());
            });
        }
        let Some(view) = depth_view.filter(|_| depth.is_some() || stencil.is_some()) else { continue };
        if is_whole(view, part) {
            device.eleven.context().lock().clear(view.clone(), color, depth, stencil);
            continue;
        }
        draw(device, [None, Some(view)], size(view), *part, depth.unwrap_or(0.0), [[0.0; 4]; 2], |tools, bound| {
            bound.stages[PIXEL].shader = None;
            bound.depth = Some(tools.depths[depth.is_some() as usize | (stencil.is_some() as usize) << 1].clone());
            bound.stencil_reference = stencil.unwrap_or(0).into();
        });
    }
    device.lock().dirty = dirty::ALL;
}
/// Copies a part of a picture to a part of another one, which may have another size and format.
#[allow(clippy::too_many_arguments)]
pub fn stretch(
    device: &Device, from: &Ref<Texture>, from_sub: u32, source: Option<Region>, to: &Ref<Texture>, to_sub: u32,
    target: Option<Region>, is_smooth: bool,
) -> bool {
    let shader = device.tools.copy.clone();
    stretch_with(device, from, from_sub, source, to, to_sub, target, is_smooth, shader, false)
}
/// The same without texels that have no alpha.
pub fn stretch_keyed(
    device: &Device, from: &Ref<Texture>, from_sub: u32, source: Option<Region>, to: &Ref<Texture>, to_sub: u32,
    target: Option<Region>,
) -> bool {
    let shader = device.tools.copy_keyed.clone();
    stretch_with(device, from, from_sub, source, to, to_sub, target, false, shader, true)
}
#[allow(clippy::too_many_arguments)]
fn stretch_with(
    device: &Device, from: &Ref<Texture>, from_sub: u32, source: Option<Region>, to: &Ref<Texture>, to_sub: u32,
    target: Option<Region>, is_smooth: bool, shader: Ref<Shader>, must_draw: bool,
) -> bool {
    let _pool = Pool::new();
    let whole = |t: &Texture, sub| {
        let [right, bottom, back] = t.size(sub);
        Region { left: 0, top: 0, front: 0, right, bottom, back }
    };
    let source = source.unwrap_or(whole(from, from_sub));
    let target = target.unwrap_or(whole(to, to_sub));
    let (Some(mut resource), Some(to_resource)) = (from.ready(None), to.ready(None)) else { return false };
    let mut sub = from_sub;
    let context = device.eleven.context();
    let size = |r: &Region| (r.right.saturating_sub(r.left), r.bottom.saturating_sub(r.top));
    if size(&source).0 == 0 || size(&source).1 == 0 || size(&target).0 == 0 || size(&target).1 == 0 {
        return true;
    }
    if resource.desc.samples > 1 && to_resource.desc.samples != resource.desc.samples {
        if from.f.is_depth() {
            once("depth with several samples cannot be copied".into());
            return false;
        }
        let desc = Desc { samples: 1, quality: 0, bind: bind::RENDER_TARGET | 8, mips: 1, array: 1, ..resource.desc };
        let null = narrow::List(std::ptr::null_mut());
        let Ok(single) = made::<Resource>(|out| unsafe { create(&device.eleven, desc, null, out) }) else { return false };
        context.lock().resolve(&single, 0, &resource, sub);
        (resource, sub) = (single, 0);
    }
    if !must_draw && size(&source) == size(&target) && resource.desc.format == to_resource.desc.format {
        context.lock().copy(&to_resource, to_sub, [target.left, target.top, 0], &resource, sub, Some(source));
        to.was_drawn(to_sub);
        return true;
    }
    let Some(view) = to.target(to_sub, false).filter(|_| !from.f.is_depth() && !to.f.is_depth()) else {
        once(format!("copies from the format {} to {} with another size are not supported", from.desc.format, to.desc.format));
        return false;
    };
    if from.desc.kind == kind::CUBE_TEXTURE || from.desc.kind == kind::VOLUME_TEXTURE {
        once("stretching a part of a cube or of a volume is not supported".into());
        return false;
    }
    const FLAT: u32 = 4;
    let desc = [if resource.desc.format == 0 { from.f.dxgi } else { resource.desc.format }, FLAT, sub, 1, 0, 0];
    let address = unsafe { from_address::<Resource>(resource.address()) };
    let Ok(input) = made::<View>(|out| unsafe {
        create_view(&device.eleven, ViewKind::ShaderResource, address, desc.as_ptr(), out)
    }) else {
        return false;
    };
    let (w, h, _) = resource.desc.size(sub);
    let at = |x: u32, y: u32| [x as f32 / w as f32, y as f32 / h as f32, 0.0, 0.0];
    let corners = [at(source.left, source.top), at(source.right, source.bottom)];
    let [width, height, _] = to.size(to_sub);
    let part = [target.left, target.top, target.right.min(width), target.bottom.min(height)];
    draw(device, [Some(&view), None], [width, height], part, 0.0, corners, |tools, bound| {
        bound.stages[PIXEL].shader = Some(shader);
        bound.stages[PIXEL].views[0] = Some(input);
        bound.stages[PIXEL].samplers[0] = Some(tools.samplers[is_smooth as usize].clone());
        bound.depth = Some(tools.depths[0].clone());
    });
    to.was_drawn(to_sub);
    device.lock().dirty = dirty::ALL;
    true
}
/// Fills a part of a picture that may also be in the memory of the program only.
pub fn fill(device: &Device, to: &Ref<Texture>, sub: u32, part: Option<Region>, color: u32) -> Hresult {
    let [width, height, _] = to.size(sub);
    let part = part.map_or([0, 0, width, height], |p| [p.left, p.top, p.right.min(width), p.bottom.min(height)]);
    if part[0] >= part[2] || part[1] >= part[3] {
        return S_OK;
    }
    if let Some(view) = to.target(sub, false).filter(|_| to.f.is_target()) {
        clear(device, &[view], None, &[part], formats::color(color), None, None);
        to.was_drawn(sub);
        return S_OK;
    }
    super::resource::NOT_AVAILABLE
}
