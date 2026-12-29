//! Topologies: which stream goes to which sink.
use super::attributes::{with_attributes, HasStore, Store};
use super::reader::{Movie, Output};
use super::*;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

const IMF_TOPOLOGY: Guid = guid(0x83cf873a, 0xf6da, 0x4bc8, 0x823f_bacfd55dc433);
const IMF_TOPOLOGY_NODE: Guid = guid(0x83cf873a, 0xf6da, 0x4bc8, 0x823f_bacfd55dc430);
const IMF_ACTIVATE: Guid = guid(0x7fee9e9a, 0x4a89, 0x47a6, 0x899c_b6a53a70fb67);
const OWN_ACTIVATE: Guid = guid(0x5a7e1b0c, 0x6d1f, 0x4d5e, 0x9c55_0a5b5d2c7e14);

fn new_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, SeqCst)
}

pub struct Topology {
    store: Store,
    pub id: u64,
    nodes: Mutex<Vec<Ref<Node>>>,
}
impl HasStore for Topology {
    fn store(&self) -> &Store {
        &self.store
    }
}
impl Class for Topology {
    fn interfaces(&self) -> &'static [Interface] {
        with_attributes!(Topology, "IMFTopology"; [IMF_TOPOLOGY] {
            GetTopologyID AddNode RemoveNode GetNodeCount GetNode Clear "CloneFrom" GetNodeByID
            "GetSourceNodeCollection" "GetOutputNodeCollection" })
    }
}
pub unsafe extern "win64" fn MFCreateTopology(out: *mut usize) -> Hresult {
    Ref::new(Topology { store: Store::default(), id: new_id(), nodes: Mutex::default() }).give_to(out);
    S_OK
}
unsafe extern "win64" fn GetTopologyID(this: This<Topology>, out: *mut u64) -> Hresult {
    *out = this.id;
    S_OK
}
unsafe extern "win64" fn AddNode(this: This<Topology>, node: This<Node>) -> Hresult {
    let Some(node) = node.get() else { return E_POINTER };
    let mut nodes = this.nodes.lock().unwrap();
    if nodes.contains(&node) {
        return E_INVALIDARG;
    }
    nodes.push(node);
    S_OK
}
unsafe extern "win64" fn RemoveNode(this: This<Topology>, node: This<Node>) -> Hresult {
    let Some(node) = node.get() else { return E_POINTER };
    let old: Vec<_> = this.nodes.lock().unwrap().extract_if(.., |n| *n == node).collect();
    if old.is_empty() { E_INVALIDARG } else { S_OK }
}
unsafe extern "win64" fn GetNodeCount(this: This<Topology>, out: *mut u16) -> Hresult {
    *out = this.nodes.lock().unwrap().len() as u16;
    S_OK
}
unsafe extern "win64" fn GetNode(this: This<Topology>, index: u16, out: *mut usize) -> Hresult {
    let Some(node) = this.nodes.lock().unwrap().get(index as usize).cloned() else { return MF_E_NOT_FOUND };
    node.give_to(out);
    S_OK
}
unsafe extern "win64" fn GetNodeByID(this: This<Topology>, id: u64, out: *mut usize) -> Hresult {
    let Some(node) = this.nodes.lock().unwrap().iter().find(|n| *n.id.lock().unwrap() == id).cloned() else {
        return MF_E_NOT_FOUND;
    };
    node.give_to(out);
    S_OK
}
unsafe extern "win64" fn Clear(this: This<Topology>) -> Hresult {
    let old = std::mem::take(&mut *this.nodes.lock().unwrap());
    drop(old);
    S_OK
}

