//! State objects: pipelines for ray tracing, and collections of parts for them.
//!
//! All shaders become functions that one kernel can call. The identifier of a shader or a hit
//! group, which programs copy to their shader tables, holds the places of its functions in the
//! table of the pipeline, see `LIBRARY` in dxil.rs.
use super::memory::Reached;
use super::rays::has_rays;
use super::root::RootSignature;
use super::*;
use crate::dxil::{self, Found, How, Shader};
use crate::metal::{self, Id, Obj};
use crate::once;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};

const ID3D12_STATE_OBJECT: Guid = guid(0x47016943, 0xfca8, 0x4594, 0x93ea_af258b55346d);
const ID3D12_STATE_OBJECT_PROPERTIES: Guid = guid(0xde5fa827, 0x9bf9, 0x4f26, 0x89ff_d7f56fde3860);

/// A shader that a state object offers.
#[derive(Clone)]
struct Export {
    name: String,
    shader: Arc<Shader>,
    /// For what the program passes, and for what is in the shader tables.
    global: Option<Ref<RootSignature>>,
    local: Option<Ref<RootSignature>>,
}
#[derive(Clone)]
struct Group {
    name: String,
    /// The closest hit, the any hit and the intersection shader.
    shaders: [Option<String>; 3],
}
/// What programs copy to shader tables.
type Identifier = [u32; 8];
pub struct RayPipeline {
    /// Comes first, since it must go before the table.
    _reached: Reached,
    pub object: Obj,
    pub table: Obj,
    /// Ray flags that hold for all rays.
    pub flags: u32,
}
pub struct StateObject {
    device: Back<Device>,
    exports: Vec<Export>,
    groups: Vec<Group>,
    /// Named descriptions of libraries, with the root signatures among them.
    named_roots: HashMap<String, Option<(bool, Ref<RootSignature>)>>,
    identifiers: HashMap<String, Box<Identifier>>,
    /// The local root signatures whose static samplers follow the global arguments of a dispatch.
    pub local_samplers: Vec<Ref<RootSignature>>,
    pub pipeline: Option<RayPipeline>,
    stack: AtomicU64,
}
impl Child for StateObject {
    fn device(&self) -> &Back<Device> {
        &self.device
    }
}
impl Class for StateObject {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(StateObject, "ID3D12StateObject";
            [ID3D12_STATE_OBJECT, ID3D12_PAGEABLE, ID3D12_DEVICE_CHILD, ID3D12_OBJECT] {
                (get_private::<StateObject>) (set_private::<StateObject>) (set_private_interface::<StateObject>)
                (SetName::<StateObject>) (GetDevice::<StateObject>)
            }
            [ID3D12_STATE_OBJECT_PROPERTIES] {
                GetShaderIdentifier GetShaderStackSize GetPipelineStackSize SetPipelineStackSize
            })
    }
    fn used(&self, yes: bool) {
        self.track(yes, 0, "State object");
    }
}
unsafe extern "win64" fn GetShaderIdentifier(this: This<StateObject>, name: *const u16) -> *const Identifier {
    let found = text(name).and_then(|name| this.identifiers.get(plain_name(&name)));
    found.map_or(std::ptr::null(), |i| &**i)
}
/// Metal takes care of the stack, so these numbers have no meaning.
unsafe extern "win64" fn GetShaderStackSize(_this: This<StateObject>, _name: *const u16) -> u64 {
    64
}
unsafe extern "win64" fn GetPipelineStackSize(this: This<StateObject>) -> u64 {
    this.stack.load(SeqCst)
}
unsafe extern "win64" fn SetPipelineStackSize(this: This<StateObject>, size: u64) {
    this.stack.store(size, SeqCst);
}

// --- Descriptions ---

