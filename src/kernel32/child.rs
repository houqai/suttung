//! Programs that the program starts. Each one runs in a Suttung of its own. Only programs of Windows start, never
//! those of macOS.
use super::files::fcntl;
use super::process::environment;
use super::{fail, str_a, str_w, to_fd, unix_path, Bool, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED};
use crate::modules::Handle;
use crate::shell::{split, ERROR_BAD_EXE_FORMAT, ERROR_DIRECTORY};
use crate::sync::{self, objects, Kind, Object};
use std::collections::HashMap;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
const F_SETFD: i32 = 2;

/// What a new program gets from this one.
#[derive(Default)]
pub struct Given {
    /// Variables of the environment that are different.
    pub variables: Vec<(String, String)>,
    /// The input, the output and the errors, where they are not those of this program.
    pub streams: [Option<OwnedFd>; 3],
    /// Files that keep their numbers, and so their handles.
    pub files: Vec<i32>,
}
/// Starts a program.
pub fn start(file: &Path, args: &[String], directory: &Path, given: Given) -> Result<Arc<Object>, u32> {
    let file = file.canonicalize().map_err(|_| ERROR_FILE_NOT_FOUND)?;
    if !file.is_file() {
        return Err(ERROR_ACCESS_DENIED);
    }
    let bytes = crate::sys::Contents::of(&file).map_err(|_| ERROR_ACCESS_DENIED)?;
    let pe = crate::pe::parse(&bytes).map_err(|_| ERROR_BAD_EXE_FORMAT)?;
    if pe.is_dll || pe.entry_rva == 0 || pe.entry_rva >= pe.image_size {
        return Err(ERROR_BAD_EXE_FORMAT);
    }
    // Only the interpreter is a host command. An absolute path cannot be mistaken for an option.
    let own = std::env::current_exe().map_err(|_| ERROR_FILE_NOT_FOUND)?;
    let mut command = Command::new(own);
    command.arg(file).args(args).current_dir(directory).envs(given.variables);
    let [input, output, errors] = given.streams.map(|s| s.map(Stdio::from));
    input.map(|s| command.stdin(s));
    output.map(|s| command.stdout(s));
    errors.map(|s| command.stderr(s));
    if !given.files.is_empty() {
        let keep = move || match given.files.iter().all(|fd| unsafe { fcntl(*fd, F_SETFD, 0) } == 0) {
            true => Ok(()),
            false => Err(std::io::Error::last_os_error()),
        };
        unsafe { command.pre_exec(keep) };
    }
    let link = super::parent::offer(&mut command).map_err(|_| ERROR_ACCESS_DENIED)?;
    let mut child = command.spawn().map_err(|_| ERROR_ACCESS_DENIED)?;
    drop(link); // only the child has it from here on
    let object = Object::new(Kind::Child { id: child.id(), exit_code: None });
    let kept = object.clone();
    // Reap the child even if the caller closes its handle immediately.
    std::thread::spawn(move || {
        let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(1) as u32;
        let objects = objects();
        if let Kind::Child { exit_code, .. } = &mut *object.kind() {
            *exit_code = Some(code);
        }
        sync::wake(objects, &object);
    });
    Ok(kept)
}
/// The number of a program that this one has started, if the handle is one, and whether it still runs.
pub fn by_handle(handle: Handle) -> Option<(u32, bool)> {
    match *objects().get(handle)?.kind() {
        Kind::Child { id, exit_code } => Some((id, exit_code.is_none())),
        _ => None,
    }
}
/// Ends a program that this one has started. False if the handle is something else.
pub fn end(handle: Handle) -> bool {
    extern "C" {
        fn kill(id: i32, signal: i32) -> i32;
    }
    const SIGKILL: i32 = 9;
    let Some((id, is_running)) = by_handle(handle) else { return false };
    if is_running {
        unsafe { kill(id as i32, SIGKILL) };
    }
    true
}

