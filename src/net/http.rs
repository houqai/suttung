//! winhttp, on top of CFNetwork, which makes the connections, checks certificates and joins the
//! pieces of answers. Its HTTP streams change nothing else about an answer, as winhttp promises too.
//!
//! A request is sent when the program asks for the answer, since all data is known only then.
//! Not there: proxies, cookies that are kept between requests, passwords, and web sockets.
use crate::kernel32::{fail, pool, Bool};
use crate::modules::{api, Handle};
use crate::sync::{self, Kind};
use crate::thread::Blocking;
use gunnlod::once;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

api! {
    WinHttpOpen WinHttpSetStatusCallback WinHttpGetIEProxyConfigForCurrentUser WinHttpGetDefaultProxyConfiguration
    WinHttpSetOption WinHttpConnect WinHttpSendRequest WinHttpQueryHeaders WinHttpReceiveResponse WinHttpOpenRequest
    WinHttpCloseHandle WinHttpReadData WinHttpSetTimeouts WinHttpWriteData WinHttpQueryDataAvailable
    WinHttpAddRequestHeaders WinHttpQueryOption WinHttpCrackUrl WinHttpGetProxyForUrl WinHttpCheckPlatform
}

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const TIMEOUT: u32 = 12002;
const INVALID_URL: u32 = 12005;
const UNKNOWN_SCHEME: u32 = 12006;
const NAME_NOT_RESOLVED: u32 = 12007;
const INVALID_OPTION: u32 = 12009;
const CANCELLED: u32 = 12017;
const WRONG_TYPE: u32 = 12018;
const WRONG_STATE: u32 = 12019;
const CANNOT_CONNECT: u32 = 12029;
const CONNECTION_ERROR: u32 = 12030;
const HEADER_NOT_FOUND: u32 = 12150;
const SECURE_FAILURE: u32 = 12175;

const HANDLE_CREATED: u32 = 0x400;
const HANDLE_CLOSING: u32 = 0x800;
const HEADERS_AVAILABLE: u32 = 0x2_0000;
const DATA_AVAILABLE: u32 = 0x4_0000;
const READ_COMPLETE: u32 = 0x8_0000;
const WRITE_COMPLETE: u32 = 0x10_0000;
const REQUEST_ERROR: u32 = 0x20_0000;
const SEND_COMPLETE: u32 = 0x40_0000;

type Callback = unsafe extern "win64" fn(Handle, usize, u32, *const c_void, u32);

/// What a handle takes over from the one that it is made from.
#[derive(Clone)]
struct Settings {
    agent: String,
    is_async: bool,
    callback: Option<Callback>,
    wanted: u32,
    context: usize,
    /// In milliseconds. 0 and less are without an end.
    connect_timeout: i32,
    receive_timeout: i32,
    redirects: u32,
}
const REDIRECT_NEVER: u32 = 0;
const REDIRECT_KEEPS_SECURE: u32 = 1;

#[derive(Clone, Copy, PartialEq)]
enum Level {
    Session,
    Connection,
    Request,
}
struct Node {
    level: Level,
    settings: Mutex<Settings>,
    /// The host and the port, as they are in an address.
    host: String,
    request: Mutex<Request>,
    handle: AtomicUsize,
    closed: AtomicBool,
    /// Operations in the background, whose news must come before that of the end.
    pending: Mutex<usize>,
    idle: Condvar,
}
#[derive(Default)]
struct Request {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    sent: bool,
    answer: Option<Answer>,
}
struct Answer {
    stream: Stream,
    /// The first line and the headers, each with its line end.
    head: String,
    data: Vec<u8>,
}

fn wide(p: *const u16) -> String {
    if p.is_null() { String::new() } else { unsafe { crate::kernel32::str_w(p) } }
}
/// Text with a length, where -1 means that it ends with a NUL.
unsafe fn sized(p: *const u16, len: u32) -> String {
    match len {
        _ if p.is_null() => String::new(),
        u32::MAX => wide(p),
        n => String::from_utf16_lossy(std::slice::from_raw_parts(p, n as usize)),
    }
}
fn done<T>(result: Result<T, u32>) -> Bool {
    result.map_or_else(|code| fail(code, 0), |_| 1)
}
fn node(h: Handle) -> Result<Arc<Node>, u32> {
    sync::other::<Node>(h).ok_or(ERROR_INVALID_HANDLE)
}
fn at_level(h: Handle, level: Level) -> Result<Arc<Node>, u32> {
    node(h).and_then(|n| if n.level == level { Ok(n) } else { Err(WRONG_TYPE) })
}
fn publish(level: Level, settings: Settings, host: String, request: Request) -> Handle {
    let node = Arc::new(Node {
        level,
        settings: Mutex::new(settings),
        host,
        request: Mutex::new(request),
        handle: AtomicUsize::new(0),
        closed: AtomicBool::new(false),
        pending: Mutex::new(0),
        idle: Condvar::new(),
    });
    let handle = sync::create(None, Kind::Other(node.clone()));
    node.handle.store(handle, SeqCst);
    unsafe { node.tell(HANDLE_CREATED, (&raw const handle).cast(), 8) };
    handle
}

