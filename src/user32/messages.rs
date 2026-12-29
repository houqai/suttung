//! Message queues: one per thread that uses windows.
//!
//! A queue has an event object. Everything that arrives sets it, so a thread can wait for
//! messages and for other objects at the same time.
use super::input::{Input, Taken};
use super::procedure::{call, call_program};
use super::*;
use crate::kernel32::ticks;
use crate::sync::{self, objects, Kind, Object, INFINITE, WAIT_TIMEOUT};
use std::collections::VecDeque;
use std::sync::OnceLock;

const ERROR_INVALID_THREAD_ID: u32 = 1444;
const WM_PAINT: u32 = 0x0f;
const WM_QUIT: u32 = 0x12;
const WM_TIMER: u32 = 0x113;

api! {
    GetMessageA GetMessageW PeekMessageA PeekMessageW WaitMessage TranslateMessage
    PostMessageA PostMessageW PostThreadMessageA PostThreadMessageW PostQuitMessage
    MsgWaitForMultipleObjects MsgWaitForMultipleObjectsEx GetQueueStatus GetInputState
    GetMessageTime GetMessagePos GetMessageExtraInfo SetMessageExtraInfo InSendMessage InSendMessageEx ReplyMessage
    SetTimer KillTimer RegisterWindowMessageA RegisterWindowMessageW RegisterClipboardFormatA RegisterClipboardFormatW
    IsDialogMessageA IsDialogMessageW TranslateAcceleratorA TranslateAcceleratorW
    WaitForInputIdle AttachThreadInput
}

#[repr(C)]
#[derive(Clone, std::marker::Copy, Default, Debug)]
pub(super) struct Msg {
    pub hwnd: Hwnd,
    pub message: u32,
    pub w: usize,
    pub l: isize,
    pub time: u32,
    pub at: Point,
}

/// A message from another thread, which waits for the answer.
struct Sent {
    hwnd: Hwnd,
    message: u32,
    w: usize,
    l: isize,
    unicode: bool,
    answer: OnceLock<isize>,
    answered: Arc<Object>,
}
impl Sent {
    fn answer(&self, value: isize) {
        if self.answer.set(value).is_ok() {
            signal(&self.answered);
        }
    }
}

/// What macOS has done with a window.
#[derive(Clone, std::marker::Copy, PartialEq)]
pub(super) enum NativeEvent {
    Placed,
    Active(bool),
    Minimized(bool),
}

struct Timer {
    hwnd: Hwnd,
    id: usize,
    period: u64,
    due: u64,
    procedure: usize,
}

pub(super) struct Queue {
    event: Arc<Object>,
    posted: VecDeque<Msg>,
    sent: VecDeque<Arc<Sent>>,
    pub native: VecDeque<(Hwnd, NativeEvent)>,
    pub input: VecDeque<Input>,
    quit: Option<i32>,
    timers: Vec<Timer>,
    timers_created: usize,
    pub active: Hwnd,
    pub focus: Hwnd,
    pub capture: Hwnd,
    /// The window that wants to know when the mouse leaves it.
    pub tracked: Hwnd,
    /// The keys as of the last message that was taken. Bit 7: held down, bit 0: toggled.
    pub keys: [u8; 256],
    pub last_click: Option<input::Click>,
    pub pointer: pointer::Last,
    /// The key of the last message that was taken, and the text for TranslateMessage.
    pub typed: Option<(u8, Vec<u16>)>,
    last_time: u32,
    last_position: Point,
}
impl Queue {
    fn new() -> Queue {
        Queue {
            event: Object::new(Kind::Event { manual: false, set: false }),
            posted: VecDeque::new(),
            sent: VecDeque::new(),
            native: VecDeque::new(),
            input: VecDeque::new(),
            quit: None,
            timers: Vec::new(),
            timers_created: 0,
            active: 0,
            focus: 0,
            capture: 0,
            tracked: 0,
            keys: [0; 256],
            last_click: None,
            pointer: Default::default(),
            typed: None,
            last_time: 0,
            last_position: (0, 0),
        }
    }
    pub fn signal(&self) {
        signal(&self.event);
    }
    pub fn release_keys(&mut self) {
        self.keys.iter_mut().for_each(|k| *k &= 1);
    }
}
fn set_event(event: &Arc<Object>, value: bool) {
    let objects = objects();
    if let Kind::Event { set, .. } = &mut *event.kind() {
        *set = value;
    }
    if value {
        objects.wake(event);
    }
}
fn signal(event: &Arc<Object>) {
    set_event(event, true);
}