fn native(path: &str) -> Option<PathBuf> {
    unix_path(path).map(|p| PathBuf::from(p.to_string_lossy().as_ref()))
}
/// Finds a program by a name with or without a folder.
fn find(name: &str) -> Option<PathBuf> {
    let last = name.rsplit(['\\', '/']).next()?;
    let name = if last.contains('.') { name.to_string() } else { format!("{name}.exe") };
    let is_file = |p: PathBuf| p.is_file().then_some(p);
    if name.contains(['\\', '/', ':']) {
        return native(&name).and_then(is_file);
    }
    // Windows looks next to the running program first, then in the current folder.
    let own = crate::loader::program().path().parent().map(|p| p.join(&name));
    own.and_then(is_file).or_else(|| native(&name).and_then(is_file))
}
/// The file and the arguments that a command line means.
fn read_line(name: Option<String>, line: Option<String>) -> Option<(PathBuf, Vec<String>)> {
    let line = line.filter(|l| !l.trim().is_empty());
    if let Some(name) = name {
        let args = line.map_or(vec![], |l| split(&l).split_off(1));
        return Some((find(&name)?, args));
    }
    let line = line?;
    let line = line.trim_start();
    if line.starts_with('"') {
        let mut words = split(line);
        let args = words.split_off(1);
        return Some((find(&words[0])?, args));
    }
    // Without quotes, each space may be the end of the name.
    let ends = line.match_indices([' ', '\t']).map(|(at, _)| at).chain([line.len()]);
    ends.filter(|end| *end > 0).find_map(|end| {
        let file = find(&line[..end])?;
        Some((file, split(&format!("program{}", &line[end..])).split_off(1)))
    })
}

