//! Pipeline states.
use super::root::{self, new_root_signature, Register, RootSignature, Source};
use super::*;
use crate::context::{new_pipeline, PipelineKey, Recipe, TARGETS, VERTEX_BUFFERS};
use crate::dxbc::Stage;
use crate::dxil::Class as Chosen;
use crate::format::{self, format};
use crate::metal::{self, Obj};
use crate::msl::Kind;
use crate::once;
use crate::state::*;
use crate::work::{self, Later};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

const ID3D12_PIPELINE_STATE: Guid = guid(0x765a30f3, 0xf624, 0x4c6f, 0xa828_ace948622445);

/// A shader, and where it finds each of its bindings.
pub struct Part {
    pub code: Arc<Code>,
    dual_source: bool,
    visibility: u32,
    sources: OnceLock<Vec<Option<Source>>>,
}
impl Part {
    fn new(code: Arc<Code>, dual_source: bool, visibility: u32) -> Part {
        Part { code, dual_source, visibility, sources: OnceLock::new() }
    }
    /// Waits until the shader is compiled.
    pub fn compiled(&self) -> Option<&Compiled> {
        self.code.compiled(self.dual_source)
    }
    /// Whether the shader chooses descriptors itself, so that Metal does not know what it uses.
    pub fn chooses(&self) -> bool {
        let is_choice = |b: &crate::msl::Binding| matches!(b.kind, Kind::Table(_) | Kind::Heap(_));
        self.compiled().is_some_and(|c| c.bindings.iter().any(is_choice))
    }
    /// One for each binding of the compiled shader.
    pub fn sources(&self, compiled: &Compiled, root: &RootSignature) -> &[Option<Source>] {
        self.sources.get_or_init(|| {
            let device = root.device().get();
            compiled.bindings.iter().map(|b| {
                let kind = match b.kind {
                    Kind::Constants => Register::Constants,
                    Kind::Texture | Kind::Buffer => Register::Resource,
                    Kind::Sampler => Register::Sampler,
                    Kind::UavTexture | Kind::UavBuffer | Kind::Counter => Register::Access,
                    Kind::Table(class) => match class {
                        Chosen::Resource => Register::Resource,
                        Chosen::Access => Register::Access,
                        Chosen::Constants => Register::Constants,
                        Chosen::Sampler => Register::Sampler,
                    },
                    Kind::Sizes | Kind::Heap(_) => return None,
                };
                let (register, space) = self.code.register(compiled, b.slot);
                let source = root.layout.source(&device, self.visibility, kind, register, space);
                if source.is_none() {
                    once(format!("a root signature has no {kind:?} {register} in space {space}, but a shader uses it"));
                }
                source
            }).collect()
        })
    }
}
pub struct Graphics {
    pub vertex: Part,
    pub pixel: Option<Part>,
    geometry: Option<Arc<Code>>,
    pub attributes: Arc<Vec<Attribute>>,
    blend: BlendDesc<TargetBlend>,
    dual_source: bool,
    pub sample_mask: u32,
    pub raster: RasterDesc,
    pub depth: Obj,
    /// MTLPrimitiveTopologyClass
    pub topology: usize,
    /// One for each combination of targets and vertex sizes. There is hardly ever more than one.
    made: Mutex<HashMap<PipelineKey, Arc<Later<Option<Obj>>>>>,
}
pub enum Work {
    Graphics(Box<Graphics>),
    Compute(Part),
}
pub struct Pipeline {
    device: Back<Device>,
    id: u64,
    pub root: Ref<RootSignature>,
    pub work: Work,
}
impl Child for Pipeline {
    fn device(&self) -> &Back<Device> {
        &self.device
    }
}
impl Class for Pipeline {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Pipeline, "ID3D12PipelineState";
            [ID3D12_PIPELINE_STATE, ID3D12_PAGEABLE, ID3D12_DEVICE_CHILD, ID3D12_OBJECT] {
                (get_private::<Pipeline>) (set_private::<Pipeline>) (set_private_interface::<Pipeline>)
                (SetName::<Pipeline>) (GetDevice::<Pipeline>) GetCachedBlob
            })
    }
    fn used(&self, yes: bool) {
        self.device.used(yes);
    }
}
/// There is nothing worth keeping, since macOS has its own cache. But programs want some bytes.
unsafe extern "win64" fn GetCachedBlob(this: This<Pipeline>, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let mut bytes = b"gunnlod ".to_vec();
    bytes.extend(this.id.to_le_bytes());
    Ref::new(Blob(bytes)).give_to(out);
    S_OK
}