/// The queue of the current thread. It is made when it is needed first.
pub(super) fn own_queue(state: &mut State) -> &mut Queue {
    state.queues.entry(thread::current_id()).or_insert_with(Queue::new)
}
pub(super) fn wake(state: &State, thread: u32) {
    if let Some(queue) = state.queues.get(&thread) {
        queue.signal();
    }
}
pub(super) fn forget_window(state: &mut State, hwnd: Hwnd) {
    let Some(thread) = state.windows.get(&hwnd).map(|w| w.thread) else { return };
    let Some(queue) = state.queues.get_mut(&thread) else { return };
    queue.posted.retain(|m| m.hwnd != hwnd);
    queue.timers.retain(|t| t.hwnd != hwnd);
    for field in [&mut queue.active, &mut queue.focus, &mut queue.capture, &mut queue.tracked] {
        if *field == hwnd {
            *field = 0;
        }
    }
    if state.foreground == hwnd {
        state.foreground = 0;
    }
}
pub(super) fn remove_queue(state: &mut State, thread: u32) {
    if let Some(queue) = state.queues.remove(&thread) {
        queue.sent.iter().for_each(|s| s.answer(0));
    }
}
/// Lets the thread of a window make it active.
pub(super) fn ask_to_activate(hwnd: Hwnd) {
    let mut state = state();
    let Some(thread) = state.windows.get(&hwnd).map(|w| w.thread) else { return };
    if let Some(queue) = state.queues.get_mut(&thread) {
        queue.native.push_back((hwnd, NativeEvent::Active(true)));
        queue.signal();
    }
}

// --- Sending between threads ---

fn push_sent(thread: u32, hwnd: Hwnd, message: u32, w: usize, l: isize, unicode: bool) -> Option<Arc<Sent>> {
    let mut state = state();
    let queue = state.queues.get_mut(&thread)?;
    let answered = Object::new(Kind::Event { manual: true, set: false });
    let sent = Arc::new(Sent { hwnd, message, w, l, unicode, answer: OnceLock::new(), answered });
    queue.sent.push_back(sent.clone());
    queue.signal();
    Some(sent)
}
pub(super) fn send_without_answer(thread: u32, hwnd: Hwnd, message: u32, w: usize, l: isize, unicode: bool) {
    push_sent(thread, hwnd, message, w, l, unicode);
}
/// Returns None after a timeout. Meanwhile this thread answers messages that others send to it.
pub(super) fn send_to_thread(
    thread: u32, hwnd: Hwnd, message: u32, w: usize, l: isize, unicode: bool, ms: u32,
) -> Option<isize> {
    let sent = push_sent(thread, hwnd, message, w, l, unicode)?;
    let own = own_queue(&mut state()).event.clone();
    let end = (ms != INFINITE).then(|| ticks() + u64::from(ms));
    loop {
        let left = end.map_or(INFINITE, |end| end.saturating_sub(ticks()) as u32);
        let which = sync::wait(vec![sent.answered.clone(), own.clone()], false, left);
        if which != 1 {
            // The event of the queue may have been taken for something that is still there.
            signal(&own);
            return sent.answer.get().copied();
        }
        answer_sent();
    }
}