/// The parts of STARTUPINFO that matter here. The texts in it are only pointers, so both kinds are alike.
#[repr(C)]
pub struct StartupInfo {
    size: u32,
    names: [usize; 3],
    numbers: [u32; 7],
    flags: u32,
    show: [u16; 2],
    reserved: usize,
    streams: [Handle; 3],
}
impl StartupInfo {
    pub fn empty() -> StartupInfo {
        let size = size_of::<StartupInfo>() as u32;
        StartupInfo { size, names: [0; 3], numbers: [0; 7], flags: 0, show: [0; 2], reserved: 0, streams: [0; 3] }
    }
}
narrow::sized_shape!(StartupInfo { size: u32, names: [usize; 3], numbers: [u32; 7], flags: u32, show: [u16; 2], reserved: usize, streams: [Handle; 3] });
/// STARTUPINFOEX
#[repr(C)]
struct LongStartupInfo {
    info: StartupInfo,
    list: *const AttributeList,
}
/// More settings for a new process. Programs only know how large this is.
#[repr(C)]
pub struct AttributeList {
    room: usize,
    count: usize,
    first: [Attribute; 0],
}
narrow::unknown!(AttributeList);
#[repr(C)]
#[derive(Clone, Copy)]
struct Attribute {
    kind: usize,
    value: *const Handle,
    size: usize,
}
impl AttributeList {
    unsafe fn all(&self) -> &[Attribute] {
        std::slice::from_raw_parts(self.first.as_ptr(), self.count)
    }
}
pub unsafe extern "win64" fn InitializeProcThreadAttributeList(
    list: *mut AttributeList, count: u32, _flags: u32, size: *mut usize,
) -> Bool {
    let needed = size_of::<AttributeList>() + count as usize * size_of::<Attribute>();
    let room = std::mem::replace(&mut *size, needed);
    if list.is_null() || room < needed {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    list.write(AttributeList { room: count as usize, count: 0, first: [] });
    1
}
pub unsafe extern "win64" fn UpdateProcThreadAttribute(
    list: *mut AttributeList, _flags: u32, kind: usize, value: *const Handle, size: usize, _previous: usize, _returned: usize,
) -> Bool {
    if list.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    if (*list).count == (*list).room {
        return fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    let first = std::ptr::addr_of_mut!((*list).first) as *mut Attribute;
    first.add((*list).count).write(Attribute { kind, value, size });
    (*list).count += 1;
    1
}
pub unsafe extern "win64" fn DeleteProcThreadAttributeList(_list: usize) {}

/// PROCESS_INFORMATION
#[repr(C)]
pub struct ProcessInfo {
    process: Handle,
    thread: Handle,
    process_id: u32,
    thread_id: u32,
}
narrow::shape!(ProcessInfo { process: Handle, thread: Handle, process_id: u32, thread_id: u32 });
struct Wanted {
    name: Option<String>,
    line: Option<String>,
    directory: Option<String>,
    /// All variables, if the program does not want to hand on its own.
    variables: Option<Vec<String>>,
}
unsafe fn create(wanted: Wanted, flags: u32, startup: *const StartupInfo, out: *mut ProcessInfo) -> Result<(), u32> {
    const CREATE_SUSPENDED: u32 = 4;
    const USE_STREAMS: u32 = 0x100;
    const HAS_LIST: u32 = 0x8_0000;
    const HANDLES: usize = 0x2_0002; // PROC_THREAD_ATTRIBUTE_HANDLE_LIST
    const F_GETFD: i32 = 1;
    if out.is_null() || startup.is_null() || (wanted.name.is_none() && wanted.line.is_none()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let directory = native(wanted.directory.as_deref().unwrap_or(".")).filter(|d| d.is_dir()).ok_or(ERROR_DIRECTORY)?;
    let (file, args) = read_line(wanted.name, wanted.line).ok_or(ERROR_FILE_NOT_FOUND)?;
    let mut given = Given::default();
    if flags & HAS_LIST != 0 {
        let list = (*(startup as *const LongStartupInfo)).list;
        let attributes = if list.is_null() { &[] } else { (*list).all() };
        for a in attributes.iter().filter(|a| a.kind == HANDLES && !a.value.is_null()) {
            for handle in std::slice::from_raw_parts(a.value, a.size / size_of::<Handle>()) {
                // Events and the like belong to one process here. The new one would wait for them forever.
                let fd = to_fd(*handle).filter(|fd| fcntl(*fd, F_GETFD, 0) >= 0).ok_or_else(|| {
                    gunnlod::once("suttung: other programs can only get handles of files".into());
                    ERROR_NOT_SUPPORTED
                })?;
                given.files.push(fd);
            }
        }
    }
    // Only changes are told, since Suttung itself needs some variables that programs may leave out.
    if let Some(all) = wanted.variables {
        let own = environment();
        let own: HashMap<&str, &str> = own.split('\0').filter_map(|v| v.split_once('=')).collect();
        let pairs = all.iter().filter_map(|v| v.split_once('=')).filter(|(k, _)| !k.is_empty());
        given.variables.extend(pairs.filter(|(k, v)| own.get(k) != Some(v)).map(|(k, v)| (k.to_string(), v.to_string())));
    }
    if (*startup).flags & USE_STREAMS != 0 {
        let copy = |h| BorrowedFd::borrow_raw(to_fd(h).filter(|fd| *fd >= 0)?).try_clone_to_owned().ok();
        given.streams = (*startup).streams.map(copy);
    }
    if flags & CREATE_SUSPENDED != 0 {
        gunnlod::once("suttung: new programs start at once, even if they should wait".into());
    }
    let child = start(&file, &args, &directory, given)?;
    let Kind::Child { id, .. } = *child.kind() else { unreachable!() };
    // The handle of the first thread stands for the whole program too: both end at the same time.
    let process = objects().add(child.clone());
    let thread = objects().add(child);
    out.write(ProcessInfo { process, thread, process_id: id, thread_id: id });
    Ok(())
}
/// The texts before an empty one.
unsafe fn texts<T: Copy + PartialEq + Default>(mut at: *const T, read: impl Fn(*const T) -> String) -> Option<Vec<String>> {
    if at.is_null() {
        return None;
    }
    let mut all = Vec::new();
    while *at != T::default() {
        all.push(read(at));
        while *at != T::default() {
            at = at.add(1);
        }
        at = at.add(1);
    }
    Some(all)
}
unsafe fn variables(block: usize, flags: u32) -> Option<Vec<String>> {
    const IS_WIDE: u32 = 0x400;
    if flags & IS_WIDE != 0 { texts(block as *const u16, |p| str_w(p)) } else { texts(block as *const i8, |p| str_a(p)) }
}
pub unsafe extern "win64" fn CreateProcessA(
    name: *const i8, line: *const i8, _security: usize, _thread_security: usize, _inherit: Bool, flags: u32,
    environment: usize, directory: *const i8, startup: *const StartupInfo, out: *mut ProcessInfo,
) -> Bool {
    let text = |p: *const i8| (!p.is_null()).then(|| str_a(p));
    let wanted = Wanted {
        name: text(name), line: text(line), directory: text(directory), variables: variables(environment, flags),
    };
    create(wanted, flags, startup, out).map_or_else(|code| fail(code, 0), |()| 1)
}
pub unsafe extern "win64" fn CreateProcessW(
    name: *const u16, line: *const u16, _security: usize, _thread_security: usize, _inherit: Bool, flags: u32,
    environment: usize, directory: *const u16, startup: *const StartupInfo, out: *mut ProcessInfo,
) -> Bool {
    let text = |p: *const u16| (!p.is_null()).then(|| str_w(p));
    let wanted = Wanted {
        name: text(name), line: text(line), directory: text(directory), variables: variables(environment, flags),
    };
    create(wanted, flags, startup, out).map_or_else(|code| fail(code, 0), |()| 1)
}