impl Node {
    unsafe fn tell(&self, status: u32, info: *const c_void, len: u32) {
        let (callback, context) = {
            let settings = self.settings.lock().unwrap();
            (settings.callback.filter(|_| settings.wanted & status != 0), settings.context)
        };
        if let Some(callback) = callback {
            callback(self.handle.load(SeqCst), context, status, info, len);
        }
    }
    /// Does something now, or in the background if the program wants that. `news` tells about the result then.
    unsafe fn perform<T: 'static>(
        self: Arc<Node>, function: usize, work: impl FnOnce(&Node) -> Result<T, u32> + 'static,
        news: impl FnOnce(&Node, T) + 'static,
    ) -> Result<Option<T>, u32> {
        /// WINHTTP_ASYNC_RESULT
        #[repr(C)]
        struct Failure {
            function: usize,
            code: u32,
        }
        if !self.settings.lock().unwrap().is_async {
            return work(&self).map(Some);
        }
        *self.pending.lock().unwrap() += 1;
        let copy = self.clone();
        let started = pool::in_thread(move || {
            let node = copy;
            match work(&node) {
                Ok(result) => news(&node, result),
                Err(code) => {
                    let failure = Failure { function, code };
                    unsafe { node.tell(REQUEST_ERROR, (&raw const failure).cast(), 16) };
                }
            }
            *node.pending.lock().unwrap() -= 1;
            node.idle.notify_all();
        });
        if !started {
            *self.pending.lock().unwrap() -= 1;
            return Err(crate::kernel32::GetLastError());
        }
        Ok(None)
    }

    /// Sends the request and waits for the head of the answer.
    fn receive(&self) -> Result<(), u32> {
        const MOST_REDIRECTS: usize = 10;
        let settings = self.settings.lock().unwrap().clone();
        let mut request = self.request.lock().unwrap();
        if !request.sent {
            return Err(WRONG_STATE);
        }
        if request.answer.is_some() {
            return Ok(());
        }
        let mut body = std::mem::take(&mut request.body);
        for _ in 0..=MOST_REDIRECTS {
            let mut stream = Stream::new(&request, &settings.agent, &body)?;
            // Both waits are one here.
            let time = match (settings.connect_timeout, settings.receive_timeout) {
                (1.., 1..) => settings.connect_timeout.saturating_add(settings.receive_timeout),
                _ => 0,
            };
            // An error only shows up when something is read.
            let failure = |stream: &mut Stream| stream.read().err().unwrap_or(CONNECTION_ERROR);
            let head = stream.wait(time, &self.closed).and_then(|()| stream.head().ok_or_else(|| failure(&mut stream)));
            let head = head.map_err(|code| if code == CONNECTION_ERROR { CANNOT_CONNECT } else { code })?;
            let next = (settings.redirects != REDIRECT_NEVER).then(|| redirect(&request.url, &head)).flatten();
            let is_secure = |url: &str| url.starts_with("https:");
            let next = next.filter(|(_, to)| {
                settings.redirects != REDIRECT_KEEPS_SECURE || is_secure(to) || !is_secure(&request.url)
            });
            let Some((status, to)) = next else {
                request.answer = Some(Answer { stream, head, data: Vec::new() });
                return Ok(());
            };
            if matches!(status, 301..=303) && request.method != "HEAD" && request.method != "GET" {
                request.method = "GET".into();
                body.clear();
                request.headers.retain(|(name, _)| !name.to_lowercase().starts_with("content-"));
            }
            if host_of(&to) != host_of(&request.url) {
                // Another server must not learn them.
                request.headers.retain(|(name, _)| !["authorization", "cookie", "host"].contains(&&*name.to_lowercase()));
            }
            request.url = to;
        }
        Err(12156) // too many redirects
    }
    /// Has at least one byte ready, unless the answer has ended. Gives their number.
    fn available(&self) -> Result<usize, u32> {
        let time = self.settings.lock().unwrap().receive_timeout;
        let mut request = self.request.lock().unwrap();
        let answer = request.answer.as_mut().ok_or(WRONG_STATE)?;
        if answer.data.is_empty() {
            answer.stream.wait(time, &self.closed)?;
            answer.data = answer.stream.read()?;
        }
        Ok(answer.data.len())
    }
    fn read(&self, out: usize, room: usize) -> Result<usize, u32> {
        if room == 0 {
            return Ok(0);
        }
        self.available()?;
        let mut request = self.request.lock().unwrap();
        let data = &mut request.answer.as_mut().ok_or(WRONG_STATE)?.data;
        let n = data.len().min(room);
        unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), out as *mut u8, n) };
        data.drain(..n);
        Ok(n)
    }
}

fn host_of(url: &str) -> &str {
    url.split('/').nth(2).unwrap_or("")
}
fn header<'a>(head: &'a str, name: &str) -> impl Iterator<Item = &'a str> {
    let name = name.to_lowercase();
    let lines = head.split("\r\n").skip(1).filter_map(|line| line.split_once(':'));
    lines.filter(move |(n, _)| n.trim().to_lowercase() == name).map(|(_, value)| value.trim())
}
fn status_of(head: &str) -> Option<u32> {
    head.split(' ').nth(1)?.get(..3)?.parse().ok()
}
/// Where an answer sends us, with its status.
fn redirect(from: &str, head: &str) -> Option<(u32, String)> {
    let status = status_of(head).filter(|s| matches!(s, 301 | 302 | 303 | 307 | 308))?;
    let to = header(head, "location").next()?;
    let base = make_url(from, None)?;
    let url = make_url(to, Some(&base))?;
    let text = unsafe { Owned::new(CFURLCopyAbsoluteURL(url.0))? };
    let text = unsafe { string_of(CFURLGetString(text.0)) };
    (text.starts_with("http:") || text.starts_with("https:")).then_some((status, text))
}