pub struct Node {
    store: Store,
    kind: u32,
    id: Mutex<u64>,
    object: Mutex<Option<Unknown>>,
    /// Where the first output goes, and to which input there. Others are not supported.
    output: Mutex<Option<(Ref<Node>, u32)>>,
    has_input: Mutex<bool>,
}
impl HasStore for Node {
    fn store(&self) -> &Store {
        &self.store
    }
}
impl Class for Node {
    fn interfaces(&self) -> &'static [Interface] {
        with_attributes!(Node, "IMFTopologyNode"; [IMF_TOPOLOGY_NODE] {
            SetObject GetNodeObject GetNodeType GetTopoNodeID SetTopoNodeID GetInputCount GetOutputCount ConnectOutput
            DisconnectOutput "GetInput" GetOutput "SetOutputPrefType" "GetOutputPrefType" "SetInputPrefType"
            "GetInputPrefType" "CloneFrom" })
    }
}
const SOURCE_NODE: u32 = 1;
pub unsafe extern "win64" fn MFCreateTopologyNode(kind: u32, out: *mut usize) -> Hresult {
    if kind > 3 {
        return E_INVALIDARG;
    }
    let node = Node {
        store: Store::default(),
        kind,
        id: Mutex::new(new_id()),
        object: Mutex::default(),
        output: Mutex::default(),
        has_input: Mutex::default(),
    };
    Ref::new(node).give_to(out);
    S_OK
}
unsafe extern "win64" fn SetObject(this: This<Node>, object: usize) -> Hresult {
    let old = std::mem::replace(&mut *this.object.lock().unwrap(), Unknown::new(object));
    drop(old);
    S_OK
}
unsafe extern "win64" fn GetNodeObject(this: This<Node>, out: *mut usize) -> Hresult {
    *out = this.object.lock().unwrap().as_ref().map_or(0, |o| give_unknown(o));
    if *out == 0 { E_FAIL } else { S_OK }
}
unsafe extern "win64" fn GetNodeType(this: This<Node>, out: *mut u32) -> Hresult {
    *out = this.kind;
    S_OK
}
unsafe extern "win64" fn GetTopoNodeID(this: This<Node>, out: *mut u64) -> Hresult {
    *out = *this.id.lock().unwrap();
    S_OK
}
unsafe extern "win64" fn SetTopoNodeID(this: This<Node>, id: u64) -> Hresult {
    *this.id.lock().unwrap() = id;
    S_OK
}
unsafe extern "win64" fn GetInputCount(this: This<Node>, out: *mut u32) -> Hresult {
    *out = *this.has_input.lock().unwrap() as u32;
    S_OK
}
unsafe extern "win64" fn GetOutputCount(this: This<Node>, out: *mut u32) -> Hresult {
    *out = this.output.lock().unwrap().is_some() as u32;
    S_OK
}
unsafe extern "win64" fn ConnectOutput(this: This<Node>, output: u32, to: This<Node>, input: u32) -> Hresult {
    let Some(to) = to.get() else { return E_POINTER };
    if output != 0 {
        return E_NOTIMPL;
    }
    *to.has_input.lock().unwrap() = true;
    let old = this.output.lock().unwrap().replace((to, input));
    drop(old);
    S_OK
}
unsafe extern "win64" fn DisconnectOutput(this: This<Node>, output: u32) -> Hresult {
    let old = this.output.lock().unwrap().take();
    match old {
        Some((to, _)) if output == 0 => *to.has_input.lock().unwrap() = false,
        _ => return E_INVALIDARG,
    }
    S_OK
}
unsafe extern "win64" fn GetOutput(this: This<Node>, output: u32, out: *mut usize, input: *mut u32) -> Hresult {
    let connected = this.output.lock().unwrap().clone();
    match connected {
        Some((to, at)) if output == 0 => {
            to.give_to(out);
            *input = at;
        }
        _ => return MF_E_NOT_FOUND,
    }
    S_OK
}

// --- Sinks ---

/// A sink that the session makes itself.
pub struct Activate {
    store: Store,
    /// Where the samples go, and their type. None for the speakers.
    grabber: Option<(Unknown, Ref<MediaType>)>,
}
impl HasStore for Activate {
    fn store(&self) -> &Store {
        &self.store
    }
}
impl Class for Activate {
    fn interfaces(&self) -> &'static [Interface] {
        with_attributes!(Activate, "IMFActivate"; [IMF_ACTIVATE, OWN_ACTIVATE] { "ActivateObject" ShutdownObject ShutdownObject })
    }
}
/// Also for DetachObject. There is no object apart from this one.
unsafe extern "win64" fn ShutdownObject(_this: This<Activate>) -> Hresult {
    S_OK
}
pub unsafe extern "win64" fn MFCreateSampleGrabberSinkActivate(
    kind: This<MediaType>, callback: usize, out: *mut usize,
) -> Hresult {
    let (Some(kind), Some(callback)) = (kind.get(), Unknown::new(callback)) else { return E_POINTER };
    Ref::new(Activate { store: Store::default(), grabber: Some((callback, kind)) }).give_to(out);
    S_OK
}
pub unsafe extern "win64" fn MFCreateAudioRendererActivate(out: *mut usize) -> Hresult {
    Ref::new(Activate { store: Store::default(), grabber: None }).give_to(out);
    S_OK
}

