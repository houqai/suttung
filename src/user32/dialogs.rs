//! Thread hooks (WH_CBT and friends) and dialog boxes created from binary templates.
use super::messages::{self, Msg};
use super::procedure::{self, call_program, send};
use super::*;
use crate::gdi32;
use crate::loader::{containing, program, resource, ResourceId};
use std::cell::RefCell;

const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_RESOURCE_NAME_NOT_FOUND: u32 = 1814;

const WH_CBT: i32 = 5;
const HCBT_CREATEWND: usize = 3;
const HCBT_DESTROYWND: usize = 4;

const DWLP_MSGRESULT: i32 = 0;
const DWLP_DLGPROC: i32 = 8;

const DS_SETFONT: u32 = 0x40;
const DS_CENTER: u32 = 0x0800;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_GROUP: u32 = 0x0002_0000;

const WM_CLOSE: u32 = 0x0010;
const WM_QUIT: u32 = 0x0012;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_SETFONT: u32 = 0x0030;
const WM_GETFONT: u32 = 0x0031;
const WM_GETDLGCODE: u32 = 0x0087;
const WM_KEYDOWN: u32 = 0x0100;
const WM_INITDIALOG: u32 = 0x0110;
const WM_COMMAND: u32 = 0x0111;
const BM_GETCHECK: u32 = 0x00f0;
const BM_SETCHECK: u32 = 0x00f1;
const BM_CLICK: u32 = 0x00f5;
const DM_GETDEFID: u32 = 0x0400;
const DM_SETDEFID: u32 = 0x0401;

pub const DIALOG_CLASS: u16 = 0x8002;

api! {
    SetWindowsHookExA SetWindowsHookExW UnhookWindowsHookEx CallNextHookEx
    CreateDialogParamA CreateDialogParamW CreateDialogIndirectParamA CreateDialogIndirectParamW
    DialogBoxParamA DialogBoxParamW DialogBoxIndirectParamA DialogBoxIndirectParamW EndDialog
    MapDialogRect SendDlgItemMessageA SendDlgItemMessageW
    GetDlgItemTextA GetDlgItemTextW SetDlgItemTextA SetDlgItemTextW
    CheckDlgButton CheckRadioButton IsDlgButtonChecked GetDlgItemInt SetDlgItemInt
    GetNextDlgTabItem GetNextDlgGroupItem ShowOwnedPopups GetLastActivePopup
    IsDialogMessageA IsDialogMessageW
    LoadBitmapA LoadBitmapW RealChildWindowFromPoint SetWindowContextHelpId GetWindowRgn DrawFrameControl
    SetScrollInfo GetScrollInfo SetScrollPos GetScrollPos SetScrollRange GetScrollRange ShowScrollBar EnableScrollBar
}

// --- Thread hooks ---

#[derive(Clone, std::marker::Copy)]
struct Hook {
    handle: Handle,
    kind: i32,
    thread: u32,
    procedure: usize,
}
static HOOKS: LazyLock<Mutex<(Vec<Hook>, usize)>> = LazyLock::new(|| Mutex::new((Vec::new(), 0x6000)));

thread_local! {
    static ACTIVE_HOOKS: RefCell<Vec<Vec<usize>>> = const { RefCell::new(Vec::new()) };
}

unsafe fn set_hook(kind: i32, procedure: usize, _module: usize, thread: u32) -> Handle {
    if procedure == 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    // Global hooks across processes do not exist here; thread hooks run on their thread.
    let thread = if thread == 0 {
        return fail(ERROR_NOT_SUPPORTED, 0);
    } else {
        thread
    };
    let mut table = HOOKS.lock().unwrap();
    table.1 += 1;
    let handle = table.1;
    table.0.insert(0, Hook { handle, kind, thread, procedure });
    handle
}
unsafe extern "win64" fn SetWindowsHookExA(kind: i32, procedure: usize, module: usize, thread: u32) -> Handle {
    set_hook(kind, procedure, module, thread)
}
unsafe extern "win64" fn SetWindowsHookExW(kind: i32, procedure: usize, module: usize, thread: u32) -> Handle {
    set_hook(kind, procedure, module, thread)
}
unsafe extern "win64" fn UnhookWindowsHookEx(handle: Handle) -> Bool {
    let mut table = HOOKS.lock().unwrap();
    let before = table.0.len();
    table.0.retain(|h| h.handle != handle);
    (table.0.len() < before) as Bool
}
unsafe extern "win64" fn CallNextHookEx(_hook: Handle, code: i32, w: usize, l: isize) -> isize {
    let next = ACTIVE_HOOKS.with_borrow_mut(|stack| stack.last_mut().and_then(|chain| chain.pop()));
    match next {
        Some(proc) => call_program(proc, code as usize, w, l as usize, 0),
        None => 0,
    }
}