thread_local! {
    /// The messages from other threads that this one is working on.
    static ANSWERING: std::cell::RefCell<Vec<Arc<Sent>>> = const { std::cell::RefCell::new(Vec::new()) };
}
/// Handles all messages that other threads have sent. Returns whether there were any.
fn answer_sent() -> bool {
    let mut any = false;
    loop {
        let Some(sent) = own_queue(&mut state()).sent.pop_front() else { return any };
        any = true;
        let found = state().windows.get(&sent.hwnd).map(|w| (w.procedure, w.unicode));
        let answer = found.map_or(0, |(f, to_unicode)| {
            ANSWERING.with_borrow_mut(|a| a.push(sent.clone()));
            let answer = call(f, to_unicode, sent.hwnd, sent.message, sent.w, sent.l, sent.unicode);
            ANSWERING.with_borrow_mut(|a| a.pop());
            answer
        });
        sent.answer(answer);
    }
}
unsafe extern "win64" fn InSendMessage() -> Bool {
    ANSWERING.with_borrow(|a| !a.is_empty()) as Bool
}
unsafe extern "win64" fn InSendMessageEx(_reserved: usize) -> u32 {
    const ISMEX_SEND: u32 = 1;
    const ISMEX_REPLIED: u32 = 8;
    ANSWERING.with_borrow(|a| match a.last() {
        None => 0,
        Some(sent) if sent.answer.get().is_some() => ISMEX_SEND | ISMEX_REPLIED,
        Some(_) => ISMEX_SEND,
    })
}
unsafe extern "win64" fn ReplyMessage(answer: isize) -> Bool {
    ANSWERING.with_borrow(|a| a.last().map(|sent| sent.answer(answer))).is_some() as Bool
}

// --- Posting ---

pub fn post(hwnd: Hwnd, message: u32, w: usize, l: isize) -> bool {
    let mut state = state();
    let thread = match hwnd {
        0 => thread::current_id(),
        _ => match state.get(hwnd) {
            Some(w) => w.thread,
            None => return false,
        },
    };
    post_to(&mut state, thread, hwnd, message, w, l)
}
/// For PostThreadMessage.
pub fn post_to_thread(thread: u32, message: u32, w: usize, l: isize) -> bool {
    post_to(&mut state(), thread, 0, message, w, l)
}
pub(super) fn post_to(state: &mut State, thread: u32, hwnd: Hwnd, message: u32, w: usize, l: isize) -> bool {
    let at = state.input.cursor;
    let queue = if thread == thread::current_id() { Some(own_queue(state)) } else { state.queues.get_mut(&thread) };
    let Some(queue) = queue else { return fail(ERROR_INVALID_THREAD_ID, false) };
    queue.posted.push_back(Msg { hwnd, message, w, l, time: ticks() as u32, at });
    queue.signal();
    true
}
unsafe extern "win64" fn PostMessageA(hwnd: Hwnd, message: u32, w: usize, l: isize) -> Bool {
    const BROADCAST: Hwnd = 0xffff;
    if hwnd == BROADCAST {
        let list = state().order.clone();
        for h in list {
            post(h, message, w, l);
        }
        return 1;
    }
    post(hwnd, message, w, l) as Bool
}
unsafe extern "win64" fn PostMessageW(hwnd: Hwnd, message: u32, w: usize, l: isize) -> Bool {
    PostMessageA(hwnd, message, w, l)
}
unsafe extern "win64" fn PostThreadMessageA(thread: u32, message: u32, w: usize, l: isize) -> Bool {
    post_to(&mut state(), thread, 0, message, w, l) as Bool
}
unsafe extern "win64" fn PostThreadMessageW(thread: u32, message: u32, w: usize, l: isize) -> Bool {
    PostThreadMessageA(thread, message, w, l)
}
unsafe extern "win64" fn PostQuitMessage(code: i32) {
    let mut state = state();
    let queue = own_queue(&mut state);
    queue.quit = Some(code);
    queue.signal();
}
fn register_message(name: String) -> u32 {
    const FIRST: usize = 0xc000;
    static NAMES: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut names = NAMES.lock().unwrap();
    let name = name.to_lowercase();
    let index = names.iter().position(|n| *n == name).unwrap_or_else(|| {
        names.push(name);
        names.len() - 1
    });
    (FIRST + index) as u32
}
/// Clipboard formats and messages share their numbers.
unsafe extern "win64" fn RegisterClipboardFormatA(name: *const i8) -> u32 {
    register_message(str_a(name))
}
unsafe extern "win64" fn RegisterClipboardFormatW(name: *const u16) -> u32 {
    register_message(str_w(name))
}
unsafe extern "win64" fn RegisterWindowMessageA(name: *const i8) -> u32 {
    register_message(str_a(name))
}
unsafe extern "win64" fn RegisterWindowMessageW(name: *const u16) -> u32 {
    register_message(str_w(name))
}

// --- Receiving ---