// --- CFNetwork ---

type Ref = *const c_void;
/// An object that is released at the end.
struct Owned(Ref);
impl Owned {
    fn new(object: Ref) -> Option<Owned> {
        (!object.is_null()).then(|| Owned(object))
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { crate::cocoa::CFRelease(self.0) };
    }
}
fn string(text: &str) -> Owned {
    let units: Vec<u16> = text.encode_utf16().collect();
    unsafe { Owned(CFStringCreateWithCharacters(std::ptr::null(), units.as_ptr(), units.len() as isize)) }
}
unsafe fn string_of(text: Ref) -> String {
    let len = CFStringGetLength(text);
    let mut units = vec![0u16; len as usize];
    CFStringGetCharacters(text, Range { start: 0, len }, units.as_mut_ptr());
    String::from_utf16_lossy(&units)
}
fn make_url(text: &str, base: Option<&Owned>) -> Option<Owned> {
    const UTF8: u32 = 0x800_0100;
    // Programs may leave characters in it that do not belong there.
    let mut clean = String::new();
    for b in text.bytes() {
        if b.is_ascii_graphic() && !b"\"<>\\^`{|}".contains(&b) {
            clean.push(b.into());
        } else {
            clean += &format!("%{b:02X}");
        }
    }
    let base = base.map_or(std::ptr::null(), |b| b.0);
    Owned::new(unsafe { CFURLCreateWithBytes(std::ptr::null(), clean.as_ptr(), clean.len() as isize, UTF8, base) })
}