fn call_hooks(kind: i32, code: usize, w: usize, l: isize) -> isize {
    let tid = thread::current_id();
    let mut procs: Vec<usize> = {
        let table = HOOKS.lock().unwrap();
        table.0.iter().filter(|h| h.kind == kind && h.thread == tid).map(|h| h.procedure).collect()
    };
    if procs.is_empty() {
        return 0;
    }
    // Reverse so popping yields them in installation order (newest first).
    procs.reverse();
    let first = procs.pop().unwrap();
    ACTIVE_HOOKS.with_borrow_mut(|stack| stack.push(procs));
    let result = call_program(first, code, w, l as usize, 0);
    ACTIVE_HOOKS.with_borrow_mut(|stack| {
        stack.pop();
    });
    result
}

#[repr(C)]
struct CbtCreateWnd {
    /// The address of a CREATESTRUCT.
    cs: usize,
    insert_after: Hwnd,
}
narrow::shape!(CbtCreateWnd { cs: usize, insert_after: Hwnd });
/// Calls WH_CBT hooks with HCBT_CREATEWND. Returns false if a hook cancels creation.
pub(super) unsafe fn cbt_create(hwnd: Hwnd, cs: &mut CreateStruct) -> bool {
    narrow::types::lend(cs, |cs| {
        let mut info = CbtCreateWnd { cs, insert_after: HWND_TOP };
        narrow::types::lend(&mut info, |l| call_hooks(WH_CBT, HCBT_CREATEWND, hwnd, l as isize)) == 0
    })
}
pub(super) fn cbt_destroy(hwnd: Hwnd) {
    let _ = call_hooks(WH_CBT, HCBT_DESTROYWND, hwnd, 0);
}

// --- Dialog state and templates ---

struct DialogState {
    ended: Option<isize>,
    font: Handle,
    owns_font: bool,
    def_id: u16,
    base_x: i32,
    base_y: i32,
}
static DIALOGS: LazyLock<Mutex<HashMap<Hwnd, DialogState>>> = LazyLock::new(Mutex::default);

struct Template {
    style: u32,
    ex_style: u32,
    x: i16,
    y: i16,
    cx: i16,
    cy: i16,
    class: TemplateName,
    title: Vec<u16>,
    font: Option<(i16, i16, bool, String)>,
    items: Vec<TemplateItem>,
}
enum TemplateName {
    Empty,
    Ordinal(u16),
    Text(Vec<u16>),
}
struct TemplateItem {
    style: u32,
    ex_style: u32,
    x: i16,
    y: i16,
    cx: i16,
    cy: i16,
    id: u32,
    class: TemplateName,
    title: TemplateName,
    extra: usize,
}

unsafe fn read_u16(p: &mut *const u8) -> u16 {
    let v = (*p as *const u16).read_unaligned();
    *p = p.add(2);
    v
}
unsafe fn read_u32(p: &mut *const u8) -> u32 {
    let v = (*p as *const u32).read_unaligned();
    *p = p.add(4);
    v
}
unsafe fn align4(p: &mut *const u8) {
    let addr = *p as usize;
    *p = ((addr + 3) & !3) as *const u8;
}
unsafe fn read_sz_or_ord(p: &mut *const u8) -> TemplateName {
    let first = read_u16(p);
    match first {
        0 => TemplateName::Empty,
        0xffff => TemplateName::Ordinal(read_u16(p)),
        _ => {
            let mut text = vec![first];
            loop {
                let c = read_u16(p);
                if c == 0 {
                    break;
                }
                text.push(c);
            }
            TemplateName::Text(text)
        }
    }
}
unsafe fn read_sz(p: &mut *const u8) -> Vec<u16> {
    let mut text = Vec::new();
    loop {
        let c = read_u16(p);
        if c == 0 {
            break;
        }
        text.push(c);
    }
    text
}