#[derive(Clone, std::marker::Copy)]
pub(super) struct Filter {
    hwnd: Hwnd,
    first: u32,
    last: u32,
}
impl Filter {
    fn message(&self, message: u32) -> bool {
        self.first == 0 && self.last == 0 || (self.first..=self.last).contains(&message)
    }
    fn window(&self, state: &State, hwnd: Hwnd) -> bool {
        const THREAD_MESSAGES: Hwnd = -1isize as usize;
        match self.hwnd {
            0 => true,
            THREAD_MESSAGES => hwnd == 0,
            wanted => state.chain(hwnd).any(|(h, _)| h == wanted),
        }
    }
    pub fn accepts(&self, state: &State, hwnd: Hwnd, message: u32) -> bool {
        self.message(message) && self.window(state, hwnd)
    }
}

/// Does what macOS and other threads want from this one.
pub(super) fn handle_events() {
    answer_sent();
    loop {
        let Some((hwnd, event)) = own_queue(&mut state()).native.pop_front() else { return };
        match event {
            NativeEvent::Placed => moved_by_user(hwnd),
            NativeEvent::Active(true) => {
                if state().windows.get(&hwnd).is_some_and(|w| w.style & WS_DISABLED == 0) {
                    // Games that cover the screen minimize themselves when another program comes to the front.
                    // macOS does not minimize windows without a title bar, so it does not tell their return.
                    minimized_by_user(hwnd, false);
                    activate(hwnd, true)
                }
            }
            NativeEvent::Active(false) => deactivate(hwnd),
            NativeEvent::Minimized(on) => minimized_by_user(hwnd, on),
        }
        answer_sent();
    }
}

/// Finds the next message. Without `remove` it stays in the queue.
fn take(filter: Filter, remove: bool) -> Option<Msg> {
    loop {
        handle_events();
        let mut state = state();
        let thread = thread::current_id();
        let queue = own_queue(&mut state);
        let now = Msg { time: ticks() as u32, ..Msg::default() };

        let posted = std::mem::take(&mut queue.posted);
        let found = posted.iter().position(|m| filter.accepts(&state, m.hwnd, m.message));
        let queue = own_queue(&mut state);
        queue.posted = posted;
        if let Some(i) = found {
            let m = queue.posted[i];
            if remove {
                queue.posted.remove(i);
                (queue.last_time, queue.last_position) = (m.time, m.at);
                queue.typed = None;
            }
            return Some(m);
        }
        if let Some(code) = queue.quit {
            if remove {
                queue.quit = None;
            }
            return Some(Msg { message: WM_QUIT, w: code as usize, ..now });
        }
        match input::take(&mut state, filter, remove) {
            Taken::Message(m) => {
                let queue = own_queue(&mut state);
                if remove {
                    (queue.last_time, queue.last_position) = (m.time, m.at);
                }
                let moves_cursor = input::is_mouse(m.message) || pointer::is_pointer(m.message);
                let cursor_window = (remove && queue.capture == 0 && moves_cursor).then_some(m.hwnd);
                drop(state);
                if let Some(hwnd) = cursor_window {
                    input::update_cursor(hwnd, m.message);
                }
                return Some(m);
            }
            Taken::Again => continue,
            Taken::Nothing => {}
        }
        if filter.message(WM_PAINT) {
            if let Some(hwnd) = paint::next_to_paint(&state, thread, |h| filter.window(&state, h)) {
                return Some(Msg { hwnd, message: WM_PAINT, ..now });
            }
        }
        if filter.message(WM_TIMER) {
            let due = |t: &&mut Timer| t.due <= ticks() && (filter.hwnd == 0 || filter.hwnd == t.hwnd);
            if let Some(t) = own_queue(&mut state).timers.iter_mut().filter(due).min_by_key(|t| t.due) {
                let m = Msg { hwnd: t.hwnd, message: WM_TIMER, w: t.id, l: t.procedure as isize, ..now };
                if remove {
                    t.due = ticks() + t.period;
                }
                return Some(m);
            }
        }
        // Everything has been looked at, so only something new has to wake this thread.
        if filter.hwnd == 0 && filter.message(0) && filter.message(u32::MAX) {
            set_event(&own_queue(&mut state).event, false);
        }
        drop(state);
        present_all();
        return None;
    }
}
/// Waits until something arrives in the queue, one of the objects is ready, or a timer is due.
fn wait_with(mut list: Vec<Arc<Object>>, all: bool, ms: u32) -> u32 {
    let end = (ms != INFINITE).then(|| ticks() + u64::from(ms));
    let event = own_queue(&mut state()).event.clone();
    let index = list.len() as u32;
    list.push(event);
    loop {
        let timer = own_queue(&mut state()).timers.iter().map(|t| t.due).min();
        let now = ticks();
        if timer.is_some_and(|t| t <= now) {
            // Ready objects come first.
            return match sync::wait(list, all, 0) {
                WAIT_TIMEOUT => index,
                which => which,
            };
        }
        let until = [timer, end].into_iter().flatten().min();
        let left = until.map_or(INFINITE, |t| t.saturating_sub(now) as u32);
        let which = sync::wait(list.clone(), all, left);
        if which != WAIT_TIMEOUT || end.is_some_and(|e| ticks() >= e) {
            return which;
        }
    }
}