/// A request that is under way, and its answer.
struct Stream(Owned);
// It is only used by one thread at a time.
unsafe impl Send for Stream {}
impl Stream {
    fn new(request: &Request, agent: &str, body: &[u8]) -> Result<Stream, u32> {
        let _qos = crate::thread::fibers::host_qos();
        unsafe extern "C" fn nothing(_stream: Ref, _event: usize, _info: *mut c_void) {}
        const ALL_EVENTS: usize = 2 | 8 | 16;
        let url = make_url(&request.url, None).ok_or(INVALID_URL)?;
        let null = std::ptr::null();
        unsafe {
            let message = CFHTTPMessageCreateRequest(null, string(&request.method).0, url.0, kCFHTTPVersion1_1);
            let message = Owned::new(message).ok_or(INVALID_URL)?;
            let set = |name: &str, value: &str| CFHTTPMessageSetHeaderFieldValue(message.0, string(name).0, string(value).0);
            if !agent.is_empty() {
                set("User-Agent", agent);
            }
            if !body.is_empty() || !["GET", "HEAD"].contains(&&*request.method) {
                set("Content-Length", &body.len().to_string());
                CFHTTPMessageSetBody(message.0, Owned(CFDataCreate(null, body.as_ptr(), body.len() as isize)).0);
            }
            for (name, value) in request.headers.iter().filter(|(name, _)| !name.eq_ignore_ascii_case("content-length")) {
                set(name, value);
            }
            let stream = Owned::new(CFReadStreamCreateForHTTPRequest(null, message.0)).ok_or(INVALID_URL)?;
            // Without somebody who listens, the run loop would not wake for it.
            let context = [0usize; 5];
            CFReadStreamSetClient(stream.0, ALL_EVENTS, nothing, context.as_ptr());
            if CFReadStreamOpen(stream.0) == 0 {
                return Err(CANNOT_CONNECT);
            }
            Ok(Stream(stream))
        }
    }
    /// Waits until there is data, or the end.
    fn wait(&mut self, ms: i32, closed: &AtomicBool) -> Result<(), u32> {
        const AT_END: isize = 5;
        const FAILED: isize = 7;
        const SLICE: f64 = 0.05;
        let deadline = (ms > 0).then(|| Instant::now() + Duration::from_millis(ms as u64));
        let mode = string("suttung.http");
        let _blocking = Blocking::enter();
        let _qos = crate::thread::fibers::host_qos();
        unsafe {
            let run_loop = CFRunLoopGetCurrent();
            CFReadStreamScheduleWithRunLoop(self.0 .0, run_loop, mode.0);
            let result = loop {
                match CFReadStreamGetStatus(self.0 .0) {
                    AT_END => break Ok(()),
                    FAILED => break Err(self.error()),
                    // It also says so after an error, which the next read gives.
                    _ if CFReadStreamHasBytesAvailable(self.0 .0) != 0 => break Ok(()),
                    _ if closed.load(SeqCst) => break Err(CANCELLED),
                    _ if deadline.is_some_and(|d| Instant::now() >= d) => break Err(TIMEOUT),
                    _ => _ = CFRunLoopRunInMode(mode.0, SLICE, 1),
                }
            };
            CFReadStreamUnscheduleFromRunLoop(self.0 .0, run_loop, mode.0);
            result
        }
    }
    fn error(&self) -> u32 {
        const SECURE: isize = 3;
        const NAMES: isize = 12;
        let error = unsafe { CFReadStreamGetError(self.0 .0) };
        match error.domain {
            SECURE => SECURE_FAILURE,
            NAMES => NAME_NOT_RESOLVED,
            // The same errors with other numbers.
            _ if (-9999..=-9800).contains(&error.code) => SECURE_FAILURE,
            _ => CONNECTION_ERROR,
        }
    }
    /// Nothing at the end. Call `wait` before.
    fn read(&mut self) -> Result<Vec<u8>, u32> {
        let mut data = vec![0; 0x4000];
        let n = unsafe { CFReadStreamRead(self.0 .0, data.as_mut_ptr(), data.len() as isize) };
        if n < 0 {
            return Err(self.error());
        }
        data.truncate(n as usize);
        Ok(data)
    }
    fn head(&self) -> Option<String> {
        unsafe {
            let message = Owned::new(CFReadStreamCopyProperty(self.0 .0, kCFStreamPropertyHTTPResponseHeader))?;
            let data = Owned::new(CFHTTPMessageCopySerializedMessage(message.0))?;
            let bytes = std::slice::from_raw_parts(CFDataGetBytePtr(data.0), CFDataGetLength(data.0) as usize);
            let text = String::from_utf8_lossy(bytes);
            let end = text.find("\r\n\r\n").map_or(text.len(), |i| i + 2);
            Some(text[..end].to_string())
        }
    }
}
/// Gets a small file for ourselves, or nothing if that does not work in time.
pub fn download(url: &str) -> Option<Vec<u8>> {
    const MOST: usize = 32 << 20;
    const TIME: Duration = Duration::from_secs(15);
    let request = Request { method: "GET".into(), url: url.into(), ..Request::default() };
    let mut stream = Stream::new(&request, "Suttung", &[]).ok()?;
    let deadline = Instant::now() + TIME;
    let (mut data, never) = (Vec::new(), AtomicBool::new(false));
    loop {
        let left = deadline.saturating_duration_since(Instant::now()).as_millis() as i32;
        if left == 0 {
            return None;
        }
        stream.wait(left, &never).ok()?;
        let part = stream.read().ok()?;
        if part.is_empty() {
            break;
        }
        data.extend(part);
        if data.len() > MOST {
            return None;
        }
    }
    let is_ok = stream.head()?.split(' ').nth(1) == Some("200");
    is_ok.then_some(data)
}
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { CFReadStreamClose(self.0 .0) };
    }
}
#[repr(C)]
struct Range {
    start: isize,
    len: isize,
}
#[repr(C)]
struct StreamError {
    domain: isize,
    code: i32,
}
#[link(name = "CFNetwork", kind = "framework")]
extern "C" {
    static kCFHTTPVersion1_1: Ref;
    static kCFStreamPropertyHTTPResponseHeader: Ref;
    fn CFHTTPMessageCreateRequest(allocator: Ref, method: Ref, url: Ref, version: Ref) -> Ref;
    fn CFHTTPMessageSetHeaderFieldValue(message: Ref, name: Ref, value: Ref);
    fn CFHTTPMessageSetBody(message: Ref, data: Ref);
    fn CFHTTPMessageCopySerializedMessage(message: Ref) -> Ref;
    fn CFReadStreamCreateForHTTPRequest(allocator: Ref, request: Ref) -> Ref;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringCreateWithCharacters(allocator: Ref, text: *const u16, len: isize) -> Ref;
    fn CFStringGetLength(s: Ref) -> isize;
    fn CFStringGetCharacters(s: Ref, range: Range, out: *mut u16);
    fn CFDataCreate(allocator: Ref, bytes: *const u8, len: isize) -> Ref;
    fn CFDataGetBytePtr(data: Ref) -> *const u8;
    fn CFDataGetLength(data: Ref) -> isize;
    fn CFURLCreateWithBytes(allocator: Ref, bytes: *const u8, len: isize, encoding: u32, base: Ref) -> Ref;
    fn CFURLCopyAbsoluteURL(url: Ref) -> Ref;
    fn CFURLGetString(url: Ref) -> Ref;
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopRunInMode(mode: Ref, seconds: f64, one_source: u8) -> i32;
    fn CFReadStreamOpen(stream: Ref) -> u8;
    fn CFReadStreamClose(stream: Ref);
    fn CFReadStreamGetStatus(stream: Ref) -> isize;
    fn CFReadStreamGetError(stream: Ref) -> StreamError;
    fn CFReadStreamHasBytesAvailable(stream: Ref) -> u8;
    fn CFReadStreamRead(stream: Ref, out: *mut u8, len: isize) -> isize;
    fn CFReadStreamCopyProperty(stream: Ref, name: Ref) -> Ref;
    fn CFReadStreamSetClient(
        stream: Ref, events: usize, f: unsafe extern "C" fn(Ref, usize, *mut c_void), context: *const usize,
    ) -> u8;
    fn CFReadStreamScheduleWithRunLoop(stream: Ref, run_loop: Ref, mode: Ref);
    fn CFReadStreamUnscheduleFromRunLoop(stream: Ref, run_loop: Ref, mode: Ref);
}

// --- Handles ---