unsafe fn parse_template(mut p: *const u8) -> Option<Template> {
    if p.is_null() {
        return None;
    }
    let w0 = (p as *const u16).read_unaligned();
    let w1 = (p.add(2) as *const u16).read_unaligned();
    let is_ex = w0 == 1 && w1 == 0xffff;
    let (style, ex_style, count, x, y, cx, cy) = if is_ex {
        p = p.add(4);
        let _help_id = read_u32(&mut p);
        let ex_style = read_u32(&mut p);
        let style = read_u32(&mut p);
        let count = read_u16(&mut p);
        let x = read_u16(&mut p) as i16;
        let y = read_u16(&mut p) as i16;
        let cx = read_u16(&mut p) as i16;
        let cy = read_u16(&mut p) as i16;
        (style, ex_style, count, x, y, cx, cy)
    } else {
        let style = read_u32(&mut p);
        let ex_style = read_u32(&mut p);
        let count = read_u16(&mut p);
        let x = read_u16(&mut p) as i16;
        let y = read_u16(&mut p) as i16;
        let cx = read_u16(&mut p) as i16;
        let cy = read_u16(&mut p) as i16;
        (style, ex_style, count, x, y, cx, cy)
    };
    let _menu = read_sz_or_ord(&mut p);
    let class = read_sz_or_ord(&mut p);
    let title = read_sz(&mut p);
    let font = if style & DS_SETFONT != 0 {
        let pts = read_u16(&mut p) as i16;
        let (weight, italic) = if is_ex {
            let weight = read_u16(&mut p) as i16;
            let italic = *p != 0;
            p = p.add(2); // italic + charset
            (weight, italic)
        } else {
            (400, false)
        };
        let face = String::from_utf16_lossy(&read_sz(&mut p));
        Some((pts, weight, italic, face))
    } else {
        None
    };

    let mut items = Vec::with_capacity(count as usize);
    for _ in 0..count {
        align4(&mut p);
        let (item_style, item_ex, ix, iy, icx, icy, id) = if is_ex {
            let _help = read_u32(&mut p);
            let ex = read_u32(&mut p);
            let st = read_u32(&mut p);
            let ix = read_u16(&mut p) as i16;
            let iy = read_u16(&mut p) as i16;
            let icx = read_u16(&mut p) as i16;
            let icy = read_u16(&mut p) as i16;
            let id = read_u32(&mut p);
            (st, ex, ix, iy, icx, icy, id)
        } else {
            let st = read_u32(&mut p);
            let ex = read_u32(&mut p);
            let ix = read_u16(&mut p) as i16;
            let iy = read_u16(&mut p) as i16;
            let icx = read_u16(&mut p) as i16;
            let icy = read_u16(&mut p) as i16;
            let id = read_u16(&mut p) as u32;
            (st, ex, ix, iy, icx, icy, id)
        };
        let item_class = read_sz_or_ord(&mut p);
        let item_title = read_sz_or_ord(&mut p);
        let extra_len = read_u16(&mut p) as usize;
        let extra = if extra_len > 0 { p.sub(2) as usize } else { 0 };
        p = p.add(extra_len);
        items.push(TemplateItem {
            style: item_style, ex_style: item_ex, x: ix, y: iy, cx: icx, cy: icy, id,
            class: item_class, title: item_title, extra,
        });
    }
    Some(Template { style, ex_style, x, y, cx, cy, class, title, font, items })
}

fn dlu_to_px(v: i32, base: i32, div: i32) -> i32 {
    (v * base + div / 2) / div
}

fn measure_base_units(font: Handle) -> (i32, i32) {
    let dc = gdi32::screen_dc();
    let old = if font != 0 { gdi32::select_object(dc, font) } else { 0 };
    let sample: Vec<u16> = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz".encode_utf16().collect();
    let units = gdi32::text_size(dc, &sample).map_or((6, 13), |(w, h)| (((w / 26 + 1) / 2).max(5), h.max(12)));
    if old != 0 {
        gdi32::select_object(dc, old);
    }
    gdi32::delete_dc(dc);
    units
}

fn resource_data(module: usize, kind: u32, name: usize, unicode: bool) -> Option<*const u8> {
    let id = if name < 0x1_0000 {
        ResourceId::Number(name as u32)
    } else {
        ResourceId::Name(unsafe { string(name, unicode) })
    };
    let entry = resource(module, &ResourceId::Number(kind), &id)?;
    let library = if module == 0 { program() } else { containing(module)? };
    let rva = library.image.read::<u32>(entry - library.image.base).ok()? as usize;
    Some((library.image.base + rva) as *const u8)
}