unsafe fn text(p: *const u16) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let len = (0..).take_while(|i| *p.add(*i) != 0).count();
    Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, len)))
}
unsafe fn all<'a, T>(p: *const T, count: u32) -> &'a [T] {
    if p.is_null() || count == 0 { &[] } else { std::slice::from_raw_parts(p, count as usize) }
}
/// Libraries have the names of C++, like `\x01?name@@YAXXZ`. Programs may use either form.
fn plain_name(name: &str) -> &str {
    let inner = name.trim_start_matches('\x01').strip_prefix('?').and_then(|n| n.split('@').next());
    inner.unwrap_or(name)
}
/// D3D12_STATE_SUBOBJECT
#[repr(C)]
struct Part {
    kind: u32,
    desc: *const u8,
}
/// D3D12_STATE_OBJECT_DESC
#[repr(C)]
pub struct StateObjectDesc {
    kind: u32,
    count: u32,
    parts: *const Part,
}
narrow::unknown!(StateObjectDesc);
/// D3D12_EXPORT_DESC
#[repr(C)]
struct ExportDesc {
    name: *const u16,
    old_name: *const u16,
    _flags: u32,
}
impl ExportDesc {
    /// The new name and the one in the library.
    unsafe fn names(&self) -> Option<(String, String)> {
        let name = text(self.name)?;
        let old = text(self.old_name).unwrap_or_else(|| name.clone());
        Some((plain_name(&name).into(), plain_name(&old).into()))
    }
}
/// D3D12_DXIL_LIBRARY_DESC
#[repr(C)]
struct LibraryDesc {
    code: *const u8,
    len: usize,
    count: u32,
    exports: *const ExportDesc,
}
/// D3D12_EXISTING_COLLECTION_DESC
#[repr(C)]
struct CollectionDesc {
    object: This<StateObject>,
    count: u32,
    exports: *const ExportDesc,
}
/// D3D12_SUBOBJECT_TO_EXPORTS_ASSOCIATION
#[repr(C)]
struct AssociationDesc {
    part: *const Part,
    count: u32,
    exports: *const *const u16,
}
/// D3D12_DXIL_SUBOBJECT_TO_EXPORTS_ASSOCIATION
#[repr(C)]
struct NamedAssociationDesc {
    subobject: *const u16,
    count: u32,
    exports: *const *const u16,
}
/// D3D12_HIT_GROUP_DESC
#[repr(C)]
struct GroupDesc {
    name: *const u16,
    _kind: u32,
    any: *const u16,
    closest: *const u16,
    intersection: *const u16,
}
/// A root signature, and the exports that it is for. It is for all others if there are none.
struct Association {
    signature: Ref<RootSignature>,
    is_local: bool,
    names: Vec<String>,
    /// What a library says is lower in priority than what the state object itself says.
    library: bool,
}