unsafe extern "win64" fn WinHttpCheckPlatform() -> Bool {
    1
}
unsafe extern "win64" fn WinHttpOpen(
    agent: *const u16, access: u32, _proxy: *const u16, _bypass: *const u16, flags: u32,
) -> Handle {
    const ASYNC: u32 = 0x1000_0000;
    const NAMED_PROXY: u32 = 3;
    if access == NAMED_PROXY {
        once("suttung: winhttp does not use proxies".into());
    }
    let settings = Settings {
        agent: wide(agent),
        is_async: flags & ASYNC != 0,
        callback: None,
        wanted: 0,
        context: 0,
        connect_timeout: 60_000,
        receive_timeout: 30_000,
        redirects: REDIRECT_KEEPS_SECURE,
    };
    publish(Level::Session, settings, String::new(), Request::default())
}
unsafe extern "win64" fn WinHttpConnect(session: Handle, host: *const u16, port: u16, _reserved: u32) -> Handle {
    let session = match at_level(session, Level::Session) {
        Ok(session) => session,
        Err(code) => return fail(code, 0),
    };
    let host = wide(host);
    if host.is_empty() || host.contains(['/', '@', '?', '#']) {
        return fail(INVALID_URL, 0);
    }
    let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host };
    let host = if port == 0 { host } else { format!("{host}:{port}") };
    let settings = session.settings.lock().unwrap().clone();
    publish(Level::Connection, settings, host, Request::default())
}
unsafe extern "win64" fn WinHttpOpenRequest(
    connection: Handle, method: *const u16, path: *const u16, _version: *const u16, referrer: *const u16,
    types: *const *const u16, flags: u32,
) -> Handle {
    const SECURE: u32 = 0x80_0000;
    let connection = match at_level(connection, Level::Connection) {
        Ok(connection) => connection,
        Err(code) => return fail(code, 0),
    };
    let is_secure = flags & SECURE != 0;
    let (scheme, usual) = if is_secure { ("https", ":443") } else { ("http", ":80") };
    let host = connection.host.strip_suffix(usual).unwrap_or(&connection.host);
    let path = wide(path);
    let slash = if path.starts_with('/') { "" } else { "/" };
    let mut request = Request { url: format!("{scheme}://{host}{slash}{path}"), ..Request::default() };
    request.method = Some(wide(method)).filter(|m| !m.is_empty()).unwrap_or("GET".into()).to_uppercase();
    if !referrer.is_null() {
        request.headers.push(("Referer".into(), wide(referrer)));
    }
    if !types.is_null() {
        let all: Vec<String> = (0..).map(|i| *types.add(i)).take_while(|t| !t.is_null()).map(wide).collect();
        request.headers.push(("Accept".into(), all.join(", ")));
    }
    let settings = connection.settings.lock().unwrap().clone();
    publish(Level::Request, settings, host.to_string(), request)
}
unsafe extern "win64" fn WinHttpCloseHandle(h: Handle) -> Bool {
    let node = match node(h) {
        Ok(node) => node,
        Err(code) => return fail(code, 0),
    };
    sync::close(h);
    node.closed.store(true, SeqCst);
    let is_waiting = *node.pending.lock().unwrap() > 0;
    let end = move || {
        let mut pending = node.pending.lock().unwrap();
        while *pending > 0 {
            pending = node.idle.wait(pending).unwrap();
        }
        drop(pending);
        let handle = node.handle.load(SeqCst);
        unsafe { node.tell(HANDLE_CLOSING, (&raw const handle).cast(), 8) };
    };
    // The caller may be the callback of the operation itself.
    if is_waiting { pool::in_thread(end) as Bool } else {
        end();
        1
    }
}
unsafe extern "win64" fn WinHttpSetStatusCallback(h: Handle, callback: Option<Callback>, wanted: u32, _reserved: usize) -> usize {
    const INVALID_CALLBACK: usize = usize::MAX;
    match node(h) {
        Ok(node) => {
            let mut settings = node.settings.lock().unwrap();
            settings.wanted = wanted;
            std::mem::replace(&mut settings.callback, callback).map_or(0, |f| f as usize)
        }
        Err(code) => fail(code, INVALID_CALLBACK),
    }
}

// --- Settings ---

const OPTION_CONNECT_TIMEOUT: u32 = 3;
const OPTION_RECEIVE_TIMEOUT: u32 = 6;
const OPTION_RESPONSE_TIMEOUT: u32 = 7;
const OPTION_URL: u32 = 34;
const OPTION_AGENT: u32 = 41;
const OPTION_CONTEXT: u32 = 45;
const OPTION_REDIRECTS: u32 = 88;