unsafe fn create_dialog_indirect(
    instance: usize, template: *const u8, parent: Hwnd, dlgproc: usize, init_param: isize, force_visible: bool,
) -> Hwnd {
    let Some(t) = parse_template(template) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    let (font, owns_font) = match &t.font {
        Some((pts, weight, italic, face)) => {
            let height = -((*pts as i32).abs().max(6) * 96 / 72);
            (gdi32::create_font(height, *weight as i32, *italic, face), true)
        }
        None => (gdi32::stock_object(17), false), // DEFAULT_GUI_FONT
    };
    let (base_x, base_y) = measure_base_units(font);

    let is_child = t.style & WS_CHILD != 0;
    let client_w = dlu_to_px(t.cx as i32, base_x, 4);
    let client_h = dlu_to_px(t.cy as i32, base_y, 8);
    let caption_h = if has_caption(t.style) { cocoa::caption_height() } else { 0 };
    let total_w = client_w;
    let total_h = client_h + caption_h;

    let (x, y) = if !is_child && (t.style & DS_CENTER != 0 || (t.x == 0 && t.y == 0)) {
        let screen = cocoa::work_area();
        (screen.left + (screen.width() - total_w) / 2, screen.top + (screen.height() - total_h) / 2)
    } else {
        (dlu_to_px(t.x as i32, base_x, 4), dlu_to_px(t.y as i32, base_y, 8))
    };

    let want_visible = force_visible || t.style & WS_VISIBLE != 0;
    let mut style = t.style & !WS_VISIBLE;
    if !is_child && style & WS_POPUP == 0 {
        style |= WS_CAPTION;
    }

    let mut title_w = t.title.clone();
    title_w.push(0);
    let class_buf: Vec<u16>;
    let class_arg = match &t.class {
        TemplateName::Empty => DIALOG_CLASS as usize,
        TemplateName::Ordinal(o) => *o as usize,
        TemplateName::Text(s) => {
            class_buf = s.iter().copied().chain([0]).collect();
            class_buf.as_ptr() as usize
        }
    };

    let dlg = CreateWindowExW(
        t.ex_style, class_arg, title_w.as_ptr() as usize, style, x, y, total_w, total_h,
        parent, 0, instance, 0,
    );
    if dlg == 0 {
        if owns_font {
            gdi32::delete_object(font);
        }
        return 0;
    }
    SetWindowLongPtrW(dlg, DWLP_DLGPROC, dlgproc as isize);
    DIALOGS.lock().unwrap().insert(dlg, DialogState {
        ended: None, font, owns_font, def_id: 1, base_x, base_y,
    });
    if t.font.is_some() {
        send(dlg, WM_SETFONT, font, 0, true);
    }

    let mut first_tab: Hwnd = 0;
    let mut def_id: u16 = 1;
    for item in &t.items {
        let class_w: Vec<u16>;
        let item_class = match &item.class {
            TemplateName::Ordinal(0x80) => { class_w = "Button\0".encode_utf16().collect(); class_w.as_ptr() as usize }
            TemplateName::Ordinal(0x81) => { class_w = "Edit\0".encode_utf16().collect(); class_w.as_ptr() as usize }
            TemplateName::Ordinal(0x82) => { class_w = "Static\0".encode_utf16().collect(); class_w.as_ptr() as usize }
            TemplateName::Ordinal(0x83) => { class_w = "ListBox\0".encode_utf16().collect(); class_w.as_ptr() as usize }
            TemplateName::Ordinal(0x84) => { class_w = "ScrollBar\0".encode_utf16().collect(); class_w.as_ptr() as usize }
            TemplateName::Ordinal(0x85) => { class_w = "ComboBox\0".encode_utf16().collect(); class_w.as_ptr() as usize }
            TemplateName::Ordinal(o) => *o as usize,
            TemplateName::Text(s) => { class_w = s.iter().copied().chain([0]).collect(); class_w.as_ptr() as usize }
            TemplateName::Empty => { class_w = "Static\0".encode_utf16().collect(); class_w.as_ptr() as usize }
        };
        let text_w: Vec<u16> = match &item.title {
            TemplateName::Text(s) => s.iter().copied().chain([0]).collect(),
            TemplateName::Ordinal(o) => vec![0xffff, *o, 0],
            TemplateName::Empty => vec![0],
        };
        let item_text = text_w.as_ptr() as usize;
        let ix = dlu_to_px(item.x as i32, base_x, 4);
        let iy = dlu_to_px(item.y as i32, base_y, 8);
        let iw = dlu_to_px(item.cx as i32, base_x, 4);
        let ih = dlu_to_px(item.cy as i32, base_y, 8);
        let child = CreateWindowExW(
            item.ex_style, item_class, item_text, item.style | WS_CHILD,
            ix, iy, iw, ih, dlg, item.id as usize, instance, item.extra,
        );
        if child != 0 {
            send(child, WM_SETFONT, font, 0, true);
            if first_tab == 0 && item.style & WS_TABSTOP != 0 && item.style & WS_DISABLED == 0 {
                first_tab = child;
            }
            if matches!(item.class, TemplateName::Ordinal(0x80)) && item.style & 0xf == 1 {
                def_id = item.id as u16;
            }
        }
    }
    if let Some(d) = DIALOGS.lock().unwrap().get_mut(&dlg) {
        d.def_id = def_id;
    }

    if send(dlg, WM_INITDIALOG, first_tab, init_param, true) != 0 && first_tab != 0 {
        SetFocus(first_tab);
    }
    if !state().windows.contains_key(&dlg) {
        return 0;
    }
    if want_visible && !is_ended(dlg) {
        ShowWindow(dlg, 5); // SW_SHOW
    }
    dlg
}

fn is_ended(hwnd: Hwnd) -> bool {
    DIALOGS.lock().unwrap().get(&hwnd).is_some_and(|d| d.ended.is_some())
}

unsafe extern "win64" fn CreateDialogIndirectParamW(
    instance: usize, template: *const u8, parent: Hwnd, dlgproc: usize, init_param: isize,
) -> Hwnd {
    create_dialog_indirect(instance, template, parent, dlgproc, init_param, false)
}
unsafe extern "win64" fn CreateDialogIndirectParamA(
    instance: usize, template: *const u8, parent: Hwnd, dlgproc: usize, init_param: isize,
) -> Hwnd {
    create_dialog_indirect(instance, template, parent, dlgproc, init_param, false)
}
unsafe extern "win64" fn CreateDialogParamW(
    instance: usize, name: usize, parent: Hwnd, dlgproc: usize, init_param: isize,
) -> Hwnd {
    let Some(data) = resource_data(instance, 5, name, true) else { return fail(ERROR_RESOURCE_NAME_NOT_FOUND, 0) };
    create_dialog_indirect(instance, data, parent, dlgproc, init_param, false)
}
unsafe extern "win64" fn CreateDialogParamA(
    instance: usize, name: usize, parent: Hwnd, dlgproc: usize, init_param: isize,
) -> Hwnd {
    let Some(data) = resource_data(instance, 5, name, false) else { return fail(ERROR_RESOURCE_NAME_NOT_FOUND, 0) };
    create_dialog_indirect(instance, data, parent, dlgproc, init_param, false)
}