impl Graphics {
    /// The pipeline for these targets and vertices. Another thread makes it.
    pub fn made(&self, key: PipelineKey) -> Arc<Later<Option<Obj>>> {
        let mut made = self.made.lock().unwrap();
        if let Some(pipeline) = made.get(&key) {
            return pipeline.clone();
        }
        let recipe = Recipe {
            key: key.clone(),
            vertex: self.vertex.code.clone(),
            pixel: self.pixel.as_ref().map(|p| p.code.clone()),
            geometry: self.geometry.clone(),
            attributes: Some(self.attributes.clone()),
            blend: self.blend,
            dual_source: self.dual_source,
        };
        let make = move || crate::timed("a pipeline", || new_pipeline(&recipe).map_err(once).ok());
        let pipeline = Arc::new(Later::new(false, make));
        made.insert(key, pipeline.clone());
        pipeline
    }
}
impl Pipeline {
    pub fn id(&self) -> u64 {
        self.id
    }
}

/// D3D12_SHADER_BYTECODE
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bytes {
    data: *const u8,
    len: usize,
}
/// D3D12_RASTERIZER_DESC
#[repr(C)]
struct RasterDesc12 {
    fill: u32,
    cull: u32,
    front_counter_clockwise: i32,
    bias: i32,
    bias_clamp: f32,
    slope_bias: f32,
    depth_clip: i32,
    multisample: i32,
    smooth_lines: i32,
    forced_samples: u32,
    conservative: u32,
}
/// D3D12_INPUT_LAYOUT_DESC
#[repr(C)]
struct Elements {
    first: *const InputElement,
    count: u32,
}
/// D3D12_GRAPHICS_PIPELINE_STATE_DESC
#[repr(C)]
pub struct GraphicsDesc {
    root: This<RootSignature>,
    /// Vertex, pixel, domain, hull and geometry shader.
    shaders: [Bytes; 5],
    stream_entries: usize,
    stream_count: u32,
    stream_strides: usize,
    stream_stride_count: u32,
    stream: u32,
    blend: BlendDesc<TargetBlend>,
    sample_mask: u32,
    raster: RasterDesc12,
    depth: DepthDesc,
    elements: Elements,
    strip_cut: u32,
    topology: u32,
    target_count: u32,
    targets: [u32; 8],
    depth_format: u32,
    samples: [u32; 2],
    nodes: u32,
    cached: Bytes,
    flags: u32,
}
/// D3D12_COMPUTE_PIPELINE_STATE_DESC
#[repr(C)]
pub struct ComputeDesc {
    root: This<RootSignature>,
    shader: Bytes,
    nodes: u32,
    cached: Bytes,
    flags: u32,
}

impl Bytes {
    unsafe fn get(&self) -> Option<&'static [u8]> {
        code(self.data, self.len)
    }
    /// The compiled shader. Its translation starts in the background.
    unsafe fn code(&self, device: &Device, stage: Stage) -> Result<Arc<Code>, Hresult> {
        let bytes = self.get().ok_or(E_INVALIDARG)?;
        device.code(bytes, || match Program::read(bytes) {
            Ok(shader) if shader.stage() == stage => Ok(Code::new(stage, Some(shader))),
            Ok(_) => Err(E_INVALIDARG),
            Err(e) => {
                once(format!("a {stage:?} shader cannot be read: {e}"));
                Ok(Code::new(stage, None))
            }
        })
    }
}
/// The root signature that the program names, or the one in the shader.
unsafe fn root_of(device: &Ref<Device>, named: This<RootSignature>, shaders: &[Bytes]) -> Result<Ref<RootSignature>, Hresult> {
    let in_shader = || shaders.iter().filter_map(|s| s.get()).find_map(|s| new_root_signature(device, s));
    named.get().or_else(in_shader).ok_or(E_INVALIDARG)
}