unsafe extern "win64" fn WinHttpSetTimeouts(h: Handle, _resolve: i32, connect: i32, _send: i32, receive: i32) -> Bool {
    done(node(h).map(|node| {
        let mut settings = node.settings.lock().unwrap();
        (settings.connect_timeout, settings.receive_timeout) = (connect, receive);
    }))
}
unsafe extern "win64" fn WinHttpSetOption(h: Handle, option: u32, value: *const u8, len: u32) -> Bool {
    const SECURITY_FLAGS: u32 = 31;
    const DISABLE: u32 = 63;
    const DECOMPRESSION: u32 = 118;
    const WEB_SOCKET: u32 = 114;
    const NO_REDIRECTS: u32 = 2;
    done(node(h).and_then(|node| {
        let number = || if value.is_null() || len < 4 { Err(ERROR_INVALID_PARAMETER) } else { Ok((value as *const u32).read_unaligned()) };
        let mut settings = node.settings.lock().unwrap();
        match option {
            OPTION_CONNECT_TIMEOUT => settings.connect_timeout = number()? as i32,
            OPTION_RECEIVE_TIMEOUT | OPTION_RESPONSE_TIMEOUT => settings.receive_timeout = number()? as i32,
            OPTION_AGENT => settings.agent = sized(value.cast(), len).trim_end_matches('\0').into(),
            OPTION_CONTEXT if value.is_null() || len < 8 => return Err(ERROR_INVALID_PARAMETER),
            OPTION_CONTEXT => settings.context = (value as *const usize).read_unaligned(),
            OPTION_REDIRECTS => settings.redirects = number()?,
            DISABLE => {
                if number()? & NO_REDIRECTS != 0 {
                    settings.redirects = REDIRECT_NEVER;
                }
            }
            // The program must not believe that these work. Certificates are always checked.
            SECURITY_FLAGS if number()? == 0 => {}
            SECURITY_FLAGS | DECOMPRESSION | WEB_SOCKET => {
                once(format!("suttung: winhttp does not support the option {option}"));
                return Err(INVALID_OPTION);
            }
            // Others are about speed, or things that are not there.
            _ => once(format!("suttung: winhttp ignores the option {option}")),
        }
        Ok(())
    }))
}
/// Copies text, and tells its length in bytes: without the NUL, but with it if there is not enough room.
unsafe fn give_text(text: &str, out: *mut u8, len: *mut u32) -> Result<(), u32> {
    if len.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let size = units.len() as u32 * 2;
    if out.is_null() || *len < size {
        *len = size;
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    std::ptr::copy_nonoverlapping(units.as_ptr().cast(), out, size as usize);
    *len = size - 2;
    Ok(())
}
unsafe fn give_bytes(bytes: &[u8], out: *mut u8, len: *mut u32) -> Result<(), u32> {
    if len.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let room = std::mem::replace(&mut *len, bytes.len() as u32);
    if out.is_null() || (room as usize) < bytes.len() {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    Ok(())
}
unsafe extern "win64" fn WinHttpQueryOption(h: Handle, option: u32, out: *mut u8, len: *mut u32) -> Bool {
    done(node(h).and_then(|node| {
        let settings = node.settings.lock().unwrap().clone();
        match option {
            OPTION_CONNECT_TIMEOUT => give_bytes(&settings.connect_timeout.to_le_bytes(), out, len),
            OPTION_RECEIVE_TIMEOUT | OPTION_RESPONSE_TIMEOUT => give_bytes(&settings.receive_timeout.to_le_bytes(), out, len),
            OPTION_CONTEXT => give_bytes(&settings.context.to_le_bytes(), out, len),
            OPTION_REDIRECTS => give_bytes(&settings.redirects.to_le_bytes(), out, len),
            OPTION_AGENT => give_text(&settings.agent, out, len),
            OPTION_URL if node.level == Level::Request => give_text(&node.request.lock().unwrap().url, out, len),
            _ => {
                once(format!("suttung: winhttp does not know the option {option}"));
                Err(INVALID_OPTION)
            }
        }
    }))
}

// --- Requests ---

fn add_headers(request: &mut Request, text: &str, how: u32) {
    const REPLACE: u32 = 0x8000_0000;
    const ONLY_NEW: u32 = 0x1000_0000;
    for (name, value) in text.split(['\r', '\n']).filter_map(|line| line.split_once(':')) {
        let (name, value) = (name.trim(), value.trim());
        let is_there = request.headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name));
        if how & ONLY_NEW != 0 && is_there {
            continue;
        }
        if how & REPLACE != 0 {
            request.headers.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
            if value.is_empty() {
                continue;
            }
        }
        match request.headers.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            // One line can have several values.
            Some((_, old)) => *old += &format!(", {value}"),
            None => request.headers.push((name.into(), value.into())),
        }
    }
}
unsafe extern "win64" fn WinHttpAddRequestHeaders(h: Handle, text: *const u16, len: u32, how: u32) -> Bool {
    done(at_level(h, Level::Request).map(|node| add_headers(&mut node.request.lock().unwrap(), &sized(text, len), how)))
}
unsafe extern "win64" fn WinHttpSendRequest(
    h: Handle, headers: *const u16, headers_len: u32, data: *const u8, len: u32, _total: u32, context: usize,
) -> Bool {
    const SEND: usize = 5;
    done(at_level(h, Level::Request).and_then(|node| {
        if context != 0 {
            node.settings.lock().unwrap().context = context;
        }
        {
            let mut request = node.request.lock().unwrap();
            add_headers(&mut request, &sized(headers, headers_len), 0);
            request.body = if data.is_null() { Vec::new() } else { std::slice::from_raw_parts(data, len as usize).to_vec() };
            // The same request can be sent again.
            (request.sent, request.answer) = (true, None);
        }
        node.perform(SEND, |_| Ok(()), |node, ()| node.tell(SEND_COMPLETE, std::ptr::null(), 0))
    }))
}
unsafe extern "win64" fn WinHttpWriteData(h: Handle, data: *const u8, len: u32, count: *mut u32) -> Bool {
    const WRITE: usize = 4;
    done(at_level(h, Level::Request).and_then(|node| {
        {
            let mut request = node.request.lock().unwrap();
            if !request.sent || request.answer.is_some() {
                return Err(WRONG_STATE);
            }
            if len > 0 {
                request.body.extend_from_slice(std::slice::from_raw_parts(data, len as usize));
            }
        }
        if !count.is_null() {
            *count = len;
        }
        node.perform(WRITE, move |_| Ok(len), |node, len| node.tell(WRITE_COMPLETE, (&raw const len).cast(), 4))
    }))
}
unsafe extern "win64" fn WinHttpReceiveResponse(h: Handle, _reserved: usize) -> Bool {
    const RECEIVE: usize = 1;
    let result = at_level(h, Level::Request).and_then(|node| {
        node.perform(RECEIVE, |node| node.receive(), |node, ()| node.tell(HEADERS_AVAILABLE, std::ptr::null(), 0))
    });
    done(result)
}
unsafe extern "win64" fn WinHttpQueryDataAvailable(h: Handle, count: *mut u32) -> Bool {
    const QUERY: usize = 2;
    let result = at_level(h, Level::Request).and_then(|node| {
        node.perform(QUERY, |node| node.available(), |node, n| {
            let n = n as u32;
            node.tell(DATA_AVAILABLE, (&raw const n).cast(), 4)
        })
    });
    done(result.map(|n| if let (Some(n), false) = (n, count.is_null()) { *count = n as u32 }))
}
unsafe extern "win64" fn WinHttpReadData(h: Handle, out: usize, room: u32, count: *mut u32) -> Bool {
    const READ: usize = 3;
    let result = at_level(h, Level::Request).and_then(|node| {
        let work = move |node: &Node| node.read(out, room as usize);
        node.perform(READ, work, move |node, n| node.tell(READ_COMPLETE, out as *const c_void, n as u32))
    });
    done(result.map(|n| if let (Some(n), false) = (n, count.is_null()) { *count = n as u32 }))
}

