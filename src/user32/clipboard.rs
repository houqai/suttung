//! The clipboard. Texts are shared with macOS, all other formats stay in this process.
use super::Hwnd;
use crate::cocoa;
use crate::kernel32::system::{GlobalAlloc, GlobalFree, GlobalSize};
use crate::kernel32::{fail, Bool};
use crate::modules::{api, Handle};
use crate::thread;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::Mutex;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_NOT_FOUND: u32 = 1168;
const ERROR_CLIPBOARD_NOT_OPEN: u32 = 1418;

const CF_TEXT: u32 = 1;
const CF_OEMTEXT: u32 = 7;
const CF_UNICODETEXT: u32 = 13;

api! {
    OpenClipboard CloseClipboard EmptyClipboard SetClipboardData GetClipboardData IsClipboardFormatAvailable
    CountClipboardFormats EnumClipboardFormats GetClipboardSequenceNumber GetClipboardOwner GetOpenClipboardWindow
}

#[derive(Default)]
struct Clipboard {
    /// The thread that has it open, and its window.
    user: Option<(u32, Hwnd)>,
    owner: Hwnd,
    /// Memory from GlobalAlloc, which belongs to the clipboard.
    items: BTreeMap<u32, Handle>,
    /// What `cocoa::clipboard_count` was when `items` were up to date.
    seen: isize,
}
static CLIPBOARD: Mutex<Option<Clipboard>> = Mutex::new(None);

/// Runs `f` with the clipboard, after taking over a new text from macOS.
fn with<R>(f: impl FnOnce(&mut Clipboard) -> R) -> R {
    let mut clipboard = CLIPBOARD.lock().unwrap();
    let clipboard = clipboard.get_or_insert_with(|| Clipboard { seen: -1, ..Default::default() });
    let count = cocoa::clipboard_count();
    if clipboard.seen != count {
        clipboard.clear();
        clipboard.owner = 0;
        if let Some(text) = cocoa::clipboard_text() {
            let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
            clipboard.items.insert(CF_UNICODETEXT, memory(&text.encode_utf16().chain([0]).collect::<Vec<_>>()));
        }
        clipboard.seen = count;
    }
    f(clipboard)
}
/// Runs `f` only if this thread has opened the clipboard.
fn with_open<R>(failure: R, f: impl FnOnce(&mut Clipboard) -> R) -> R {
    with(|c| match c.user {
        Some((thread, _)) if thread == thread::current_id() => f(c),
        _ => fail(ERROR_CLIPBOARD_NOT_OPEN, failure),
    })
}
fn memory<T: Copy>(data: &[T]) -> Handle {
    unsafe {
        let p = GlobalAlloc(0, size_of_val(data)) as *mut T;
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        p as Handle
    }
}
/// The units up to the NUL. Does not trust that there is one.
unsafe fn units<T: Copy + Default + PartialEq>(h: Handle) -> Vec<T> {
    let all = std::slice::from_raw_parts(h as *const T, GlobalSize(h as *mut c_void) / size_of::<T>());
    all.iter().copied().take_while(|c| *c != T::default()).collect()
}

impl Clipboard {
    fn clear(&mut self) {
        for (_, h) in std::mem::take(&mut self.items) {
            unsafe { GlobalFree(h as *mut c_void) };
        }
    }
    /// Each kind of text can be made from the others.
    fn find(&mut self, format: u32) -> Option<Handle> {
        if let Some(h) = self.items.get(&format) {
            return Some(*h);
        }
        let text = self.text()?;
        let made = match format {
            CF_UNICODETEXT => memory(&text.encode_utf16().chain([0]).collect::<Vec<_>>()),
            CF_TEXT | CF_OEMTEXT => memory(&[text.as_bytes(), &[0]].concat()),
            _ => return None,
        };
        self.items.insert(format, made);
        Some(made)
    }
    fn text(&self) -> Option<String> {
        if let Some(h) = self.items.get(&CF_UNICODETEXT) {
            return Some(String::from_utf16_lossy(&unsafe { units::<u16>(*h) }));
        }
        let h = self.items.get(&CF_TEXT).or_else(|| self.items.get(&CF_OEMTEXT))?;
        Some(String::from_utf8_lossy(&unsafe { units::<u8>(*h) }).into_owned())
    }
    fn formats(&self) -> Vec<u32> {
        let mut formats: Vec<u32> = self.items.keys().copied().collect();
        if self.text().is_some() {
            formats.extend([CF_UNICODETEXT, CF_TEXT, CF_OEMTEXT]);
        }
        formats.sort();
        formats.dedup();
        formats
    }
}

unsafe extern "win64" fn OpenClipboard(hwnd: Hwnd) -> Bool {
    with(|c| match c.user {
        Some(user) if user != (thread::current_id(), hwnd) => fail(ERROR_ACCESS_DENIED, 0),
        _ => {
            c.user = Some((thread::current_id(), hwnd));
            1
        }
    })
}
unsafe extern "win64" fn CloseClipboard() -> Bool {
    with_open(0, |c| {
        c.user = None;
        1
    })
}
unsafe extern "win64" fn EmptyClipboard() -> Bool {
    with_open(0, |c| {
        c.clear();
        c.owner = c.user.map_or(0, |u| u.1);
        c.seen = cocoa::set_clipboard_text(None);
        1
    })
}
/// The memory belongs to the clipboard from now on.
unsafe extern "win64" fn SetClipboardData(format: u32, data: Handle) -> Handle {
    with_open(0, |c| {
        if data == 0 {
            return 0; // data on demand is not supported
        }
        let is_text = |f: u32| matches!(f, CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT);
        // The other kinds of text were made from the old one.
        let old: Vec<u32> = c.items.keys().copied().filter(|f| *f == format || is_text(*f) && is_text(format)).collect();
        for f in old {
            if let Some(h) = c.items.remove(&f).filter(|h| *h != data) {
                GlobalFree(h as *mut c_void);
            }
        }
        c.items.insert(format, data);
        if is_text(format) {
            c.seen = cocoa::set_clipboard_text(c.text().map(|t| t.replace("\r\n", "\n")));
        }
        data
    })
}
unsafe extern "win64" fn GetClipboardData(format: u32) -> Handle {
    with_open(0, |c| c.find(format).unwrap_or_else(|| fail(ERROR_NOT_FOUND, 0)))
}
unsafe extern "win64" fn IsClipboardFormatAvailable(format: u32) -> Bool {
    with(|c| c.formats().contains(&format)) as Bool
}
unsafe extern "win64" fn CountClipboardFormats() -> i32 {
    with(|c| c.formats().len() as i32)
}
/// Returns the format after `format`, or 0 at the end.
unsafe extern "win64" fn EnumClipboardFormats(format: u32) -> u32 {
    with_open(0, |c| fail(0, c.formats().into_iter().find(|f| *f > format).unwrap_or(0)))
}
unsafe extern "win64" fn GetClipboardSequenceNumber() -> u32 {
    cocoa::clipboard_count() as u32
}
unsafe extern "win64" fn GetClipboardOwner() -> Hwnd {
    with(|c| c.owner)
}
unsafe extern "win64" fn GetOpenClipboardWindow() -> Hwnd {
    with(|c| c.user.map_or(0, |u| u.1))
}