unsafe fn dialog_box_indirect(
    instance: usize, template: *const u8, owner: Hwnd, dlgproc: usize, init_param: isize,
) -> isize {
    let owner_was_enabled = owner != 0 && IsWindowEnabled(owner) != 0;
    if owner_was_enabled {
        EnableWindow(owner, 0);
    }
    let dlg = create_dialog_indirect(instance, template, owner, dlgproc, init_param, true);
    if dlg == 0 {
        if owner_was_enabled {
            EnableWindow(owner, 1);
        }
        return -1;
    }
    let mut msg = Msg::default();
    while state().windows.contains_key(&dlg) && !is_ended(dlg) {
        let got = messages::get_for_dialog(&mut msg);
        if got <= 0 {
            if got == 0 {
                messages::post(0, WM_QUIT, msg.w, msg.l);
            }
            break;
        }
        if IsDialogMessageW(dlg, &msg) == 0 {
            input::translate(&msg);
            procedure::dispatch(&msg, true);
        }
    }
    let result = DIALOGS.lock().unwrap().get(&dlg).and_then(|d| d.ended).unwrap_or(0);
    if owner_was_enabled && IsWindow(owner) != 0 {
        EnableWindow(owner, 1);
    }
    if IsWindow(dlg) != 0 {
        DestroyWindow(dlg);
    }
    result
}
unsafe extern "win64" fn DialogBoxIndirectParamW(
    instance: usize, template: *const u8, owner: Hwnd, dlgproc: usize, init_param: isize,
) -> isize {
    dialog_box_indirect(instance, template, owner, dlgproc, init_param)
}
unsafe extern "win64" fn DialogBoxIndirectParamA(
    instance: usize, template: *const u8, owner: Hwnd, dlgproc: usize, init_param: isize,
) -> isize {
    dialog_box_indirect(instance, template, owner, dlgproc, init_param)
}
unsafe extern "win64" fn DialogBoxParamW(
    instance: usize, name: usize, owner: Hwnd, dlgproc: usize, init_param: isize,
) -> isize {
    let Some(data) = resource_data(instance, 5, name, true) else { return fail(ERROR_RESOURCE_NAME_NOT_FOUND, -1) };
    dialog_box_indirect(instance, data, owner, dlgproc, init_param)
}
unsafe extern "win64" fn DialogBoxParamA(
    instance: usize, name: usize, owner: Hwnd, dlgproc: usize, init_param: isize,
) -> isize {
    let Some(data) = resource_data(instance, 5, name, false) else { return fail(ERROR_RESOURCE_NAME_NOT_FOUND, -1) };
    dialog_box_indirect(instance, data, owner, dlgproc, init_param)
}
unsafe extern "win64" fn EndDialog(dialog: Hwnd, result: isize) -> Bool {
    let mut dialogs = DIALOGS.lock().unwrap();
    if let Some(d) = dialogs.get_mut(&dialog) {
        d.ended = Some(result);
    } else if state().windows.contains_key(&dialog) {
        dialogs.insert(dialog, DialogState {
            ended: Some(result), font: 0, owns_font: false, def_id: 1, base_x: 8, base_y: 16,
        });
    } else {
        return fail(ERROR_INVALID_WINDOW_HANDLE, 0);
    }
    drop(dialogs);
    ShowWindow(dialog, 0); // SW_HIDE
    messages::post(dialog, 0, 0, 0); // wake the modal loop
    1
}

/// Default window procedure for dialog boxes (`#32770`).
pub(super) unsafe fn def_dlg_proc(hwnd: Hwnd, message: u32, w: usize, l: isize, unicode: bool) -> isize {
    let dlgproc = GetWindowLongPtrW(hwnd, DWLP_DLGPROC) as usize;
    if dlgproc != 0 {
        SetWindowLongPtrW(hwnd, DWLP_MSGRESULT, 0);
        let handled = call_program(dlgproc, hwnd, message as usize, w, l as usize);
        if handled != 0 {
            let direct = matches!(
                message,
                WM_INITDIALOG | 0x0132..=0x0138 | 0x0039 | 0x002e | 0x002f | 0x0037 | WM_GETDLGCODE
            );
            return if direct { handled } else { GetWindowLongPtrW(hwnd, DWLP_MSGRESULT) as isize };
        }
    }
    match message {
        WM_CLOSE => {
            send(hwnd, WM_COMMAND, 2, 0, true); // IDCANCEL
            0
        }
        WM_ERASEBKGND => {
            let mut r = Rect::default();
            if GetClientRect(hwnd, &mut r) != 0 {
                gdi32::fill_rect(w, r, gdi32::system_color_brush(15)); // COLOR_3DFACE
            }
            1
        }
        WM_SETFONT => {
            if let Some(d) = DIALOGS.lock().unwrap().get_mut(&hwnd) {
                d.font = w;
            }
            0
        }
        WM_GETFONT => DIALOGS.lock().unwrap().get(&hwnd).map_or(0, |d| d.font as isize),
        DM_GETDEFID => {
            let id = DIALOGS.lock().unwrap().get(&hwnd).map_or(1, |d| d.def_id);
            (0x534b_0000u32 | id as u32) as isize
        }
        DM_SETDEFID => {
            if let Some(d) = DIALOGS.lock().unwrap().get_mut(&hwnd) {
                d.def_id = w as u16;
            }
            1
        }
        WM_NCDESTROY => {
            if let Some(d) = DIALOGS.lock().unwrap().remove(&hwnd) {
                if d.owns_font && d.font != 0 {
                    gdi32::delete_object(d.font);
                }
            }
            procedure::default(hwnd, message, w, l, unicode)
        }
        _ => procedure::default(hwnd, message, w, l, unicode),
    }
}