unsafe extern "win64" fn GetMessageA(out: *mut Msg, hwnd: Hwnd, first: u32, last: u32) -> Bool {
    let filter = Filter { hwnd, first, last };
    loop {
        if let Some(m) = take(filter, true) {
            *out = m;
            return (m.message != WM_QUIT) as Bool;
        }
        wait_with(Vec::new(), false, INFINITE);
    }
}
unsafe extern "win64" fn GetMessageW(out: *mut Msg, hwnd: Hwnd, first: u32, last: u32) -> Bool {
    GetMessageA(out, hwnd, first, last)
}
unsafe extern "win64" fn PeekMessageA(out: *mut Msg, hwnd: Hwnd, first: u32, last: u32, flags: u32) -> Bool {
    const PM_REMOVE: u32 = 1;
    let Some(m) = take(Filter { hwnd, first, last }, flags & PM_REMOVE != 0) else { return 0 };
    *out = m;
    1
}
unsafe extern "win64" fn PeekMessageW(out: *mut Msg, hwnd: Hwnd, first: u32, last: u32, flags: u32) -> Bool {
    PeekMessageA(out, hwnd, first, last, flags)
}
unsafe extern "win64" fn WaitMessage() -> Bool {
    present_all();
    wait_with(Vec::new(), false, INFINITE);
    1
}
unsafe extern "win64" fn MsgWaitForMultipleObjectsEx(
    n: u32, handles: *const Handle, ms: u32, _mask: u32, flags: u32,
) -> u32 {
    const MWMO_WAITALL: u32 = 1;
    const MWMO_INPUTAVAILABLE: u32 = 4;
    const ERROR_INVALID_HANDLE: u32 = 6;
    let list: Option<Vec<_>> = {
        let objects = objects();
        (0..n as usize).map(|i| objects.get(*handles.add(i))).collect()
    };
    let Some(list) = list else { return fail(ERROR_INVALID_HANDLE, u32::MAX) };
    present_all();
    if flags & MWMO_INPUTAVAILABLE != 0 && status() != 0 {
        return n;
    }
    wait_with(list, flags & MWMO_WAITALL != 0, ms)
}
unsafe extern "win64" fn MsgWaitForMultipleObjects(n: u32, handles: *const Handle, all: Bool, ms: u32, mask: u32) -> u32 {
    MsgWaitForMultipleObjectsEx(n, handles, ms, mask, (all != 0) as u32)
}

