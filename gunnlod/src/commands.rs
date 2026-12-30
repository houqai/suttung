//! Command lists of Direct3D 11: what a deferred context recorded, ready to be played on the
//! immediate context.
//!
//! A deferred context changes its own bound state as usual, so that the program can read it back,
//! but its drawing calls only note what to do. Playing a list on the immediate context calls the
//! same functions that the program would have called itself.
use crate::com::*;
use crate::context::{Constants, Region, StreamTarget, VertexBuffer};
use crate::device::Owner;
use crate::resource::{get_device, HasOwner, ID3D11_DEVICE_CHILD, Resource, View};
use crate::state::{Blend, Depth, InputLayout, Query, Raster, Sampler, Shader};

const ID3D11_COMMAND_LIST: Guid = guid(0xa24b_c4d1, 0x769e, 0x43f7, 0x8013_98ff566c18e2);

impl HasOwner for CommandList {
    fn owner(&self) -> &Owner {
        &self.owner
    }
}
impl Class for CommandList {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(CommandList, "ID3D11CommandList"; [ID3D11_COMMAND_LIST, ID3D11_DEVICE_CHILD] {
            (get_device::<CommandList>) (get_private::<CommandList>) (set_private::<CommandList>)
            (set_private_interface::<CommandList>) GetContextFlags
        })
    }
    fn used(&self, yes: bool) {
        self.owner.used(yes);
    }
}

/// One step that a deferred context recorded.
pub enum Command {
    Shader(usize, Option<Ref<Shader>>),
    /// The stage, the first slot and the buffers from there.
    Constants(usize, u32, Vec<Option<Constants>>),
    Views(usize, u32, Vec<Option<Ref<View>>>),
    Samplers(usize, u32, Vec<Option<Ref<Sampler>>>),
    Layout(Option<Ref<InputLayout>>),
    VertexBuffers(u32, Vec<Option<VertexBuffer>>),
    IndexBuffer(Option<(Ref<Resource>, u32, u32)>),
    /// The four stream output targets, and the number of vertices written to them.
    StreamTargets(Vec<Option<StreamTarget>>, u32),
    Topology(u32),
    Targets([Option<Ref<View>>; 8], Option<Ref<View>>),
    /// The unordered access views of the output merger (0) or of a compute shader (1).
    Uavs(usize, u32, Vec<Option<Ref<View>>>),
    Counters(Vec<Option<Ref<View>>>, Vec<u32>),
    Blend(Option<Ref<Blend>>, [f32; 4], u32),
    DepthState(Option<Ref<Depth>>, u32),
    Raster(Option<Ref<Raster>>),
    Viewports(Vec<[f32; 6]>),
    Scissors(Vec<[i32; 4]>),
    Predication(Option<Ref<Query>>, i32),
    Draw { count: u32, first: u32, instances: u32, first_instance: u32 },
    DrawAuto,
    DrawIndexed { count: u32, first: u32, base: i32, instances: u32, first_instance: u32 },
    DrawIndirect { arguments: Ref<Resource>, at: u32, indexed: bool },
    Dispatch { x: u32, y: u32, z: u32 },
    DispatchIndirect { arguments: Ref<Resource>, at: u32 },
    Update { resource: Ref<Resource>, sub: u32, region: Option<Region>, data: Vec<u8>, row: u32, slice: u32 },
    Copy {
        to: Ref<Resource>,
        to_sub: u32,
        corner: [u32; 3],
        from: Ref<Resource>,
        from_sub: u32,
        region: Option<Region>,
    },
    Resolve { to: Ref<Resource>, to_sub: u32, from: Ref<Resource>, from_sub: u32 },
    GenerateMips(Ref<View>),
    Clear { view: Ref<View>, color: [f32; 4], depth: Option<f32>, stencil: Option<u8> },
    ClearUav { view: Ref<View>, values: [u32; 4], is_float: bool },
    CopyCount { to: Ref<Resource>, offset: u32, view: Ref<View> },
    Begin(Ref<Query>),
    End(Ref<Query>),
    /// A command list executed by the deferred context, which is played in its place.
    Nested(Ref<CommandList>, bool),
    ClearState,
}

pub struct CommandList {
    owner: Owner,
    pub commands: Vec<Command>,
    /// Whether the deferred context gave up its state when it made this list.
    gives_up_state: bool,
}
impl CommandList {
    pub fn new(owner: Owner, commands: Vec<Command>, gives_up_state: bool) -> CommandList {
        CommandList { owner, commands, gives_up_state }
    }
}
unsafe extern "win64" fn GetContextFlags(this: This<CommandList>) -> u32 {
    this.gives_up_state as u32
}