unsafe fn graphics(device: &Ref<Device>, d: &GraphicsDesc) -> Result<Ref<Pipeline>, Hresult> {
    let root = root_of(device, d.root, &d.shaders)?;
    let [vertex, pixel, domain, hull, geometry] = d.shaders;
    if domain.len != 0 || hull.len != 0 {
        once("tessellation is not supported, what it draws is missing".into());
    }
    if d.stream_count != 0 {
        once("writing vertices to buffers is not supported".into());
    }
    let vertex = vertex.code(device, Stage::Vertex)?;
    let pixel = if pixel.len == 0 { None } else { Some(pixel.code(device, Stage::Pixel)?) };
    let geometry = if geometry.len == 0 { None } else { Some(geometry.code(device, Stage::Geometry)?) };
    let r = &d.raster;
    let raster = RasterDesc {
        fill: r.fill, cull: r.cull, front_counter_clockwise: r.front_counter_clockwise, bias: r.bias, bias_clamp: r.bias_clamp,
        slope_bias: r.slope_bias, depth_clip: r.depth_clip, scissor: 1, multisample: r.multisample,
        smooth_lines: r.smooth_lines, forced_samples: r.forced_samples,
    };
    let is_wrong = !(1..=3).contains(&raster.cull) || !d.depth.is_valid() || d.target_count > 8 || !(1..=4).contains(&d.topology);
    if is_wrong {
        return Err(E_INVALIDARG);
    }
    let attributes = attributes(d.elements.first, d.elements.count).ok_or(E_INVALIDARG)?;
    let dual_source = d.blend.is_dual_source();
    let mut depth = d.depth;
    if d.depth_format == 0 {
        depth = DepthDesc::OFF;
    }
    let gpu = metal::device().ok_or(E_FAIL)?;
    let work = Graphics {
        vertex: Part::new(vertex, false, root::VERTEX),
        pixel: pixel.map(|p| Part::new(p, dual_source, root::PIXEL)),
        geometry,
        attributes: Arc::new(attributes),
        blend: d.blend,
        dual_source,
        sample_mask: d.sample_mask,
        raster,
        depth: depth.object(gpu).ok_or(E_FAIL)?,
        topology: d.topology as usize,
        made: Mutex::default(),
    };

    // What the program will most likely draw with it, so that the pipeline is ready by then.
    if d.topology < 4 {
        let mut strides = [0; VERTEX_BUFFERS];
        for a in work.attributes.iter() {
            let stride: &mut u32 = &mut strides[a.slot as usize];
            *stride = (*stride).max((a.offset + a.format.bytes).next_multiple_of(4));
        }
        let mut colors = [0; TARGETS];
        for (color, dxgi) in colors.iter_mut().zip(d.targets).take(d.target_count as usize) {
            *color = format(dxgi).map_or(0, |f| f.pixel);
        }
        work.made(PipelineKey {
            shaders: [0; 3], layout: 0, blend: 0, strides, colors, depth: format::depth(d.depth_format).unwrap_or(0),
            samples: d.samples[0].max(1), topology: work.topology,
        });
    }
    Ok(Ref::new(Pipeline { device: Back::new(device), id: new_id(), root, work: Work::Graphics(Box::new(work)) }))
}
unsafe fn give_pipeline(pipeline: Result<Ref<Pipeline>, Hresult>, id: *const Guid, out: *mut usize) -> Hresult {
    match pipeline {
        Ok(pipeline) => give(pipeline, id, out),
        Err(e) => {
            if !out.is_null() {
                *out = 0;
            }
            e
        }
    }
}
pub unsafe extern "win64" fn CreateGraphicsPipelineState(
    this: This<Device>, desc: *const GraphicsDesc, id: *const Guid, out: *mut usize,
) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    give_pipeline(graphics(&this.object(), &*desc), id, out)
}
pub unsafe extern "win64" fn CreateComputePipelineState(
    this: This<Device>, desc: *const ComputeDesc, id: *const Guid, out: *mut usize,
) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    let (device, d) = (this.object(), &*desc);
    let make = || {
        let root = root_of(&device, d.root, &[d.shader])?;
        let code = d.shader.code(&device, Stage::Compute)?;
        let ahead = code.clone();
        work::start(false, move || {
            ahead.compiled(false);
        });
        let work = Work::Compute(Part::new(code, false, root::ALL));
        Ok(Ref::new(Pipeline { device: Back::new(&device), id: new_id(), root, work }))
    };
    give_pipeline(make(), id, out)
}