// --- For the session ---

/// A track on its way to a callback.
#[derive(Clone)]
pub struct Path {
    pub movie: Arc<Movie>,
    pub track: usize,
    pub output: Output,
    pub major: Guid,
    pub callback: Unknown,
    /// Samples may come before their time.
    pub ignores_clock: bool,
}
impl Topology {
    /// The paths of all tracks that go somewhere.
    pub unsafe fn paths(&self) -> Result<Vec<Path>, Hresult> {
        let nodes = self.nodes.lock().unwrap().clone();
        let mut paths = Vec::new();
        for node in nodes.iter().filter(|n| n.kind == SOURCE_NODE) {
            paths.extend(node.path()?);
        }
        Ok(paths)
    }
}
impl Node {
    unsafe fn path(&self) -> Result<Option<Path>, Hresult> {
        const MF_TOPONODE_SOURCE: Guid = guid(0x835c58ec, 0xe075, 0x4bc7, 0xbcba_4de000df9ae6);
        const MF_TOPONODE_STREAM_DESCRIPTOR: Guid = guid(0x835c58ee, 0xe075, 0x4bc7, 0xbcba_4de000df9ae6);
        const IGNORE_CLOCK: Guid = guid(0x0efda2c0, 0x2b69, 0x4e2e, 0xab8d_46dcbff7d25d);
        let object = |key| self.store.object(key).map_or(0, |o| o.0);
        let source = own::<Source>(object(&MF_TOPONODE_SOURCE), &OWN_SOURCE).ok_or(E_INVALIDARG)?;
        let stream = own::<StreamDescriptor>(object(&MF_TOPONODE_STREAM_DESCRIPTOR), &OWN_STREAM).ok_or(E_INVALIDARG)?;
        // Decoders in between are not needed.
        let mut last = self.output.lock().unwrap().clone().map(|(n, _)| n);
        while let Some(next) = last.as_ref().and_then(|n| n.output.lock().unwrap().clone()) {
            last = Some(next.0);
        }
        let Some(last) = last else { return Ok(None) };
        let sink = last.object.lock().unwrap().clone().ok_or(E_INVALIDARG)?;
        let Some(sink) = own::<Activate>(sink.0, &OWN_ACTIVATE) else {
            complain("movies cannot be shown through sinks of the program itself");
            return Err(E_NOTIMPL);
        };
        let Some((callback, kind)) = &sink.grabber else {
            complain("movies cannot play their sound themselves");
            return Ok(None);
        };
        let major = kind.0.guid(&MF_MT_MAJOR_TYPE).ok_or(MF_E_INVALIDMEDIATYPE)?;
        Ok(Some(Path {
            output: output(kind, &source.movie.tracks[stream.track].format).ok_or(MF_E_INVALIDMEDIATYPE)?,
            movie: source.movie.clone(),
            track: stream.track,
            major,
            callback: callback.clone(),
            ignores_clock: sink.store.number(&IGNORE_CLOCK).unwrap_or(0) != 0,
        }))
    }
}
/// What a media type asks for. The rest is as in the file.
pub(super) fn output(kind: &MediaType, format: &Format) -> Option<Output> {
    const PCM: Guid = format_guid(1);
    const FLOAT: Guid = format_guid(3);
    const ARGB32: Guid = format_guid(21);
    const RGB32: Guid = format_guid(22);
    const NV12: Guid = fourcc(b"NV12");
    const YUY2: Guid = fourcc(b"YUY2");
    const UYVY: Guid = fourcc(b"UYVY");
    let subtype = kind.0.guid(&MF_MT_SUBTYPE)?;
    Some(match (format, subtype) {
        (Format::Video { .. }, NV12) => Output::Nv12,
        (Format::Video { .. }, YUY2) => Output::Yuy2,
        (Format::Video { .. }, UYVY) => Output::Uyvy,
        (Format::Video { .. }, ARGB32 | RGB32) => Output::Bgra,
        (Format::Audio { channels, rate, .. }, PCM | FLOAT) => {
            let float = subtype == FLOAT;
            Output::Pcm {
                bits: if float { 32 } else { kind.0.number(&MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(16) },
                float,
                channels: kind.0.number(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(*channels),
                rate: kind.0.number(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(*rate),
            }
        }
        _ => return None,
    })
}