// --- Dialog helpers ---

unsafe extern "win64" fn MapDialogRect(dialog: Hwnd, rect: *mut Rect) -> Bool {
    if rect.is_null() || !state().windows.contains_key(&dialog) {
        return fail(ERROR_INVALID_WINDOW_HANDLE, 0);
    }
    let (bx, by) = DIALOGS.lock().unwrap().get(&dialog).map_or((8, 16), |d| (d.base_x, d.base_y));
    let r = &mut *rect;
    r.left = dlu_to_px(r.left, bx, 4);
    r.right = dlu_to_px(r.right, bx, 4);
    r.top = dlu_to_px(r.top, by, 8);
    r.bottom = dlu_to_px(r.bottom, by, 8);
    1
}
unsafe extern "win64" fn SendDlgItemMessageA(dialog: Hwnd, id: i32, message: u32, w: usize, l: isize) -> isize {
    let item = GetDlgItem(dialog, id);
    if item == 0 { 0 } else { send(item, message, w, l, false) }
}
unsafe extern "win64" fn SendDlgItemMessageW(dialog: Hwnd, id: i32, message: u32, w: usize, l: isize) -> isize {
    let item = GetDlgItem(dialog, id);
    if item == 0 { 0 } else { send(item, message, w, l, true) }
}
unsafe extern "win64" fn SetDlgItemTextA(dialog: Hwnd, id: i32, text: usize) -> Bool {
    let item = GetDlgItem(dialog, id);
    if item == 0 { 0 } else { send(item, WM_SETTEXT, 0, text as isize, false) as Bool }
}
unsafe extern "win64" fn SetDlgItemTextW(dialog: Hwnd, id: i32, text: usize) -> Bool {
    let item = GetDlgItem(dialog, id);
    if item == 0 { 0 } else { send(item, WM_SETTEXT, 0, text as isize, true) as Bool }
}
unsafe extern "win64" fn GetDlgItemTextA(dialog: Hwnd, id: i32, out: *mut u8, max: i32) -> u32 {
    let item = GetDlgItem(dialog, id);
    if item == 0 {
        if !out.is_null() && max > 0 {
            *out = 0;
        }
        return 0;
    }
    send(item, WM_GETTEXT, max.max(0) as usize, out as isize, false) as u32
}
unsafe extern "win64" fn GetDlgItemTextW(dialog: Hwnd, id: i32, out: *mut u16, max: i32) -> u32 {
    let item = GetDlgItem(dialog, id);
    if item == 0 {
        if !out.is_null() && max > 0 {
            *out = 0;
        }
        return 0;
    }
    send(item, WM_GETTEXT, max.max(0) as usize, out as isize, true) as u32
}
unsafe extern "win64" fn CheckDlgButton(dialog: Hwnd, id: i32, check: u32) -> Bool {
    let item = GetDlgItem(dialog, id);
    if item == 0 {
        return 0;
    }
    send(item, BM_SETCHECK, check as usize, 0, true);
    1
}
unsafe extern "win64" fn CheckRadioButton(dialog: Hwnd, first: i32, last: i32, check: i32) -> Bool {
    let children: Vec<(Hwnd, i32)> = {
        let state = state();
        let Some(w) = state.get(dialog) else { return 0 };
        w.children.iter().filter_map(|&h| Some((h, state.windows.get(&h)?.id as i32))).collect()
    };
    for (h, id) in children {
        if id >= first && id <= last {
            send(h, BM_SETCHECK, usize::from(id == check), 0, true);
        }
    }
    1
}
unsafe extern "win64" fn IsDlgButtonChecked(dialog: Hwnd, id: i32) -> u32 {
    let item = GetDlgItem(dialog, id);
    if item == 0 { 0 } else { send(item, BM_GETCHECK, 0, 0, true) as u32 }
}
unsafe extern "win64" fn SetDlgItemInt(dialog: Hwnd, id: i32, value: u32, signed: Bool) -> Bool {
    let text = if signed != 0 { (value as i32).to_string() } else { value.to_string() };
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    SetDlgItemTextW(dialog, id, wide.as_ptr() as usize)
}
unsafe extern "win64" fn GetDlgItemInt(dialog: Hwnd, id: i32, translated: *mut Bool, signed: Bool) -> u32 {
    let mut buf = [0u16; 64];
    let len = GetDlgItemTextW(dialog, id, buf.as_mut_ptr(), 64) as usize;
    let s = String::from_utf16_lossy(&buf[..len]);
    let trimmed = s.trim();
    let parsed = if signed != 0 { trimmed.parse::<i32>().ok().map(|v| v as u32) } else { trimmed.parse::<u32>().ok() };
    if !translated.is_null() {
        *translated = parsed.is_some() as Bool;
    }
    parsed.unwrap_or(0)
}