unsafe fn new_state_object(device: &Ref<Device>, desc: &StateObjectDesc, base: Option<Ref<StateObject>>) -> Result<Ref<StateObject>, String> {
    const GLOBAL_ROOT_SIGNATURE: u32 = 1;
    const LOCAL_ROOT_SIGNATURE: u32 = 2;
    const LIBRARY: u32 = 5;
    const COLLECTION: u32 = 6;
    const ASSOCIATION: u32 = 7;
    const NAMED_ASSOCIATION: u32 = 8;
    const PIPELINE_CONFIG: u32 = 10;
    const GROUP: u32 = 11;
    const PIPELINE_CONFIG_1: u32 = 12;
    const IS_PIPELINE: u32 = 3;

    let (mut exports, mut groups) = (Vec::<Export>::new(), Vec::<Group>::new());
    if let Some(base) = &base {
        // These come first, so that their identifiers stay the same.
        exports.extend(base.exports.iter().cloned());
        groups.extend(base.groups.iter().cloned());
    }
    let mut associations = Vec::new();
    let mut library_associations = Vec::new();
    let mut named_roots = base.as_ref().map_or_else(HashMap::new, |base| base.named_roots.clone());
    let mut named_associations = Vec::new();
    let (mut depth, mut flags) = (1, 0);
    let (mut has_config, mut library_config) = (false, None);
    let parts = all(desc.parts, desc.count);
    for part in parts.iter().filter(|p| !p.desc.is_null()) {
        match part.kind {
            GLOBAL_ROOT_SIGNATURE | LOCAL_ROOT_SIGNATURE => {
                let Some(signature) = (*(part.desc as *const This<RootSignature>)).get() else { continue };
                let mut names = Vec::new();
                let mut is_default = true;
                for a in parts.iter().filter(|a| a.kind == ASSOCIATION && !a.desc.is_null()) {
                    let a = &*(a.desc as *const AssociationDesc);
                    if std::ptr::eq(a.part, part) {
                        is_default = false;
                        let new: Vec<String> = all(a.exports, a.count).iter().filter_map(|n| Some(plain_name(&text(*n)?).to_string())).collect();
                        if new.is_empty() {
                            is_default = true;
                        }
                        names.extend(new);
                    }
                }
                if is_default && !names.is_empty() {
                    associations.push(Association {
                        signature: signature.clone(), is_local: part.kind == LOCAL_ROOT_SIGNATURE, names: Vec::new(),
                        library: false,
                    });
                }
                associations.push(Association {
                    signature, is_local: part.kind == LOCAL_ROOT_SIGNATURE, names, library: false,
                });
            }
            LIBRARY => {
                let d = &*(part.desc as *const LibraryDesc);
                let code = all(d.code, d.len as u32);
                let shaders = dxil::parse_library(code)?;
                let shaders: Vec<(String, Arc<Shader>)> = shaders.into_iter()
                    .map(|(name, shader)| (plain_name(&name).to_string(), Arc::new(shader))).collect();
                let subs = dxil::subobjects(code)?;
                let sub_name = |s: &dxil::Subobject| s.name().map(|n| plain_name(n).to_string());
                let new = |name: String, shader: &Arc<Shader>| Export { name, shader: shader.clone(), global: None, local: None };
                let (mut shader_names, mut subobject_names) = (HashMap::new(), HashMap::new());
                if d.count == 0 {
                    for (name, shader) in &shaders {
                        exports.push(new(name.clone(), shader));
                        shader_names.insert(name.clone(), name.clone());
                    }
                    for s in &subs {
                        if let Some(name) = sub_name(s) {
                            subobject_names.insert(name.clone(), name);
                        }
                    }
                } else {
                    for (name, old) in all(d.exports, d.count).iter().filter_map(|e| e.names()) {
                        if let Some((_, shader)) = shaders.iter().find(|(n, _)| *n == old) {
                            exports.push(new(name.clone(), shader));
                            shader_names.insert(old, name);
                        } else if subs.iter().any(|s| sub_name(s).as_deref() == Some(old.as_str())) {
                            subobject_names.insert(old, name);
                        } else {
                            once(format!("a library for ray tracing has no shader or description {old}"));
                        }
                    }
                }
                let included = |s: &dxil::Subobject| -> Option<Option<String>> {
                    match sub_name(s) {
                        Some(original) => subobject_names.get(&original).cloned().map(Some),
                        None => (d.count == 0).then_some(None),
                    }
                };
                let all_shaders: Vec<String> = shader_names.values().cloned().collect();
                let mut roots: Vec<(Option<String>, Option<String>, bool, Ref<RootSignature>)> = Vec::new();
                let mut group_names = HashMap::new();
                let mut pending = Vec::new();
                for s in &subs {
                    let Some(new_name) = included(s) else { continue };
                    let original = sub_name(s);
                    for name in [&new_name, &original].into_iter().flatten() {
                        named_roots.entry(name.clone()).or_insert(None);
                    }
                    match s {
                        dxil::Subobject::GlobalRoot { bytes, .. } | dxil::Subobject::LocalRoot { bytes, .. } => {
                            let is_local = matches!(s, dxil::Subobject::LocalRoot { .. });
                            match super::root::new_root_signature_raw(device, bytes) {
                                Some(signature) => roots.push((new_name, original, is_local, signature)),
                                None => once("a root signature inside a library cannot be read".into()),
                            }
                        }
                        dxil::Subobject::HitGroup { any, closest, intersection, .. } => {
                            let Some(name) = new_name else { continue };
                            let shader = |p: &Option<String>| {
                                p.as_deref().and_then(|old| shader_names.get(old).cloned()).or_else(|| p.clone())
                            };
                            groups.push(Group {
                                name: name.clone(),
                                shaders: [shader(closest), shader(any), shader(intersection)],
                            });
                            if let Some(old) = original {
                                group_names.insert(old, name);
                            }
                        }
                        dxil::Subobject::Association { subobject, exports: associated, .. } => {
                            if let Some(target) = subobject {
                                pending.push((target.clone(), associated.clone()));
                            }
                        }
                        dxil::Subobject::PipelineConfig { depth, flags, .. } => {
                            if new_name.is_some() {
                                library_config = Some((*depth, *flags));
                            }
                        }
                        dxil::Subobject::State { .. } | dxil::Subobject::ShaderConfig { .. } => {}
                    }
                }
                for (new_name, original, is_local, signature) in &roots {
                    for name in [new_name, original].into_iter().flatten() {
                        named_roots.insert(name.clone(), Some((*is_local, signature.clone())));
                    }
                }
                let mut associated = Vec::new();
                for (target, names) in pending {
                    let Some((_, original, is_local, signature)) = roots.iter().find(|(new_name, old_name, _, _)| {
                        old_name.as_deref() == Some(target.as_str()) || new_name.as_deref() == Some(target.as_str())
                    }) else { continue };
                    if let Some(old) = original {
                        associated.push(old.clone());
                    }
                    let names: Vec<String> = if names.is_empty() {
                        all_shaders.clone()
                    } else {
                        names.iter().map(|n| {
                            shader_names.get(n).cloned().or_else(|| group_names.get(n).cloned()).unwrap_or_else(|| n.clone())
                        }).collect()
                    };
                    library_associations.push(Association {
                        signature: signature.clone(), is_local: *is_local, names, library: true,
                    });
                }
                for (_, original, is_local, signature) in &roots {
                    let count = roots.iter().filter(|(_, _, local, _)| local == is_local).count();
                    if count != 1 || original.as_ref().is_some_and(|name| associated.contains(name)) {
                        continue;
                    }
                    library_associations.push(Association {
                        signature: signature.clone(), is_local: *is_local, names: all_shaders.clone(), library: true,
                    });
                }
            }
            COLLECTION => {
                let d = &*(part.desc as *const CollectionDesc);
                let Some(object) = d.object.get() else { continue };
                if d.count == 0 {
                    exports.extend(object.exports.iter().cloned());
                    groups.extend(object.groups.iter().cloned());
                    for (name, value) in &object.named_roots {
                        named_roots.entry(name.clone()).or_insert_with(|| value.clone());
                    }
                }
                for (name, old) in all(d.exports, d.count).iter().filter_map(|e| e.names()) {
                    exports.extend(object.exports.iter().filter(|e| e.name == old).map(|e| Export { name: name.clone(), ..e.clone() }));
                    if let Some(value) = object.named_roots.get(&old) {
                        named_roots.insert(name.clone(), value.clone());
                        named_roots.insert(old.clone(), value.clone());
                    }
                    for g in object.groups.iter().filter(|g| g.name == old) {
                        groups.push(Group { name: name.clone(), ..g.clone() });
                        // The shaders of the group come along.
                        for shader in g.shaders.iter().flatten() {
                            if !exports.iter().any(|e| e.name == *shader) {
                                exports.extend(object.exports.iter().find(|e| e.name == *shader).cloned());
                            }
                        }
                    }
                }
            }
            NAMED_ASSOCIATION => {
                let d = &*(part.desc as *const NamedAssociationDesc);
                let Some(name) = text(d.subobject).map(|n| plain_name(&n).to_string()) else { continue };
                let names = all(d.exports, d.count).iter()
                    .filter_map(|n| Some(plain_name(&text(*n)?).to_string())).collect();
                named_associations.push((name, names));
            }
            PIPELINE_CONFIG => {
                depth = *(part.desc as *const u32);
                has_config = true;
            }
            PIPELINE_CONFIG_1 => {
                [depth, flags] = *(part.desc as *const [u32; 2]);
                has_config = true;
            }
            GROUP => {
                let d = &*(part.desc as *const GroupDesc);
                let Some(name) = text(d.name) else { return Err("a hit group has no name".into()) };
                let shader = |p: *const u16| text(p).filter(|n| !n.is_empty()).map(|n| plain_name(&n).to_string());
                groups.push(Group { name: plain_name(&name).into(), shaders: [shader(d.closest), shader(d.any), shader(d.intersection)] });
            }
            _ => {}
        }
    }

    for (name, names) in named_associations {
        match named_roots.get(&name) {
            Some(Some((is_local, signature))) => associations.push(Association {
                signature: signature.clone(), is_local: *is_local, names, library: false,
            }),
            Some(None) => {}
            None => once(format!("a named association refers to an unknown description {name}")),
        }
    }
    associations.extend(library_associations);
    if !has_config {
        if let Some((library_depth, library_flags)) = library_config {
            depth = library_depth;
            flags = library_flags;
        }
    }
    // A shader gets the signature that names it or its hit group, or else the one for all.
    for e in &mut exports {
        let owners: Vec<&str> = groups.iter().filter(|g| g.shaders.iter().flatten().any(|s| *s == e.name)).map(|g| &g.name[..]).collect();
        let find = |is_local: bool| {
            let mut own = associations.iter().filter(|a| a.is_local == is_local);
            let is_named = |a: &&Association| a.names.iter().any(|n| *n == e.name || owners.contains(&&n[..]));
            own.clone().find(|a| !a.library && is_named(a))
                .or_else(|| own.clone().find(|a| !a.library && a.names.is_empty()))
                .or_else(|| own.clone().find(|a| a.library && is_named(a)))
                .or_else(|| own.find(|a| a.library && a.names.is_empty()))
                .map(|a| a.signature.clone())
        };
        let (global, local) = (find(false), find(true));
        e.global = e.global.take().or(global);
        e.local = e.local.take().or(local);
    }

    let local_samplers = local_samplers(&exports);
    let (mut identifiers, mut pipeline) = (HashMap::new(), None);
    if desc.kind == IS_PIPELINE {
        let functions = crate::timed("shaders for ray tracing", || compile_all(&exports, &local_samplers));
        // From 1 on, and 0 for those that do not exist.
        let mut places = HashMap::new();
        let mut table = Vec::new();
        for (e, function) in exports.iter().zip(functions) {
            if let Some(function) = function {
                // Different names can stand for the same code.
                let at = table.iter().position(|f| *f == function).unwrap_or_else(|| {
                    table.push(function);
                    table.len() - 1
                });
                places.insert(&e.name[..], at as u32 + 1);
            }
        }
        let place = |name: &Option<String>| name.as_ref().and_then(|n| places.get(&n[..])).copied().unwrap_or(0);
        // Programs may compare identifiers, so no two are the same.
        let mut number = 0;
        let mut new = |places: [u32; 3]| {
            number += 1;
            Box::new([places[0], places[1], places[2], number, 0, 0, 0, 0])
        };
        for e in &exports {
            identifiers.insert(e.name.clone(), new([place(&Some(e.name.clone())), 0, 0]));
        }
        for g in &groups {
            identifiers.insert(g.name.clone(), new([place(&g.shaders[0]), place(&g.shaders[1]), place(&g.shaders[2])]));
        }
        pipeline = Some(crate::timed("a pipeline for ray tracing", || new_pipeline(&table, depth, flags))?);
    }
    Ok(Ref::new(StateObject {
        device: Back::new(device), exports, groups, named_roots, identifiers, local_samplers, pipeline,
        stack: AtomicU64::new(0),
    }))
}
/// The local root signatures in the order that their samplers come after the global ones.
fn local_samplers(exports: &[Export]) -> Vec<Ref<RootSignature>> {
    let mut all = Vec::new();
    for local in exports.iter().filter_map(|e| e.local.as_ref()) {
        if !all.contains(local) {
            all.push(local.clone());
        }
    }
    all
}
/// Compiles a shader, unless another pipeline has done so already. The name comes from the code,
/// since functions of one pipeline must not have the same name.
fn compile_function(name: &str, source: &str) -> Option<Obj> {
    type Functions = HashMap<u128, Arc<OnceLock<Option<Obj>>>>;
    static FUNCTIONS: Mutex<Option<Functions>> = Mutex::new(None);
    let hash = |start: u8| {
        let mut hasher = DefaultHasher::new();
        (start, source).hash(&mut hasher);
        hasher.finish()
    };
    let key = u128::from(hash(0)) << 64 | u128::from(hash(1));
    let function = FUNCTIONS.lock().unwrap().get_or_insert_default().entry(key).or_default().clone();
    function.get_or_init(|| {
        let own = format!("ray_{key:032x}");
        let compiled = metal::compile_visible(&source.replacen(&format!("void {NAME}("), &format!("void {own}("), 1), &own);
        compiled.map_err(|e| once(format!("the shader {name} for ray tracing does not work: {e}"))).ok()
    }).clone()
}
/// What a function is called before its name is known.
const NAME: &str = "ray_shader";