/// The headers that have numbers, from 0 on. Those with an empty name are not headers.
const HEADERS: [&str; 71] = [
    "Mime-Version", "Content-Type", "Content-Transfer-Encoding", "Content-ID", "Content-Description", "Content-Length",
    "Content-Language", "Allow", "Public", "Date", "Expires", "Last-Modified", "Message-ID", "URI", "Derived-From", "Cost",
    "Link", "Pragma", "", "", "", "", "", "Connection", "Accept", "Accept-Charset", "Accept-Encoding", "Accept-Language",
    "Authorization", "Content-Encoding", "Forwarded", "From", "If-Modified-Since", "Location", "Orig-URI", "Referer",
    "Retry-After", "Server", "Title", "User-Agent", "WWW-Authenticate", "Proxy-Authenticate", "Accept-Ranges", "Set-Cookie",
    "Cookie", "", "Refresh", "Content-Disposition", "Age", "Cache-Control", "Content-Base", "Content-Location", "Content-MD5",
    "Content-Range", "ETag", "Host", "If-Match", "If-None-Match", "If-Range", "If-Unmodified-Since", "Max-Forwards",
    "Proxy-Authorization", "Range", "Transfer-Encoding", "Upgrade", "Vary", "Via", "Warning", "Expect", "Proxy-Connection",
    "Unless-Modified-Since",
];
unsafe extern "win64" fn WinHttpQueryHeaders(
    h: Handle, what: u32, name: *const u16, out: *mut u8, len: *mut u32, index: *mut u32,
) -> Bool {
    const VERSION: u32 = 18;
    const STATUS: u32 = 19;
    const STATUS_TEXT: u32 = 20;
    const RAW: u32 = 21;
    const RAW_LINES: u32 = 22;
    const METHOD: u32 = 45;
    const CUSTOM: u32 = 0xffff;
    const OF_REQUEST: u32 = 0x8000_0000;
    const AS_TIME: u32 = 0x4000_0000;
    const AS_NUMBER: u32 = 0x2000_0000;
    const AS_LONG: u32 = 0x800_0000;
    done(at_level(h, Level::Request).and_then(|node| {
        let request = node.request.lock().unwrap();
        let head = if what & OF_REQUEST != 0 {
            let lines: String = request.headers.iter().map(|(n, v)| format!("{n}: {v}\r\n")).collect();
            format!("{} HTTP/1.1\r\n{lines}", request.method)
        } else {
            request.answer.as_ref().ok_or(WRONG_STATE)?.head.clone()
        };
        let first = head.split("\r\n").next().unwrap_or("");
        let nth = if index.is_null() { 0 } else { *index };
        let text = match what & 0xffff {
            VERSION => first.split(' ').next().unwrap_or("").to_string(),
            STATUS => status_of(&head).map(|s| s.to_string()).unwrap_or_default(),
            STATUS_TEXT => first.splitn(3, ' ').nth(2).unwrap_or("").to_string(),
            RAW => head.replace("\r\n", "\0"),
            RAW_LINES => format!("{head}\r\n"),
            METHOD => request.method.clone(),
            kind => {
                let own = wide(name);
                let name = if kind == CUSTOM { &own } else { HEADERS.get(kind as usize).copied().unwrap_or("") };
                let value = header(&head, name).nth(nth as usize).ok_or(HEADER_NOT_FOUND)?;
                value.to_string()
            }
        };
        if what & AS_TIME != 0 {
            once("suttung: winhttp does not give headers as a time".into());
            return Err(HEADER_NOT_FOUND);
        }
        if what & AS_NUMBER != 0 {
            let n: u32 = text.parse().map_err(|_| 12152u32)?; // not what the server should say
            give_bytes(&n.to_le_bytes(), out, len)?;
        } else if what & AS_LONG != 0 {
            let n: u64 = text.parse().map_err(|_| 12152u32)?;
            give_bytes(&n.to_le_bytes(), out, len)?;
        } else {
            give_text(&text, out, len)?;
        }
        if !index.is_null() {
            *index = nth + 1;
        }
        Ok(())
    }))
}