fn tab_stops(dialog: Hwnd) -> Vec<Hwnd> {
    let state = state();
    state.tree(dialog).into_iter().skip(1).filter(|h| {
        state.windows.get(h).is_some_and(|w| w.is_visible() && w.style & WS_DISABLED == 0 && w.style & WS_TABSTOP != 0)
    }).collect()
}
unsafe extern "win64" fn GetNextDlgTabItem(dialog: Hwnd, control: Hwnd, previous: Bool) -> Hwnd {
    let list = tab_stops(dialog);
    if list.is_empty() {
        return 0;
    }
    let Some(pos) = list.iter().position(|&h| h == control) else {
        return if previous != 0 { *list.last().unwrap() } else { list[0] };
    };
    if previous != 0 {
        list[(pos + list.len() - 1) % list.len()]
    } else {
        list[(pos + 1) % list.len()]
    }
}
unsafe extern "win64" fn GetNextDlgGroupItem(dialog: Hwnd, control: Hwnd, previous: Bool) -> Hwnd {
    let children: Vec<(Hwnd, u32)> = {
        let state = state();
        let Some(w) = state.get(dialog) else { return 0 };
        w.children.iter().filter_map(|&h| {
            let cw = state.windows.get(&h)?;
            (cw.is_visible() && cw.style & WS_DISABLED == 0).then_some((h, cw.style))
        }).collect()
    };
    if children.is_empty() {
        return 0;
    }
    let Some(pos) = children.iter().position(|(h, _)| *h == control) else { return children[0].0 };
    let start = (0..=pos).rev().find(|&i| children[i].1 & WS_GROUP != 0).unwrap_or(0);
    let end = (pos + 1..children.len()).find(|&i| children[i].1 & WS_GROUP != 0).unwrap_or(children.len());
    let group = &children[start..end];
    let local = pos - start;
    if previous != 0 {
        group[(local + group.len() - 1) % group.len()].0
    } else {
        group[(local + 1) % group.len()].0
    }
}

unsafe extern "win64" fn ShowOwnedPopups(owner: Hwnd, show_flag: Bool) -> Bool {
    let popups: Vec<Hwnd> = state().windows.iter()
        .filter(|(_, w)| w.owner == owner && w.style & WS_POPUP != 0)
        .map(|(h, _)| *h)
        .collect();
    for h in popups {
        ShowWindow(h, if show_flag != 0 { 5 } else { 0 });
    }
    1
}
unsafe extern "win64" fn GetLastActivePopup(owner: Hwnd) -> Hwnd {
    let state = state();
    state.order.iter().copied()
        .find(|h| state.windows.get(h).is_some_and(|w| w.owner == owner && w.is_visible()))
        .unwrap_or(owner)
}

unsafe fn is_dialog_message(dialog: Hwnd, m: *const Msg, unicode: bool) -> Bool {
    if m.is_null() || !state().windows.contains_key(&dialog) {
        return 0;
    }
    let msg = *m;
    if msg.hwnd != dialog && IsChild(dialog, msg.hwnd) == 0 {
        return 0;
    }
    if msg.message == WM_KEYDOWN {
        const VK_TAB: usize = 0x09;
        const VK_RETURN: usize = 0x0d;
        const VK_ESCAPE: usize = 0x1b;
        match msg.w {
            VK_TAB => {
                let shift = input::is_key_down(0x10);
                let next = GetNextDlgTabItem(dialog, msg.hwnd, shift as Bool);
                if next != 0 {
                    SetFocus(next);
                }
                return 1;
            }
            VK_RETURN => {
                let def = send(dialog, DM_GETDEFID, 0, 0, true) as u32;
                let id = if def >> 16 == 0x534b { (def & 0xffff) as i32 } else { 1 };
                let btn = GetDlgItem(dialog, id);
                if btn != 0 {
                    send(btn, BM_CLICK, 0, 0, true);
                } else {
                    send(dialog, WM_COMMAND, id as usize, 0, true);
                }
                return 1;
            }
            VK_ESCAPE => {
                send(dialog, WM_COMMAND, 2, 0, true); // IDCANCEL
                return 1;
            }
            _ => {}
        }
    }
    input::translate(&msg);
    procedure::dispatch(&msg, unicode);
    1
}
unsafe extern "win64" fn IsDialogMessageA(dialog: Hwnd, m: *const Msg) -> Bool {
    is_dialog_message(dialog, m, false)
}
unsafe extern "win64" fn IsDialogMessageW(dialog: Hwnd, m: *const Msg) -> Bool {
    is_dialog_message(dialog, m, true)
}

// --- Resources and misc UI helpers ---