/// Compiles all shaders, with several threads.
fn compile_all(exports: &[Export], locals: &[Ref<RootSignature>]) -> Vec<Option<Obj>> {
    let next = AtomicUsize::new(0);
    let done: Vec<OnceLock<Obj>> = exports.iter().map(|_| OnceLock::new()).collect();
    let translate = |e: &Export| -> Result<String, String> {
        let layout = |s: &Option<Ref<RootSignature>>| s.as_ref().map(|s| s.layout.clone());
        let (global, local) = (layout(&e.global), layout(&e.local));
        let source = dxil::translate_ray(&e.shader, NAME, &|class, register, space| {
            let find = |l: &Option<super::root::Layout>, is_local| l.as_ref()?.found(class, register, space, is_local);
            if let Some(found) = find(&local, true) {
                return Some(found);
            }
            // Static samplers belong to their local root signature, but the dispatch carries them
            // after the arguments and samplers of the global one.
            if let (Some(own), Some(signature)) = (local.as_ref(), e.local.as_ref()) {
                if let Some(index) = own.static_sampler_index(class, register, space) {
                    let at = locals.iter().position(|s| s == signature)?;
                    let before: usize = locals[..at].iter().map(|s| s.layout.sampler_count()).sum();
                    let global_end = global.as_ref().map_or(0, |g| g.offsets().1) as usize;
                    let global_samplers = global.as_ref().map_or(0, |g| g.sampler_count());
                    let offset = global_end + (global_samplers + before + index) * 8;
                    return Some(Found { is_local: false, offset: offset as u32, how: How::Sampler });
                }
            }
            find(&global, false)
        })?;
        if std::env::var_os("GUNNLOD_DUMP").is_some() {
            eprintln!("--- {}\n{source}", e.name);
        }
        Ok(source)
    };
    let work = || {
        while let Some(i) = Some(next.fetch_add(1, SeqCst)).filter(|i| *i < exports.len()) {
            let name = &exports[i].name;
            let source = translate(&exports[i]).map_err(|e| once(format!("the shader {name} for ray tracing does not work: {e}")));
            if let Some(function) = source.ok().and_then(|s| compile_function(name, &s)) {
                let _ = done[i].set(function);
            }
        }
    };
    const MOST: usize = 6;
    std::thread::scope(|s| {
        for _ in 1..exports.len().min(MOST) {
            s.spawn(work);
        }
        work();
    });
    done.into_iter().map(|f| f.into_inner()).collect()
}
fn new_pipeline(functions: &[Obj], depth: u32, flags: u32) -> Result<RayPipeline, String> {
    static KERNEL: OnceLock<Option<Obj>> = OnceLock::new();
    let _pool = metal::Pool::new();
    let device = metal::device().ok_or("no graphics card")?;
    let kernel = KERNEL.get_or_init(|| metal::compile(&dxil::ray_kernel(), dxil::RAY_START).map_err(once).ok());
    let kernel = kernel.as_ref().ok_or("the kernel for ray tracing does not work")?;

    let list = metal::new(c"NSMutableArray");
    for f in functions {
        msg!(list.0, "addObject:", f.0 => Id; ());
    }
    let linked = metal::new(c"MTLLinkedFunctions");
    msg!(linked.0, "setBinaryFunctions:", list.0 => Id; ());
    let d = metal::new(c"MTLComputePipelineDescriptor");
    msg!(d.0, "setComputeFunction:", kernel.0 => Id; ());
    msg!(d.0, "setLinkedFunctions:", linked.0 => Id; ());
    // The first shader, one for each ray inside of a ray, and what these call: an intersection
    // and an any hit shader, or two callable ones.
    msg!(d.0, "setMaxCallStackDepth:", 1 + depth.min(31) as usize + 2 => usize; ());
    let mut problem: Id = std::ptr::null_mut();
    let object = msg!(device, "newComputePipelineStateWithDescriptor:options:reflection:error:",
        d.0 => Id, 0 => usize, std::ptr::null_mut() => *mut Id, &mut problem => *mut Id; Id);
    let object = Obj::owned(object).ok_or_else(|| metal::error(problem))?;

    let d = metal::new(c"MTLVisibleFunctionTableDescriptor");
    msg!(d.0, "setFunctionCount:", functions.len().max(1) => usize; ());
    let table = Obj::owned(msg!(object.0, "newVisibleFunctionTableWithDescriptor:", d.0 => Id; Id)).ok_or("no memory")?;
    for (i, f) in functions.iter().enumerate() {
        let handle = msg!(object.0, "functionHandleWithFunction:", f.0 => Id; Id);
        msg!(table.0, "setFunction:atIndex:", handle => Id, i => usize; ());
    }
    Ok(RayPipeline { _reached: Reached::new(table.0), object, table, flags })
}

unsafe fn create(
    device: This<Device>, desc: *const StateObjectDesc, base: Option<Ref<StateObject>>, id: *const Guid, out: *mut usize,
) -> Hresult {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    if !has_rays() {
        return E_NOTIMPL;
    }
    match new_state_object(&device.object(), &*desc, base) {
        Ok(object) => give(object, id, out),
        Err(problem) => {
            once(format!("a pipeline for ray tracing does not work: {problem}"));
            E_INVALIDARG
        }
    }
}
pub unsafe extern "win64" fn CreateStateObject(
    this: This<Device>, desc: *const StateObjectDesc, id: *const Guid, out: *mut usize,
) -> Hresult {
    create(this, desc, None, id, out)
}
pub unsafe extern "win64" fn AddToStateObject(
    this: This<Device>, desc: *const StateObjectDesc, base: This<StateObject>, id: *const Guid, out: *mut usize,
) -> Hresult {
    create(this, desc, base.get(), id, out)
}