// --- Addresses and proxies ---

/// A part of URL_COMPONENTS.
#[repr(C)]
struct Component {
    at: *mut u16,
    len: u32,
}
#[repr(C)]
struct Components {
    size: u32,
    scheme: Component,
    /// The number of the scheme is in the place after its length.
    host: Component,
    user: Component,
    password: Component,
    path: Component,
    extra: Component,
}
narrow::unknown!(Components);
unsafe extern "win64" fn WinHttpCrackUrl(url: *const u16, len: u32, _flags: u32, out: *mut Components) -> Bool {
    const HTTP: u32 = 1;
    const HTTPS: u32 = 2;
    if url.is_null() || out.is_null() {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let len = if len == 0 { (0..).take_while(|i| *url.add(*i) != 0).count() } else { len as usize };
    let units = std::slice::from_raw_parts(url, len);
    let find = |from: usize, to: usize, any: &str| {
        units[from..to].iter().position(|u| any.encode_utf16().any(|a| a == *u)).map(|i| from + i)
    };
    let text = |from: usize, to: usize| String::from_utf16_lossy(&units[from..to]);
    let Some(colon) = find(0, len, ":").filter(|i| text(*i, len).starts_with("://")) else { return fail(UNKNOWN_SCHEME, 0) };
    let (number, usual) = match &*text(0, colon).to_lowercase() {
        "http" => (HTTP, 80),
        "https" => (HTTPS, 443),
        _ => return fail(UNKNOWN_SCHEME, 0),
    };
    let start = colon + 3;
    let host_end = find(start, len, "/?#").unwrap_or(len);
    // A name and a password can be in front of the host.
    let at = (start..host_end).rev().find(|i| units[*i] == u16::from(b'@'));
    let host = at.map_or(start, |i| i + 1);
    let user_end = at.and_then(|at| find(start, at, ":")).or(at).unwrap_or(start);
    let password = if at.is_some_and(|at| user_end < at) { user_end + 1 } else { user_end };
    let after_brackets = find(host, host_end, "]").unwrap_or(host);
    let port_at = find(after_brackets, host_end, ":");
    let port = match port_at.map(|i| text(i + 1, host_end)) {
        Some(port) if !port.is_empty() => match port.parse::<u16>() {
            Ok(port) => port,
            Err(_) => return fail(INVALID_URL, 0),
        },
        _ => usual,
    };
    let name_end = port_at.unwrap_or(host_end);
    if name_end == host {
        return fail(INVALID_URL, 0);
    }
    let extra = find(host_end, len, "?#").unwrap_or(len);

    let out = &mut *out;
    // Without a place for the extra part it belongs to the path.
    let path_end = if out.extra.at.is_null() && out.extra.len == 0 { len } else { extra };
    let parts = [
        (&mut out.scheme, 0, colon), (&mut out.host, host, name_end), (&mut out.user, start, user_end),
        (&mut out.password, password, at.unwrap_or(password)), (&mut out.path, host_end, path_end), (&mut out.extra, extra, len),
    ];
    for (part, from, to) in parts {
        if !part.at.is_null() {
            if (part.len as usize) <= to - from {
                part.len = (to - from + 1) as u32;
                return fail(ERROR_INSUFFICIENT_BUFFER, 0);
            }
            std::ptr::copy_nonoverlapping(units[from..to].as_ptr(), part.at, to - from);
            *part.at.add(to - from) = 0;
        } else if part.len != 0 {
            part.at = url.add(from).cast_mut();
        } else {
            continue;
        }
        part.len = (to - from) as u32;
    }
    // These are in the gaps after two of the lengths.
    ((&raw mut out.scheme.len).add(1)).write(number);
    ((&raw mut out.host.len).add(1) as *mut u16).write(port);
    1
}
/// No proxy.
unsafe extern "win64" fn WinHttpGetIEProxyConfigForCurrentUser(out: *mut [usize; 4]) -> Bool {
    *out = [0; 4];
    1
}
unsafe extern "win64" fn WinHttpGetDefaultProxyConfiguration(out: *mut [usize; 3]) -> Bool {
    const NO_PROXY: usize = 1;
    *out = [NO_PROXY, 0, 0];
    1
}
unsafe extern "win64" fn WinHttpGetProxyForUrl(_session: usize, _url: usize, _options: usize, _out: usize) -> Bool {
    const ERROR_WINHTTP_AUTODETECTION_FAILED: u32 = 12180;
    fail(ERROR_WINHTTP_AUTODETECTION_FAILED, 0)
}