pub(super) unsafe fn load_bitmap(module: usize, name: usize, unicode: bool) -> Handle {
    const RT_BITMAP: u32 = 2;
    let Some(data) = resource_data(module, RT_BITMAP, name, unicode) else {
        return fail(ERROR_RESOURCE_NAME_NOT_FOUND, 0);
    };
    gdi32::bitmap_from_dib(data)
}
unsafe extern "win64" fn LoadBitmapA(module: usize, name: usize) -> Handle {
    load_bitmap(module, name, false)
}
unsafe extern "win64" fn LoadBitmapW(module: usize, name: usize) -> Handle {
    load_bitmap(module, name, true)
}
unsafe extern "win64" fn RealChildWindowFromPoint(hwnd: Hwnd, p: u64) -> Hwnd {
    ChildWindowFromPoint(hwnd, p)
}
unsafe extern "win64" fn SetWindowContextHelpId(_hwnd: Hwnd, _id: u32) -> Bool {
    1
}
unsafe extern "win64" fn GetWindowRgn(_hwnd: Hwnd, _rgn: Handle) -> i32 {
    0 // ERROR: no custom window region
}
unsafe extern "win64" fn DrawFrameControl(dc: Handle, r: *mut Rect, _kind: u32, state_flags: u32) -> Bool {
    if r.is_null() {
        return 0;
    }
    let edge = if state_flags & 0x0200 != 0 { 2 } else { 1 }; // DFCS_PUSHED -> sunken
    paint::draw_edge(dc, &mut *r, edge, 0x080f)
}

// --- Scroll bars (basic state stored per window) ---

#[derive(Clone, std::marker::Copy, Default)]
struct ScrollData {
    min: i32,
    max: i32,
    page: u32,
    pos: i32,
}
static SCROLLS: LazyLock<Mutex<HashMap<(Hwnd, i32), ScrollData>>> = LazyLock::new(Mutex::default);

#[repr(C)]
struct ScrollInfo {
    size: u32,
    mask: u32,
    min: i32,
    max: i32,
    page: u32,
    pos: i32,
    track_pos: i32,
}
narrow::same!(ScrollInfo);
unsafe extern "win64" fn SetScrollInfo(hwnd: Hwnd, bar: i32, info: *const ScrollInfo, _redraw: Bool) -> i32 {
    if info.is_null() {
        return 0;
    }
    let info = &*info;
    let mut table = SCROLLS.lock().unwrap();
    let entry = table.entry((hwnd, bar)).or_default();
    if info.mask & 1 != 0 {
        entry.min = info.min;
        entry.max = info.max;
    }
    if info.mask & 2 != 0 {
        entry.page = info.page;
    }
    if info.mask & 4 != 0 {
        entry.pos = info.pos.clamp(entry.min, entry.max.max(entry.min));
    }
    entry.pos
}
unsafe extern "win64" fn GetScrollInfo(hwnd: Hwnd, bar: i32, info: *mut ScrollInfo) -> Bool {
    if info.is_null() {
        return 0;
    }
    let entry = SCROLLS.lock().unwrap().get(&(hwnd, bar)).copied().unwrap_or_default();
    let info = &mut *info;
    if info.mask & 1 != 0 {
        info.min = entry.min;
        info.max = entry.max;
    }
    if info.mask & 2 != 0 {
        info.page = entry.page;
    }
    if info.mask & 4 != 0 {
        info.pos = entry.pos;
    }
    if info.mask & 16 != 0 {
        info.track_pos = entry.pos;
    }
    1
}
unsafe extern "win64" fn SetScrollPos(hwnd: Hwnd, bar: i32, pos: i32, _redraw: Bool) -> i32 {
    let mut table = SCROLLS.lock().unwrap();
    let entry = table.entry((hwnd, bar)).or_default();
    let old = entry.pos;
    entry.pos = pos;
    old
}
unsafe extern "win64" fn GetScrollPos(hwnd: Hwnd, bar: i32) -> i32 {
    SCROLLS.lock().unwrap().get(&(hwnd, bar)).map_or(0, |e| e.pos)
}
unsafe extern "win64" fn SetScrollRange(hwnd: Hwnd, bar: i32, min: i32, max: i32, _redraw: Bool) -> Bool {
    let mut table = SCROLLS.lock().unwrap();
    let entry = table.entry((hwnd, bar)).or_default();
    entry.min = min;
    entry.max = max;
    1
}
unsafe extern "win64" fn GetScrollRange(hwnd: Hwnd, bar: i32, min: *mut i32, max: *mut i32) -> Bool {
    let entry = SCROLLS.lock().unwrap().get(&(hwnd, bar)).copied().unwrap_or_default();
    if !min.is_null() {
        *min = entry.min;
    }
    if !max.is_null() {
        *max = entry.max;
    }
    1
}
unsafe extern "win64" fn ShowScrollBar(_hwnd: Hwnd, _bar: i32, _show: Bool) -> Bool {
    1
}
unsafe extern "win64" fn EnableScrollBar(_hwnd: Hwnd, _bar: u32, _arrows: u32) -> Bool {
    1
}