const QS_KEY: u32 = 1;
const QS_MOUSE: u32 = 6;
const QS_POSTMESSAGE: u32 = 8;
const QS_TIMER: u32 = 0x10;
const QS_PAINT: u32 = 0x20;
const QS_SENDMESSAGE: u32 = 0x40;
/// The kinds of messages that are waiting.
fn status() -> u32 {
    let mut state = state();
    let paint = paint::next_to_paint(&state, thread::current_id(), |_| true).is_some();
    let queue = own_queue(&mut state);
    let keys = queue.input.iter().any(|i| i.is_key());
    let mouse = queue.input.iter().any(|i| !i.is_key());
    let flag = |on: bool, flag: u32| if on { flag } else { 0 };
    flag(keys, QS_KEY)
        | flag(mouse, QS_MOUSE)
        | flag(!queue.posted.is_empty() || queue.quit.is_some(), QS_POSTMESSAGE)
        | flag(queue.timers.iter().any(|t| t.due <= ticks()), QS_TIMER)
        | flag(paint, QS_PAINT)
        | flag(!queue.sent.is_empty() || !queue.native.is_empty(), QS_SENDMESSAGE)
}
unsafe extern "win64" fn GetQueueStatus(mask: u32) -> u32 {
    let now = status() & mask;
    now << 16 | now
}
unsafe extern "win64" fn GetInputState() -> Bool {
    (status() & (QS_KEY | QS_MOUSE) != 0) as Bool
}
unsafe extern "win64" fn GetMessageTime() -> i32 {
    own_queue(&mut state()).last_time as i32
}
unsafe extern "win64" fn GetMessagePos() -> u32 {
    let (x, y) = own_queue(&mut state()).last_position;
    pack(x, y) as u32
}
unsafe extern "win64" fn GetMessageExtraInfo() -> isize {
    0
}
unsafe extern "win64" fn SetMessageExtraInfo(_new: isize) -> isize {
    0
}
unsafe extern "win64" fn TranslateMessage(m: *const Msg) -> Bool {
    input::translate(&*m) as Bool
}

// --- Timers ---

unsafe extern "win64" fn SetTimer(hwnd: Hwnd, id: usize, ms: u32, procedure: usize) -> usize {
    const USER_TIMER_MINIMUM: u32 = 10;
    const USER_TIMER_MAXIMUM: u32 = 0x7fff_ffff;
    let mut state = state();
    let thread = match hwnd {
        0 => thread::current_id(),
        _ => match state.get(hwnd) {
            Some(w) => w.thread,
            None => return 0,
        },
    };
    own_queue(&mut state);
    let Some(queue) = state.queues.get_mut(&thread) else { return 0 };
    let period = u64::from(ms.clamp(USER_TIMER_MINIMUM, USER_TIMER_MAXIMUM));
    let due = ticks() + period;
    if let Some(t) = queue.timers.iter_mut().find(|t| t.hwnd == hwnd && t.id == id) {
        (t.period, t.due, t.procedure) = (period, due, procedure);
    } else {
        // Without a window, the system chooses the number.
        let id = if hwnd == 0 {
            queue.timers_created += 1;
            0x7000 + queue.timers_created
        } else {
            id
        };
        queue.timers.push(Timer { hwnd, id, period, due, procedure });
        queue.signal();
        return if hwnd == 0 { id } else { id.max(1) };
    }
    queue.signal();
    id.max(1)
}
unsafe extern "win64" fn KillTimer(hwnd: Hwnd, id: usize) -> Bool {
    let mut state = state();
    let thread = state.windows.get(&hwnd).map_or(thread::current_id(), |w| w.thread);
    let Some(queue) = state.queues.get_mut(&thread) else { return 0 };
    let before = queue.timers.len();
    queue.timers.retain(|t| (t.hwnd, t.id) != (hwnd, id));
    (queue.timers.len() < before) as Bool
}

// --- Without an effect ---

unsafe extern "win64" fn IsDialogMessageA(_dialog: Hwnd, _m: *const Msg) -> Bool {
    0
}
unsafe extern "win64" fn IsDialogMessageW(_dialog: Hwnd, _m: *const Msg) -> Bool {
    0
}
unsafe extern "win64" fn TranslateAcceleratorA(_hwnd: Hwnd, _table: Handle, _m: *const Msg) -> i32 {
    0
}
unsafe extern "win64" fn TranslateAcceleratorW(_hwnd: Hwnd, _table: Handle, _m: *const Msg) -> i32 {
    0
}
unsafe extern "win64" fn WaitForInputIdle(_process: Handle, _ms: u32) -> u32 {
    0
}
unsafe extern "win64" fn AttachThreadInput(_from: u32, _to: u32, _attach: Bool) -> Bool {
    1
}

/// Calls a function of the program with the window in front, for `EnumDisplayMonitors` and others.
pub(super) fn callback(f: usize, a: usize, b: usize, c: usize, d: usize) -> bool {
    call_program(f, a, b, c, d) as i32 != 0
}
