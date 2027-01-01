//! Built-in Win32 control classes: Button, Static, Edit, ListBox, ComboBox, ScrollBar, SysTabControl32, RichEdit.
use narrow::types::{lend, read, write};
use super::dialogs::DIALOG_CLASS;
use super::procedure::{self, call_program, send};
use super::*;
use crate::gdi32;

const WM_PAINT: u32 = 0x000f;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_SETFONT: u32 = 0x0030;
const WM_GETFONT: u32 = 0x0031;
const WM_DRAWITEM: u32 = 0x002b;
const WM_MEASUREITEM: u32 = 0x002c;
const WM_NOTIFY: u32 = 0x004e;
const WM_KEYDOWN: u32 = 0x0100;
const WM_CHAR: u32 = 0x0102;
const WM_COMMAND: u32 = 0x0111;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_MOUSEWHEEL: u32 = 0x020a;

const COLOR_WINDOW: i32 = 5;
const COLOR_WINDOWTEXT: i32 = 8;
const COLOR_HIGHLIGHT: i32 = 13;
const COLOR_HIGHLIGHTTEXT: i32 = 14;
const COLOR_3DFACE: i32 = 15;
const COLOR_3DSHADOW: i32 = 16;
const COLOR_GRAYTEXT: i32 = 17;
const COLOR_BTNTEXT: i32 = 18;

const DT_LEFT: u32 = 0;
const DT_CENTER: u32 = 1;
const DT_RIGHT: u32 = 2;
const DT_VCENTER: u32 = 4;
const DT_WORDBREAK: u32 = 0x10;
const DT_SINGLELINE: u32 = 0x20;
const DT_END_ELLIPSIS: u32 = 0x8000;

struct Control {
    font: Handle,
    checked: usize,
    pressed: bool,
    image: Handle,
    items: Vec<(Vec<u16>, usize)>,
    selected: isize,
    top_index: usize,
    item_height: i32,
    drop_height: i32,
    popup: Hwnd,
    owner_combo: Hwnd,
    hover: isize,
    tabs: Vec<(Vec<u16>, isize)>,
    sel_start: usize,
    sel_end: usize,
    read_only: bool,
}
impl Default for Control {
    fn default() -> Control {
        Control {
            font: 0, checked: 0, pressed: false, image: 0, items: Vec::new(), selected: -1,
            top_index: 0, item_height: 18, drop_height: 140, popup: 0, owner_combo: 0, hover: -1,
            tabs: Vec::new(), sel_start: 0, sel_end: 0, read_only: false,
        }
    }
}
static CONTROLS: LazyLock<Mutex<HashMap<Hwnd, Control>>> = LazyLock::new(Mutex::default);

/// Registers the built-in system classes in `state` before any program window is created.
pub(super) fn register_builtins(state: &mut State) {
    let mut add = |atom: u16, name: &str, procedure: usize, unicode: bool, extra: usize, brush: usize| {
        state.classes.insert(atom, Class {
            name: name.into(),
            procedure,
            unicode,
            style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            instance: 0,
            icon: 0,
            small_icon: 0,
            cursor: input::load_cursor(32512), // IDC_ARROW
            brush,
            menu: 0,
            extra: Vec::new(),
            window_extra: extra,
        });
    };
    let face = (COLOR_3DFACE + 1) as usize;
    let win = (COLOR_WINDOW + 1) as usize;
    add(DIALOG_CLASS, "#32770", procedure::def_dlg_proc_w_addr(), true, 48, face);
    add(0x8010, "Button", narrow::address!(button_proc), true, 8, face);
    add(0x8011, "Edit", narrow::address!(edit_proc), true, 8, win);
    add(0x8012, "Static", narrow::address!(static_proc), true, 8, face);
    add(0x8013, "ListBox", narrow::address!(listbox_proc), true, 8, win);
    add(0x8014, "ScrollBar", narrow::address!(scrollbar_proc), true, 8, face);
    add(0x8015, "ComboBox", narrow::address!(combobox_proc), true, 8, win);
    add(0x8016, "ComboLBox", narrow::address!(combo_popup_proc), true, 8, win);
    add(0x8017, "SysTabControl32", narrow::address!(tab_proc), true, 8, face);
    add(0x8018, "RichEdit20A", narrow::address!(richedit_a_proc), false, 8, win);
    add(0x8019, "RichEdit20W", narrow::address!(edit_proc), true, 8, win);
    add(0x801a, "RICHEDIT50W", narrow::address!(edit_proc), true, 8, win);
    for (i, name) in [
        "SysListView32", "SysTreeView32", "SysHeader32", "SysLink", "msctls_progress32", "msctls_trackbar32",
        "msctls_updown32", "msctls_statusbar32", "ToolbarWindow32", "ReBarWindow32", "tooltips_class32",
        "ComboBoxEx32", "SysDateTimePick32", "SysMonthCal32", "SysIPAddress32", "SysAnimate32",
    ].into_iter().enumerate() {
        add(0x8020 + i as u16, name, narrow::address!(static_proc), true, 8, face);
    }
}

fn repaint(hwnd: Hwnd) {
    let mut state = state();
    paint::invalidate(&mut state, hwnd, None, true, false);
}

fn notify_command(hwnd: Hwnd, code: u16) {
    let (parent, id) = {
        let state = state();
        let Some(w) = state.windows.get(&hwnd) else { return };
        (w.parent, w.id & 0xffff)
    };
    if parent != 0 {
        send(parent, WM_COMMAND, id | (code as usize) << 16, hwnd as isize, true);
    }
}

#[repr(C)]
struct NmHdr {
    from: Hwnd,
    id: usize,
    code: u32,
}
narrow::shape!(NmHdr { from: Hwnd, id: usize, code: u32 });
fn notify_wm(hwnd: Hwnd, code: u32) -> isize {
    let (parent, id) = {
        let state = state();
        let Some(w) = state.windows.get(&hwnd) else { return 0 };
        (w.parent, w.id)
    };
    if parent == 0 {
        return 0;
    }
    let mut hdr = NmHdr { from: hwnd, id, code };
    lend(&mut hdr, |l| send(parent, WM_NOTIFY, id, l as isize, true))
}

#[repr(C)]
struct DrawItemStruct {
    ctl_type: u32,
    ctl_id: u32,
    item_id: u32,
    item_action: u32,
    item_state: u32,
    hwnd_item: Hwnd,
    dc: Handle,
    rect: Rect,
    item_data: usize,
}
narrow::shape!(DrawItemStruct { ctl_type: u32, ctl_id: u32, item_id: u32, item_action: u32, item_state: u32, hwnd_item: Hwnd, dc: Handle,
    rect: Rect, item_data: usize });
#[repr(C)]
struct MeasureItemStruct {
    ctl_type: u32,
    ctl_id: u32,
    item_id: u32,
    item_width: u32,
    item_height: u32,
    item_data: usize,
}
narrow::shape!(MeasureItemStruct { ctl_type: u32, ctl_id: u32, item_id: u32, item_width: u32, item_height: u32, item_data: usize });

fn window_info(hwnd: Hwnd) -> Option<(u32, Vec<u16>, Rect, Hwnd, usize)> {
    let state = state();
    let w = state.windows.get(&hwnd)?;
    let c = w.client();
    Some((w.style, w.text.clone(), Rect::new(0, 0, c.width(), c.height()), w.parent, w.id))
}

fn setup_dc_font(hwnd: Hwnd, dc: Handle) -> Handle {
    let font = CONTROLS.lock().unwrap().get(&hwnd).map_or(0, |c| c.font);
    let font = if font != 0 { font } else { gdi32::stock_object(17) }; // DEFAULT_GUI_FONT
    gdi32::select_object(dc, font)
}

fn common_message(hwnd: Hwnd, message: u32, w: usize, l: isize) -> Option<isize> {
    match message {
        WM_SETFONT => {
            CONTROLS.lock().unwrap().entry(hwnd).or_default().font = w;
            if l & 1 != 0 {
                repaint(hwnd);
            }
            Some(0)
        }
        WM_GETFONT => Some(CONTROLS.lock().unwrap().get(&hwnd).map_or(0, |c| c.font as isize)),
        WM_NCDESTROY => {
            CONTROLS.lock().unwrap().remove(&hwnd);
            None
        }
        _ => None,
    }
}

unsafe fn read_msg_string(l: isize, unicode: bool) -> Vec<u16> {
    if l == 0 {
        return Vec::new();
    }
    if unicode {
        str_w(l as *const u16).encode_utf16().collect()
    } else {
        str_a(l as *const i8).encode_utf16().collect()
    }
}

unsafe fn write_msg_string(text: &[u16], out: isize, unicode: bool) -> isize {
    if out == 0 {
        return 0;
    }
    if unicode {
        let p = out as *mut u16;
        std::ptr::copy_nonoverlapping(text.as_ptr(), p, text.len());
        *p.add(text.len()) = 0;
        text.len() as isize
    } else {
        let s = String::from_utf16_lossy(text);
        let bytes = s.as_bytes();
        let p = out as *mut u8;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        *p.add(bytes.len()) = 0;
        bytes.len() as isize
    }
}

// --- Button ---

const BM_GETCHECK: u32 = 0x00f0;
const BM_SETCHECK: u32 = 0x00f1;
const BM_GETSTATE: u32 = 0x00f2;
const BM_SETSTATE: u32 = 0x00f3;
const BM_SETSTYLE: u32 = 0x00f4;
const BM_CLICK: u32 = 0x00f5;
const BM_GETIMAGE: u32 = 0x00f6;
const BM_SETIMAGE: u32 = 0x00f7;

unsafe extern "win64" fn button_proc(hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    if let Some(res) = common_message(hwnd, message, w, l) {
        return res;
    }
    match message {
        BM_GETCHECK => CONTROLS.lock().unwrap().get(&hwnd).map_or(0, |c| c.checked as isize),
        BM_SETCHECK => {
            CONTROLS.lock().unwrap().entry(hwnd).or_default().checked = w & 3;
            repaint(hwnd);
            0
        }
        BM_GETSTATE => {
            let c = CONTROLS.lock().unwrap();
            let Some(c) = c.get(&hwnd) else { return 0 };
            (c.checked | if c.pressed { 4 } else { 0 }) as isize
        }
        BM_SETSTATE => {
            CONTROLS.lock().unwrap().entry(hwnd).or_default().pressed = w != 0;
            repaint(hwnd);
            0
        }
        BM_SETSTYLE => {
            if let Some(win) = state().windows.get_mut(&hwnd) {
                win.style = (win.style & !0xffff) | (w as u32 & 0xffff);
            }
            if l != 0 {
                repaint(hwnd);
            }
            0
        }
        BM_GETIMAGE => CONTROLS.lock().unwrap().get(&hwnd).map_or(0, |c| c.image as isize),
        BM_SETIMAGE => {
            let old = std::mem::replace(&mut CONTROLS.lock().unwrap().entry(hwnd).or_default().image, l as Handle);
            repaint(hwnd);
            old as isize
        }
        BM_CLICK => {
            button_click(hwnd);
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            SetFocus(hwnd);
            input::set_capture(hwnd);
            CONTROLS.lock().unwrap().entry(hwnd).or_default().pressed = true;
            repaint(hwnd);
            0
        }
        WM_LBUTTONUP => {
            let was_pressed = {
                let mut map = CONTROLS.lock().unwrap();
                let c = map.entry(hwnd).or_default();
                std::mem::replace(&mut c.pressed, false)
            };
            if input::get_capture() == hwnd {
                input::release_capture();
            }
            repaint(hwnd);
            if was_pressed {
                let (x, y) = (l as i16 as i32, (l >> 16) as i16 as i32);
                let mut r = Rect::default();
                if GetClientRect(hwnd, &mut r) != 0 && r.contains(x, y) {
                    button_click(hwnd);
                }
            }
            0
        }
        WM_KEYDOWN if w == 0x20 => {
            button_click(hwnd);
            0
        }
        WM_SETTEXT => {
            let r = procedure::default(hwnd, message, w, l, true);
            repaint(hwnd);
            r
        }
        WM_ENABLE => {
            repaint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_button(hwnd);
            0
        }
        _ => procedure::default(hwnd, message, w, l, true),
    }
}

unsafe fn button_click(hwnd: Hwnd) {
    let style = state().windows.get(&hwnd).map_or(0, |w| w.style);
    match style & 0xf {
        3 => {
            // BS_AUTOCHECKBOX
            let mut map = CONTROLS.lock().unwrap();
            let c = map.entry(hwnd).or_default();
            c.checked = usize::from(c.checked == 0);
            drop(map);
            repaint(hwnd);
        }
        9 => {
            // BS_AUTORADIOBUTTON
            CONTROLS.lock().unwrap().entry(hwnd).or_default().checked = 1;
            repaint(hwnd);
        }
        _ => {}
    }
    notify_command(hwnd, 0); // BN_CLICKED
}

unsafe fn paint_button(hwnd: Hwnd) {
    let mut ps = [0u8; 72];
    let dc = paint::begin_paint(hwnd, ps.as_mut_ptr());
    if dc == 0 {
        return;
    }
    if let Some((style, text, r, parent, id)) = window_info(hwnd) {
        let (checked, pressed, image) = CONTROLS.lock().unwrap()
            .get(&hwnd).map_or((0, false, 0), |c| (c.checked, c.pressed, c.image));
        let kind = style & 0xf;
        let old_font = setup_dc_font(hwnd, dc);
        gdi32::set_bk_mode(dc, 1); // TRANSPARENT
        let disabled = style & WS_DISABLED != 0;
        let text_color = gdi32::swap_color(gdi32::system_color(if disabled { COLOR_GRAYTEXT } else { COLOR_BTNTEXT }));
        gdi32::set_text_color(dc, text_color);

        if kind == 0xb && parent != 0 {
            // BS_OWNERDRAW
            let mut item_state = 0u32;
            if pressed { item_state |= 1; }
            if disabled { item_state |= 4; }
            let mut dis = DrawItemStruct {
                ctl_type: 4, ctl_id: id as u32, item_id: 0, item_action: 1, item_state,
                hwnd_item: hwnd, dc, rect: r, item_data: 0,
            };
            lend(&mut dis, |l| send(parent, WM_DRAWITEM, id, l as isize, true));
        } else if matches!(kind, 2 | 3 | 4 | 6 | 9) {
            // Checkbox or radio button.
            gdi32::fill_rect(dc, r, gdi32::system_color_brush(COLOR_3DFACE));
            let box_size = 13;
            let by = r.top + (r.height() - box_size) / 2;
            let left_text = style & 0x20 != 0; // BS_LEFTTEXT / BS_RIGHTBUTTON
            let (bx, text_rect) = if left_text {
                (r.right - box_size - 2, Rect::new(r.left + 2, r.top, r.right - box_size - 6, r.bottom))
            } else {
                (r.left + 2, Rect::new(r.left + box_size + 6, r.top, r.right, r.bottom))
            };
            let mut box_r = Rect::new(bx, by, bx + box_size, by + box_size);
            gdi32::fill_rect(dc, box_r, gdi32::system_color_brush(COLOR_WINDOW));
            paint::draw_edge(dc, &mut box_r, 2, 0x000f); // sunken border
            if checked != 0 {
                let inner = Rect::new(bx + 3, by + 3, bx + box_size - 3, by + box_size - 3);
                gdi32::fill_rect(dc, inner, gdi32::system_color_brush(COLOR_HIGHLIGHT));
            }
            let mut tr = text_rect;
            let align = if style & 0x300 == 0x200 { DT_RIGHT } else { DT_LEFT };
            paint::draw_text_w(dc, &text, &mut tr, align | DT_VCENTER | DT_SINGLELINE);
        } else if kind == 7 {
            // BS_GROUPBOX
            gdi32::fill_rect(dc, r, gdi32::system_color_brush(COLOR_3DFACE));
            let mut border = Rect::new(r.left, r.top + 6, r.right, r.bottom);
            paint::draw_edge(dc, &mut border, 2, 0x000f);
            let mut tr = Rect::new(r.left + 8, r.top, r.right - 8, r.top + 16);
            paint::draw_text_w(dc, &text, &mut tr, DT_LEFT | DT_SINGLELINE);
        } else {
            // Push button.
            let mut br = r;
            paint::draw_edge(dc, &mut br, if pressed { 2 } else { 1 }, 0x080f);
            if kind == 1 {
                // BS_DEFPUSHBUTTON gets a subtle dark frame.
                paint::frame_rect(dc, r, gdi32::system_color_brush(COLOR_WINDOWTEXT));
            }
            if image != 0 {
                let dst = Rect::new(r.left + 3, r.top + 3, r.right - 3, r.bottom - 3);
                let _ = gdi32::draw_bitmap(dc, image, dst);
            }
            if !text.is_empty() {
                let mut tr = if pressed { r.offset(1, 1) } else { r };
                paint::draw_text_w(dc, &text, &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            }
        }
        gdi32::select_object(dc, old_font);
    }
    paint::end_paint(hwnd, ps.as_ptr());
}

// --- Static ---

const STM_SETIMAGE: u32 = 0x0172;
const STM_GETIMAGE: u32 = 0x0173;

unsafe extern "win64" fn static_proc(hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    if let Some(res) = common_message(hwnd, message, w, l) {
        return res;
    }
    match message {
        STM_SETIMAGE => {
            let old = std::mem::replace(&mut CONTROLS.lock().unwrap().entry(hwnd).or_default().image, l as Handle);
            repaint(hwnd);
            old as isize
        }
        STM_GETIMAGE => CONTROLS.lock().unwrap().get(&hwnd).map_or(0, |c| c.image as isize),
        WM_SETTEXT => {
            let r = procedure::default(hwnd, message, w, l, true);
            repaint(hwnd);
            r
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_static(hwnd);
            0
        }
        _ => procedure::default(hwnd, message, w, l, true),
    }
}

unsafe fn paint_static(hwnd: Hwnd) {
    let mut ps = [0u8; 72];
    let dc = paint::begin_paint(hwnd, ps.as_mut_ptr());
    if dc == 0 {
        return;
    }
    if let Some((style, text, r, _, _)) = window_info(hwnd) {
        gdi32::fill_rect(dc, r, gdi32::system_color_brush(COLOR_3DFACE));
        let kind = style & 0x1f;
        let image = CONTROLS.lock().unwrap().get(&hwnd).map_or(0, |c| c.image);
        if kind == 0xe && image != 0 {
            // SS_BITMAP
            let _ = gdi32::draw_bitmap(dc, image, r);
        } else if !text.is_empty() && !(text.len() >= 2 && text[0] == 0xffff) {
            let old_font = setup_dc_font(hwnd, dc);
            gdi32::set_bk_mode(dc, 1);
            let disabled = style & WS_DISABLED != 0;
            let color = gdi32::swap_color(gdi32::system_color(if disabled { COLOR_GRAYTEXT } else { COLOR_WINDOWTEXT }));
            gdi32::set_text_color(dc, color);
            let mut flags = match kind {
                1 => DT_CENTER,
                2 => DT_RIGHT,
                _ => DT_LEFT,
            };
            if style & 0x200 != 0 {
                flags |= DT_VCENTER | DT_SINGLELINE; // SS_CENTERIMAGE
            } else {
                flags |= DT_WORDBREAK;
            }
            let mut tr = r;
            paint::draw_text_w(dc, &text, &mut tr, flags);
            gdi32::select_object(dc, old_font);
        }
    }
    paint::end_paint(hwnd, ps.as_ptr());
}

// --- ComboBox and its dropdown popup (ComboLBox) ---

const CB_ADDSTRING: u32 = 0x0143;
const CB_DELETESTRING: u32 = 0x0144;
const CB_GETCOUNT: u32 = 0x0146;
const CB_GETCURSEL: u32 = 0x0147;
const CB_GETLBTEXT: u32 = 0x0148;
const CB_GETLBTEXTLEN: u32 = 0x0149;
const CB_INSERTSTRING: u32 = 0x014a;
const CB_RESETCONTENT: u32 = 0x014b;
const CB_FINDSTRING: u32 = 0x014c;
const CB_SELECTSTRING: u32 = 0x014d;
const CB_SETCURSEL: u32 = 0x014e;
const CB_SHOWDROPDOWN: u32 = 0x014f;
const CB_GETITEMDATA: u32 = 0x0150;
const CB_SETITEMDATA: u32 = 0x0151;
const CB_SETITEMHEIGHT: u32 = 0x0153;
const CB_GETITEMHEIGHT: u32 = 0x0154;
const CB_GETDROPPEDSTATE: u32 = 0x0157;
const CB_FINDSTRINGEXACT: u32 = 0x0158;
const CB_SETDROPPEDWIDTH: u32 = 0x0160;
const CBN_SELCHANGE: u16 = 1;
const CBN_DROPDOWN: u16 = 7;
const CBN_CLOSEUP: u16 = 8;

fn find_item(items: &[(Vec<u16>, usize)], start: isize, needle: &[u16], exact: bool) -> isize {
    if items.is_empty() {
        return -1;
    }
    let needle_low = String::from_utf16_lossy(needle).to_ascii_lowercase();
    let begin = if start < 0 { 0 } else { (start as usize + 1) % items.len() };
    for offset in 0..items.len() {
        let i = (begin + offset) % items.len();
        let hay = String::from_utf16_lossy(&items[i].0).to_ascii_lowercase();
        if if exact { hay == needle_low } else { hay.starts_with(&needle_low) } {
            return i as isize;
        }
    }
    -1
}

unsafe fn close_combo_popup(hwnd: Hwnd) {
    let popup = {
        let mut map = CONTROLS.lock().unwrap();
        map.get_mut(&hwnd).map_or(0, |c| std::mem::replace(&mut c.popup, 0))
    };
    if popup != 0 {
        DestroyWindow(popup);
        notify_command(hwnd, CBN_CLOSEUP);
    }
}

unsafe fn open_combo_popup(hwnd: Hwnd) {
    close_combo_popup(hwnd);
    let (count, drop_h, item_h, font) = {
        let map = CONTROLS.lock().unwrap();
        let Some(c) = map.get(&hwnd) else { return };
        (c.items.len() as i32, c.drop_height, c.item_height.max(16), c.font)
    };
    if count == 0 {
        return;
    }
    notify_command(hwnd, CBN_DROPDOWN);
    let mut r = Rect::default();
    if GetWindowRect(hwnd, &mut r) == 0 {
        return;
    }
    let h = (count * item_h + 4).min(drop_h.max(item_h + 4)).min(260);
    let class_w: Vec<u16> = "ComboLBox\0".encode_utf16().collect();
    let empty_w: [u16; 1] = [0];
    let root = state().root(hwnd);
    let popup = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_NOACTIVATE, class_w.as_ptr() as usize, empty_w.as_ptr() as usize,
        WS_POPUP | WS_VISIBLE | 0x0080_0000, r.left, r.bottom, r.width(), h, root, 0, 0, 0,
    );
    if popup != 0 {
        let mut map = CONTROLS.lock().unwrap();
        if let Some(c) = map.get_mut(&hwnd) {
            c.popup = popup;
        }
        let pc = map.entry(popup).or_default();
        pc.owner_combo = hwnd;
        pc.font = font;
        pc.item_height = item_h;
        drop(map);
        input::set_capture(popup);
        repaint(popup);
    }
}

unsafe extern "win64" fn combobox_proc(hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    if message == WM_NCDESTROY {
        close_combo_popup(hwnd);
    }
    if let Some(res) = common_message(hwnd, message, w, l) {
        return res;
    }
    match message {
        WM_CREATE => {
            // In dialog templates, a ComboBox's height is the dropped height; clamp the closed bar to 1 row.
            let cs = read(l as *const CreateStruct);
            let closed_h = 22;
            let drop_h = (cs.height - closed_h).max(80);
            CONTROLS.lock().unwrap().entry(hwnd).or_default().drop_height = drop_h;
            if cs.height > closed_h + 6 {
                SetWindowPos(hwnd, 0, 0, 0, cs.width, closed_h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
            0
        }
        CB_ADDSTRING => {
            let text = read_msg_string(l, true);
            let mut map = CONTROLS.lock().unwrap();
            let c = map.entry(hwnd).or_default();
            c.items.push((text, 0));
            c.items.len() as isize - 1
        }
        CB_INSERTSTRING => {
            let text = read_msg_string(l, true);
            let mut map = CONTROLS.lock().unwrap();
            let c = map.entry(hwnd).or_default();
            let idx = if (w as isize) < 0 || w >= c.items.len() { c.items.len() } else { w };
            c.items.insert(idx, (text, 0));
            if c.selected >= idx as isize {
                c.selected += 1;
            }
            idx as isize
        }
        CB_DELETESTRING => {
            let mut map = CONTROLS.lock().unwrap();
            let Some(c) = map.get_mut(&hwnd) else { return -1 };
            if w >= c.items.len() {
                return -1;
            }
            c.items.remove(w);
            if c.selected == w as isize {
                c.selected = -1;
            } else if c.selected > w as isize {
                c.selected -= 1;
            }
            let len = c.items.len() as isize;
            drop(map);
            repaint(hwnd);
            len
        }
        CB_RESETCONTENT => {
            let mut map = CONTROLS.lock().unwrap();
            let c = map.entry(hwnd).or_default();
            c.items.clear();
            c.selected = -1;
            drop(map);
            repaint(hwnd);
            0
        }
        CB_GETCOUNT => CONTROLS.lock().unwrap().get(&hwnd).map_or(0, |c| c.items.len() as isize),
        CB_GETCURSEL => CONTROLS.lock().unwrap().get(&hwnd).map_or(-1, |c| c.selected),
        CB_SETCURSEL => {
            let idx = w as isize;
            let res = {
                let mut map = CONTROLS.lock().unwrap();
                let c = map.entry(hwnd).or_default();
                if idx < 0 || idx as usize >= c.items.len() {
                    c.selected = -1;
                    -1
                } else {
                    c.selected = idx;
                    idx
                }
            };
            repaint(hwnd);
            res
        }
        CB_GETLBTEXT => {
            let text = CONTROLS.lock().unwrap().get(&hwnd).and_then(|c| c.items.get(w)).map(|x| x.0.clone());
            match text {
                Some(t) => write_msg_string(&t, l, true),
                None => -1,
            }
        }
        CB_GETLBTEXTLEN => {
            CONTROLS.lock().unwrap().get(&hwnd).and_then(|c| c.items.get(w)).map_or(-1, |x| x.0.len() as isize)
        }
        CB_FINDSTRING | CB_FINDSTRINGEXACT => {
            let needle = read_msg_string(l, true);
            let map = CONTROLS.lock().unwrap();
            map.get(&hwnd).map_or(-1, |c| find_item(&c.items, w as isize, &needle, message == CB_FINDSTRINGEXACT))
        }
        CB_SELECTSTRING => {
            let needle = read_msg_string(l, true);
            let found = {
                let mut map = CONTROLS.lock().unwrap();
                let c = map.entry(hwnd).or_default();
                let idx = find_item(&c.items, w as isize, &needle, false);
                if idx >= 0 {
                    c.selected = idx;
                }
                idx
            };
            if found >= 0 {
                repaint(hwnd);
            }
            found
        }
        CB_GETITEMDATA => {
            CONTROLS.lock().unwrap().get(&hwnd).and_then(|c| c.items.get(w)).map_or(-1, |x| x.1 as isize)
        }
        CB_SETITEMDATA => {
            let mut map = CONTROLS.lock().unwrap();
            if let Some(item) = map.get_mut(&hwnd).and_then(|c| c.items.get_mut(w)) {
                item.1 = l as usize;
                0
            } else {
                -1
            }
        }
        CB_SETITEMHEIGHT => {
            CONTROLS.lock().unwrap().entry(hwnd).or_default().item_height = (l as i32).max(14);
            0
        }
        CB_GETITEMHEIGHT => CONTROLS.lock().unwrap().get(&hwnd).map_or(18, |c| c.item_height as isize),
        CB_SETDROPPEDWIDTH => w as isize,
        CB_GETDROPPEDSTATE => CONTROLS.lock().unwrap().get(&hwnd).map_or(0, |c| isize::from(c.popup != 0)),
        CB_SHOWDROPDOWN => {
            if w != 0 {
                open_combo_popup(hwnd);
            } else {
                close_combo_popup(hwnd);
            }
            1
        }
        WM_GETTEXT => {
            let text = CONTROLS.lock().unwrap().get(&hwnd)
                .and_then(|c| usize::try_from(c.selected).ok().and_then(|i| c.items.get(i)))
                .map(|x| x.0.clone())
                .unwrap_or_default();
            give_text(&text, l as *mut u16, w as i32) as isize
        }
        WM_GETTEXTLENGTH => CONTROLS.lock().unwrap().get(&hwnd)
            .and_then(|c| usize::try_from(c.selected).ok().and_then(|i| c.items.get(i)))
            .map_or(0, |x| x.0.len() as isize),
        WM_LBUTTONDOWN => {
            SetFocus(hwnd);
            let is_open = CONTROLS.lock().unwrap().get(&hwnd).is_some_and(|c| c.popup != 0);
            if is_open {
                close_combo_popup(hwnd);
            } else {
                open_combo_popup(hwnd);
            }
            0
        }
        WM_KEYDOWN if matches!(w, 0x26 | 0x28) => {
            let changed = {
                let mut map = CONTROLS.lock().unwrap();
                let c = map.entry(hwnd).or_default();
                if c.items.is_empty() {
                    false
                } else {
                    let old = c.selected;
                    c.selected = if w == 0x26 {
                        (c.selected - 1).max(0)
                    } else {
                        (c.selected + 1).min(c.items.len() as isize - 1)
                    };
                    c.selected != old
                }
            };
            if changed {
                repaint(hwnd);
                notify_command(hwnd, CBN_SELCHANGE);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_combobox(hwnd);
            0
        }
        _ => procedure::default(hwnd, message, w, l, true),
    }
}

unsafe fn paint_combobox(hwnd: Hwnd) {
    let mut ps = [0u8; 72];
    let dc = paint::begin_paint(hwnd, ps.as_mut_ptr());
    if dc == 0 {
        return;
    }
    if let Some((style, _, r, _, _)) = window_info(hwnd) {
        let disabled = style & WS_DISABLED != 0;
        let bg = if disabled { COLOR_3DFACE } else { COLOR_WINDOW };
        gdi32::fill_rect(dc, r, gdi32::system_color_brush(bg));
        let mut border = r;
        paint::draw_edge(dc, &mut border, 2, 0x000f);

        let btn_w = 18.min(r.width() / 3);
        let mut btn_r = Rect::new(r.right - btn_w - 1, r.top + 1, r.right - 1, r.bottom - 1);
        paint::draw_edge(dc, &mut btn_r, 1, 0x080f);
        let old_font = setup_dc_font(hwnd, dc);
        gdi32::set_bk_mode(dc, 1);
        let color = gdi32::swap_color(gdi32::system_color(if disabled { COLOR_GRAYTEXT } else { COLOR_WINDOWTEXT }));
        gdi32::set_text_color(dc, color);
        let arrow: Vec<u16> = "v".encode_utf16().collect();
        let mut ar = btn_r;
        paint::draw_text_w(dc, &arrow, &mut ar, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

        let text = CONTROLS.lock().unwrap().get(&hwnd)
            .and_then(|c| usize::try_from(c.selected).ok().and_then(|i| c.items.get(i)))
            .map(|x| x.0.clone())
            .unwrap_or_default();
        if !text.is_empty() {
            let mut tr = Rect::new(r.left + 4, r.top + 1, r.right - btn_w - 3, r.bottom - 1);
            paint::draw_text_w(dc, &text, &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
        }
        gdi32::select_object(dc, old_font);
    }
    paint::end_paint(hwnd, ps.as_ptr());
}

unsafe extern "win64" fn combo_popup_proc(hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    if let Some(res) = common_message(hwnd, message, w, l) {
        return res;
    }
    match message {
        WM_MOUSEMOVE => {
            let (x, y) = (l as i16 as i32, (l >> 16) as i16 as i32);
            let mut r = Rect::default();
            let hover = if GetClientRect(hwnd, &mut r) != 0 && r.contains(x, y) {
                let ih = CONTROLS.lock().unwrap().get(&hwnd).map_or(18, |c| c.item_height.max(14));
                ((y - 2) / ih) as isize
            } else {
                -1
            };
            let changed = {
                let mut map = CONTROLS.lock().unwrap();
                let c = map.entry(hwnd).or_default();
                let old = c.hover;
                c.hover = hover;
                old != hover
            };
            if changed {
                repaint(hwnd);
            }
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let (x, y) = (l as i16 as i32, (l >> 16) as i16 as i32);
            let (owner, ih) = CONTROLS.lock().unwrap().get(&hwnd).map_or((0, 18), |c| (c.owner_combo, c.item_height.max(14)));
            let mut r = Rect::default();
            let inside = GetClientRect(hwnd, &mut r) != 0 && r.contains(x, y);
            if message == WM_LBUTTONDOWN && !inside {
                if input::get_capture() == hwnd {
                    input::release_capture();
                }
                close_combo_popup(owner);
                return 0;
            }
            if inside && message == WM_LBUTTONUP {
                let idx = ((y - 2) / ih) as isize;
                let changed = {
                    let mut map = CONTROLS.lock().unwrap();
                    if let Some(oc) = map.get_mut(&owner) {
                        if idx >= 0 && (idx as usize) < oc.items.len() {
                            let old = oc.selected;
                            oc.selected = idx;
                            old != idx
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                };
                if input::get_capture() == hwnd {
                    input::release_capture();
                }
                close_combo_popup(owner);
                repaint(owner);
                if changed {
                    notify_command(owner, CBN_SELCHANGE);
                }
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = [0u8; 72];
            let dc = paint::begin_paint(hwnd, ps.as_mut_ptr());
            if dc != 0 {
                let mut r = Rect::default();
                if GetClientRect(hwnd, &mut r) != 0 {
                    gdi32::fill_rect(dc, r, gdi32::system_color_brush(COLOR_WINDOW));
                    paint::frame_rect(dc, r, gdi32::system_color_brush(COLOR_WINDOWTEXT));
                    let (owner, hover, ih) = CONTROLS.lock().unwrap()
                        .get(&hwnd).map_or((0, -1, 18), |c| (c.owner_combo, c.hover, c.item_height.max(14)));
                    let (items, selected) = CONTROLS.lock().unwrap()
                        .get(&owner).map_or((Vec::new(), -1), |c| (c.items.clone(), c.selected));
                    let old_font = setup_dc_font(hwnd, dc);
                    gdi32::set_bk_mode(dc, 1);
                    for (i, (text, _)) in items.iter().enumerate() {
                        let y = r.top + 2 + i as i32 * ih;
                        if y >= r.bottom - 1 {
                            break;
                        }
                        let ir = Rect::new(r.left + 1, y, r.right - 1, (y + ih).min(r.bottom - 1));
                        let active = i as isize == hover || (hover < 0 && i as isize == selected);
                        if active {
                            gdi32::fill_rect(dc, ir, gdi32::system_color_brush(COLOR_HIGHLIGHT));
                            gdi32::set_text_color(dc, gdi32::swap_color(gdi32::system_color(COLOR_HIGHLIGHTTEXT)));
                        } else {
                            gdi32::set_text_color(dc, gdi32::swap_color(gdi32::system_color(COLOR_WINDOWTEXT)));
                        }
                        let mut tr = Rect::new(ir.left + 4, ir.top, ir.right - 2, ir.bottom);
                        paint::draw_text_w(dc, text, &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                    }
                    gdi32::select_object(dc, old_font);
                }
                paint::end_paint(hwnd, ps.as_ptr());
            }
            0
        }
        _ => procedure::default(hwnd, message, w, l, true),
    }
}

// --- ListBox ---

const LB_ADDSTRING: u32 = 0x0180;
const LB_INSERTSTRING: u32 = 0x0181;
const LB_DELETESTRING: u32 = 0x0182;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_SETSEL: u32 = 0x0185;
const LB_SETCURSEL: u32 = 0x0186;
const LB_GETSEL: u32 = 0x0187;
const LB_GETCURSEL: u32 = 0x0188;
const LB_GETTEXT: u32 = 0x0189;
const LB_GETTEXTLEN: u32 = 0x018a;
const LB_GETCOUNT: u32 = 0x018b;
const LB_GETTOPINDEX: u32 = 0x018e;
const LB_FINDSTRING: u32 = 0x018f;
const LB_SETTOPINDEX: u32 = 0x0197;
const LB_GETITEMRECT: u32 = 0x0198;
const LB_GETITEMDATA: u32 = 0x0199;
const LB_SETITEMDATA: u32 = 0x019a;
const LB_SETITEMHEIGHT: u32 = 0x01a0;
const LB_GETITEMHEIGHT: u32 = 0x01a1;
const LB_FINDSTRINGEXACT: u32 = 0x01a2;
const LBS_OWNERDRAWFIXED: u32 = 0x0010;
const LBS_HASSTRINGS: u32 = 0x0040;
const LBN_SELCHANGE: u16 = 1;
const LBN_DBLCLK: u16 = 2;

unsafe extern "win64" fn listbox_proc(hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    if let Some(res) = common_message(hwnd, message, w, l) {
        return res;
    }
    match message {
        WM_CREATE => {
            if let Some((style, _, _, parent, id)) = window_info(hwnd) {
                if style & LBS_OWNERDRAWFIXED != 0 && parent != 0 {
                    let mut mis = MeasureItemStruct {
                        ctl_type: 2, ctl_id: id as u32, item_id: 0, item_width: 0, item_height: 18, item_data: 0,
                    };
                    lend(&mut mis, |l| send(parent, WM_MEASUREITEM, id, l as isize, true));
                    if mis.item_height > 0 {
                        CONTROLS.lock().unwrap().entry(hwnd).or_default().item_height = mis.item_height as i32;
                    }
                }
            }
            0
        }
        LB_ADDSTRING => {
            let style = state().windows.get(&hwnd).map_or(0, |win| win.style);
            let has_str = style & LBS_OWNERDRAWFIXED == 0 || style & LBS_HASSTRINGS != 0;
            let (text, data) = if has_str { (read_msg_string(l, true), 0) } else { (Vec::new(), l as usize) };
            let mut map = CONTROLS.lock().unwrap();
            let c = map.entry(hwnd).or_default();
            c.items.push((text, data));
            let idx = c.items.len() as isize - 1;
            drop(map);
            repaint(hwnd);
            idx
        }
        LB_INSERTSTRING => {
            let style = state().windows.get(&hwnd).map_or(0, |win| win.style);
            let has_str = style & LBS_OWNERDRAWFIXED == 0 || style & LBS_HASSTRINGS != 0;
            let (text, data) = if has_str { (read_msg_string(l, true), 0) } else { (Vec::new(), l as usize) };
            let mut map = CONTROLS.lock().unwrap();
            let c = map.entry(hwnd).or_default();
            let idx = if (w as isize) < 0 || w >= c.items.len() { c.items.len() } else { w };
            c.items.insert(idx, (text, data));
            if c.selected >= idx as isize {
                c.selected += 1;
            }
            drop(map);
            repaint(hwnd);
            idx as isize
        }
        LB_DELETESTRING => {
            let mut map = CONTROLS.lock().unwrap();
            let Some(c) = map.get_mut(&hwnd) else { return -1 };
            if w >= c.items.len() {
                return -1;
            }
            c.items.remove(w);
            if c.selected == w as isize {
                c.selected = -1;
            } else if c.selected > w as isize {
                c.selected -= 1;
            }
            let len = c.items.len() as isize;
            drop(map);
            repaint(hwnd);
            len
        }
        LB_RESETCONTENT => {
            let mut map = CONTROLS.lock().unwrap();
            let c = map.entry(hwnd).or_default();
            c.items.clear();
            c.selected = -1;
            c.top_index = 0;
            drop(map);
            repaint(hwnd);
            0
        }
        LB_GETCOUNT => CONTROLS.lock().unwrap().get(&hwnd).map_or(0, |c| c.items.len() as isize),
        LB_GETCURSEL => CONTROLS.lock().unwrap().get(&hwnd).map_or(-1, |c| c.selected),
        LB_SETCURSEL => {
            let idx = w as isize;
            let res = {
                let mut map = CONTROLS.lock().unwrap();
                let c = map.entry(hwnd).or_default();
                if idx < 0 || idx as usize >= c.items.len() {
                    c.selected = -1;
                    -1
                } else {
                    c.selected = idx;
                    idx
                }
            };
            repaint(hwnd);
            res
        }
        LB_GETSEL => CONTROLS.lock().unwrap().get(&hwnd).map_or(-1, |c| isize::from(c.selected == w as isize)),
        LB_SETSEL => {
            let mut map = CONTROLS.lock().unwrap();
            let c = map.entry(hwnd).or_default();
            if w != 0 && l >= 0 && (l as usize) < c.items.len() {
                c.selected = l;
            } else if w == 0 && (l < 0 || c.selected == l) {
                c.selected = -1;
            }
            drop(map);
            repaint(hwnd);
            0
        }
        LB_GETTEXT => {
            let text = CONTROLS.lock().unwrap().get(&hwnd).and_then(|c| c.items.get(w)).map(|x| x.0.clone());
            match text {
                Some(t) => write_msg_string(&t, l, true),
                None => -1,
            }
        }
        LB_GETTEXTLEN => {
            CONTROLS.lock().unwrap().get(&hwnd).and_then(|c| c.items.get(w)).map_or(-1, |x| x.0.len() as isize)
        }
        LB_GETITEMDATA => {
            CONTROLS.lock().unwrap().get(&hwnd).and_then(|c| c.items.get(w)).map_or(-1, |x| x.1 as isize)
        }
        LB_SETITEMDATA => {
            let mut map = CONTROLS.lock().unwrap();
            if let Some(item) = map.get_mut(&hwnd).and_then(|c| c.items.get_mut(w)) {
                item.1 = l as usize;
                0
            } else {
                -1
            }
        }
        LB_GETTOPINDEX => CONTROLS.lock().unwrap().get(&hwnd).map_or(0, |c| c.top_index as isize),
        LB_SETTOPINDEX => {
            let mut map = CONTROLS.lock().unwrap();
            let c = map.entry(hwnd).or_default();
            c.top_index = w.min(c.items.len().saturating_sub(1));
            drop(map);
            repaint(hwnd);
            0
        }
        LB_GETITEMHEIGHT => CONTROLS.lock().unwrap().get(&hwnd).map_or(18, |c| c.item_height as isize),
        LB_SETITEMHEIGHT => {
            CONTROLS.lock().unwrap().entry(hwnd).or_default().item_height = (l as i32).max(12);
            0
        }
        LB_GETITEMRECT => {
            let mut r = Rect::default();
            if l == 0 || GetClientRect(hwnd, &mut r) == 0 {
                return -1;
            }
            let (top, ih, count) = CONTROLS.lock().unwrap().get(&hwnd)
                .map_or((0, 18, 0), |c| (c.top_index, c.item_height.max(12), c.items.len()));
            if w >= count {
                return -1;
            }
            let y = (w as i32 - top as i32) * ih;
            *(l as *mut Rect) = Rect::new(0, y, r.width(), y + ih);
            1
        }
        LB_FINDSTRING | LB_FINDSTRINGEXACT => {
            let needle = read_msg_string(l, true);
            let map = CONTROLS.lock().unwrap();
            map.get(&hwnd).map_or(-1, |c| find_item(&c.items, w as isize, &needle, message == LB_FINDSTRINGEXACT))
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            SetFocus(hwnd);
            let y = (l >> 16) as i16 as i32;
            let hit = {
                let mut map = CONTROLS.lock().unwrap();
                let c = map.entry(hwnd).or_default();
                let idx = c.top_index as isize + (y / c.item_height.max(12)) as isize;
                if idx >= 0 && (idx as usize) < c.items.len() {
                    c.selected = idx;
                    true
                } else {
                    false
                }
            };
            if hit {
                repaint(hwnd);
                notify_command(hwnd, if message == WM_LBUTTONDBLCLK { LBN_DBLCLK } else { LBN_SELCHANGE });
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = (w >> 16) as i16 as i32;
            let mut map = CONTROLS.lock().unwrap();
            let c = map.entry(hwnd).or_default();
            if delta > 0 {
                c.top_index = c.top_index.saturating_sub(2);
            } else if delta < 0 && c.top_index + 1 < c.items.len() {
                c.top_index = (c.top_index + 2).min(c.items.len() - 1);
            }
            drop(map);
            repaint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_listbox(hwnd);
            0
        }
        _ => procedure::default(hwnd, message, w, l, true),
    }
}

unsafe fn paint_listbox(hwnd: Hwnd) {
    let mut ps = [0u8; 72];
    let dc = paint::begin_paint(hwnd, ps.as_mut_ptr());
    if dc == 0 {
        return;
    }
    if let Some((style, _, r, parent, id)) = window_info(hwnd) {
        gdi32::fill_rect(dc, r, gdi32::system_color_brush(COLOR_WINDOW));
        let mut border = r;
        paint::draw_edge(dc, &mut border, 2, 0x000f);
        let (items, selected, top, ih) = CONTROLS.lock().unwrap().get(&hwnd)
            .map_or((Vec::new(), -1, 0, 18), |c| (c.items.clone(), c.selected, c.top_index, c.item_height.max(12)));
        let old_font = setup_dc_font(hwnd, dc);
        gdi32::set_bk_mode(dc, 1);
        for (idx, (text, data)) in items.iter().enumerate().skip(top) {
            let y = r.top + 1 + (idx - top) as i32 * ih;
            if y >= r.bottom - 1 {
                break;
            }
            let ir = Rect::new(r.left + 1, y, r.right - 1, (y + ih).min(r.bottom - 1));
            if style & LBS_OWNERDRAWFIXED != 0 && parent != 0 {
                let item_state = if idx as isize == selected { 1 } else { 0 };
                let mut dis = DrawItemStruct {
                    ctl_type: 2, ctl_id: id as u32, item_id: idx as u32, item_action: 1, item_state,
                    hwnd_item: hwnd, dc, rect: ir, item_data: *data,
                };
                lend(&mut dis, |l| send(parent, WM_DRAWITEM, id, l as isize, true));
            } else {
                if idx as isize == selected {
                    gdi32::fill_rect(dc, ir, gdi32::system_color_brush(COLOR_HIGHLIGHT));
                    gdi32::set_text_color(dc, gdi32::swap_color(gdi32::system_color(COLOR_HIGHLIGHTTEXT)));
                } else {
                    gdi32::set_text_color(dc, gdi32::swap_color(gdi32::system_color(COLOR_WINDOWTEXT)));
                }
                let mut tr = Rect::new(ir.left + 4, ir.top, ir.right - 2, ir.bottom);
                paint::draw_text_w(dc, text, &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
            }
        }
        gdi32::select_object(dc, old_font);
    }
    paint::end_paint(hwnd, ps.as_ptr());
}

// --- Edit and RichEdit ---

const EM_GETSEL: u32 = 0x00b0;
const EM_SETSEL: u32 = 0x00b1;
const EM_GETLINECOUNT: u32 = 0x00ba;
const EM_REPLACESEL: u32 = 0x00c2;
const EM_SETREADONLY: u32 = 0x00cf;
const EM_STREAMIN: u32 = 0x0449;
const ES_MULTILINE: u32 = 0x0004;
const ES_READONLY: u32 = 0x0800;

#[repr(C)]
struct EditStream {
    cookie: usize,
    error: u32,
    callback: usize,
}
narrow::shape!(EditStream { cookie: usize, error: u32, callback: usize });

unsafe fn edit_common(hwnd: Hwnd, message: u32, w: usize, l: isize, unicode: bool) -> isize {
    if let Some(res) = common_message(hwnd, message, w, l) {
        return res;
    }
    match message {
        WM_CREATE => {
            let cs = read(l as *const CreateStruct);
            CONTROLS.lock().unwrap().entry(hwnd).or_default().read_only = cs.style & ES_READONLY != 0;
            0
        }
        WM_SETTEXT => {
            let r = procedure::default(hwnd, message, w, l, unicode);
            repaint(hwnd);
            r
        }
        EM_GETSEL => {
            let (s, e) = CONTROLS.lock().unwrap().get(&hwnd).map_or((0, 0), |c| (c.sel_start, c.sel_end));
            if w != 0 { *(w as *mut u32) = s as u32; }
            if l != 0 { *(l as *mut u32) = e as u32; }
            ((s & 0xffff) | (e & 0xffff) << 16) as isize
        }
        EM_SETSEL => {
            let len = state().windows.get(&hwnd).map_or(0, |win| win.text.len());
            let mut map = CONTROLS.lock().unwrap();
            let c = map.entry(hwnd).or_default();
            c.sel_start = if w == usize::MAX { len } else { w.min(len) };
            c.sel_end = if l < 0 { len } else { (l as usize).min(len) };
            0
        }
        EM_SETREADONLY => {
            CONTROLS.lock().unwrap().entry(hwnd).or_default().read_only = w != 0;
            1
        }
        EM_GETLINECOUNT => {
            state().windows.get(&hwnd).map_or(1, |win| win.text.iter().filter(|&&c| c == 10).count() as isize + 1)
        }
        EM_REPLACESEL => {
            let insert = read_msg_string(l, unicode);
            let (s, e) = CONTROLS.lock().unwrap().get(&hwnd).map_or((0, 0), |c| (c.sel_start, c.sel_end));
            if let Some(win) = state().windows.get_mut(&hwnd) {
                let lo = s.min(e).min(win.text.len());
                let hi = s.max(e).min(win.text.len());
                win.text.splice(lo..hi, insert.iter().copied());
                let end = lo + insert.len();
                let mut map = CONTROLS.lock().unwrap();
                let c = map.entry(hwnd).or_default();
                c.sel_start = end;
                c.sel_end = end;
            }
            repaint(hwnd);
            0
        }
        EM_STREAMIN => {
            if l == 0 {
                return 0;
            }
            let mut es = read(l as *const EditStream);
            let mut bytes = Vec::new();
            let mut chunk = [0u8; 4096];
            while es.callback != 0 {
                let mut got: i32 = 0;
                let err = call_program(
                    es.callback, es.cookie, chunk.as_mut_ptr() as usize, chunk.len(), &mut got as *mut i32 as usize,
                );
                if err != 0 || got <= 0 {
                    es.error = err as u32;
                    write(l as *mut EditStream, EditStream { ..es });
                    break;
                }
                bytes.extend_from_slice(&chunk[..got as usize]);
            }
            let text: Vec<u16> = String::from_utf8_lossy(&bytes).encode_utf16().collect();
            if let Some(win) = state().windows.get_mut(&hwnd) {
                win.text = text;
            }
            repaint(hwnd);
            bytes.len() as isize
        }
        WM_LBUTTONDOWN => {
            SetFocus(hwnd);
            0
        }
        WM_CHAR => {
            let ro = CONTROLS.lock().unwrap().get(&hwnd).is_some_and(|c| c.read_only);
            if !ro {
                if let Some(win) = state().windows.get_mut(&hwnd) {
                    match w as u16 {
                        8 => { win.text.pop(); }
                        c if c >= 32 => win.text.push(c),
                        _ => {}
                    }
                }
                repaint(hwnd);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = [0u8; 72];
            let dc = paint::begin_paint(hwnd, ps.as_mut_ptr());
            if dc != 0 {
                if let Some((style, text, r, _, _)) = window_info(hwnd) {
                    let ro = style & (WS_DISABLED | ES_READONLY) != 0;
                    gdi32::fill_rect(dc, r, gdi32::system_color_brush(if ro { COLOR_3DFACE } else { COLOR_WINDOW }));
                    let mut border = r;
                    paint::draw_edge(dc, &mut border, 2, 0x000f);
                    let old_font = setup_dc_font(hwnd, dc);
                    gdi32::set_bk_mode(dc, 1);
                    gdi32::set_text_color(dc, gdi32::swap_color(gdi32::system_color(COLOR_WINDOWTEXT)));
                    let mut tr = Rect::new(r.left + 4, r.top + 2, r.right - 4, r.bottom - 2);
                    let flags = if style & ES_MULTILINE != 0 { DT_LEFT | DT_WORDBREAK } else { DT_LEFT | DT_VCENTER | DT_SINGLELINE };
                    paint::draw_text_w(dc, &text, &mut tr, flags);
                    gdi32::select_object(dc, old_font);
                }
                paint::end_paint(hwnd, ps.as_ptr());
            }
            0
        }
        _ => procedure::default(hwnd, message, w, l, unicode),
    }
}

unsafe extern "win64" fn edit_proc(hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    edit_common(hwnd, message, w, l, true)
}
unsafe extern "win64" fn richedit_a_proc(hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    edit_common(hwnd, message, w, l, false)
}

// --- SysTabControl32 ---

const TCM_GETITEMCOUNT: u32 = 0x1304;
const TCM_GETITEMA: u32 = 0x1305;
const TCM_SETITEMA: u32 = 0x1306;
const TCM_INSERTITEMA: u32 = 0x1307;
const TCM_DELETEITEM: u32 = 0x1308;
const TCM_DELETEALLITEMS: u32 = 0x1309;
const TCM_GETITEMRECT: u32 = 0x130a;
const TCM_GETCURSEL: u32 = 0x130b;
const TCM_SETCURSEL: u32 = 0x130c;
const TCM_ADJUSTRECT: u32 = 0x1328;
const TCM_GETITEMW: u32 = 0x133c;
const TCM_SETITEMW: u32 = 0x133d;
const TCM_INSERTITEMW: u32 = 0x133e;
const TCN_SELCHANGE: u32 = (-551i32) as u32;
const TCN_SELCHANGING: u32 = (-552i32) as u32;
const TAB_HEIGHT: i32 = 24;

#[repr(C)]
struct TcItem {
    mask: u32,
    state: u32,
    state_mask: u32,
    text: usize,
    text_max: i32,
    image: i32,
    lparam: isize,
}
narrow::shape!(TcItem { mask: u32, state: u32, state_mask: u32, text: usize, text_max: i32, image: i32, lparam: isize });

fn tab_rect(index: usize, count: usize, total_w: i32) -> Rect {
    let tab_w = (total_w / count.max(1) as i32).clamp(64, 120);
    let x = 2 + index as i32 * tab_w;
    Rect::new(x, 2, x + tab_w, TAB_HEIGHT)
}

unsafe extern "win64" fn tab_proc(hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    if let Some(res) = common_message(hwnd, message, w, l) {
        return res;
    }
    match message {
        TCM_GETITEMCOUNT => CONTROLS.lock().unwrap().get(&hwnd).map_or(0, |c| c.tabs.len() as isize),
        TCM_INSERTITEMA | TCM_INSERTITEMW => {
            if l == 0 {
                return -1;
            }
            let item = read(l as *const TcItem);
            let text = if item.mask & 1 != 0 { read_msg_string(item.text as isize, message == TCM_INSERTITEMW) } else { Vec::new() };
            let param = if item.mask & 8 != 0 { item.lparam } else { 0 };
            let mut map = CONTROLS.lock().unwrap();
            let c = map.entry(hwnd).or_default();
            let idx = w.min(c.tabs.len());
            c.tabs.insert(idx, (text, param));
            if c.selected < 0 {
                c.selected = 0;
            }
            drop(map);
            repaint(hwnd);
            idx as isize
        }
        TCM_SETITEMA | TCM_SETITEMW => {
            if l == 0 {
                return 0;
            }
            let item = read(l as *const TcItem);
            let mut map = CONTROLS.lock().unwrap();
            let Some(tab) = map.get_mut(&hwnd).and_then(|c| c.tabs.get_mut(w)) else { return 0 };
            if item.mask & 1 != 0 {
                tab.0 = read_msg_string(item.text as isize, message == TCM_SETITEMW);
            }
            if item.mask & 8 != 0 {
                tab.1 = item.lparam;
            }
            drop(map);
            repaint(hwnd);
            1
        }
        TCM_GETITEMA | TCM_GETITEMW => {
            if l == 0 {
                return 0;
            }
            let mut item = read(l as *const TcItem);
            let map = CONTROLS.lock().unwrap();
            let Some(tab) = map.get(&hwnd).and_then(|c| c.tabs.get(w)) else { return 0 };
            if item.mask & 1 != 0 && item.text != 0 && item.text_max > 0 {
                if message == TCM_GETITEMW {
                    give_text(&tab.0, item.text as *mut u16, item.text_max);
                } else {
                    give_text(String::from_utf16_lossy(&tab.0).as_bytes(), item.text as *mut u8, item.text_max);
                }
            }
            if item.mask & 8 != 0 {
                item.lparam = tab.1;
                write(l as *mut TcItem, item);
            }
            1
        }
        TCM_DELETEITEM => {
            let mut map = CONTROLS.lock().unwrap();
            let Some(c) = map.get_mut(&hwnd) else { return 0 };
            if w >= c.tabs.len() {
                return 0;
            }
            c.tabs.remove(w);
            if c.selected >= c.tabs.len() as isize {
                c.selected = c.tabs.len() as isize - 1;
            }
            drop(map);
            repaint(hwnd);
            1
        }
        TCM_DELETEALLITEMS => {
            let mut map = CONTROLS.lock().unwrap();
            let c = map.entry(hwnd).or_default();
            c.tabs.clear();
            c.selected = -1;
            drop(map);
            repaint(hwnd);
            1
        }
        TCM_GETCURSEL => CONTROLS.lock().unwrap().get(&hwnd).map_or(-1, |c| c.selected),
        TCM_SETCURSEL => {
            let idx = w as isize;
            let old = {
                let mut map = CONTROLS.lock().unwrap();
                let c = map.entry(hwnd).or_default();
                let prev = c.selected;
                if idx >= 0 && (idx as usize) < c.tabs.len() {
                    c.selected = idx;
                }
                prev
            };
            repaint(hwnd);
            old
        }
        TCM_GETITEMRECT => {
            let mut cr = Rect::default();
            if l == 0 || GetClientRect(hwnd, &mut cr) == 0 {
                return 0;
            }
            let count = CONTROLS.lock().unwrap().get(&hwnd).map_or(0, |c| c.tabs.len());
            if w >= count {
                return 0;
            }
            *(l as *mut Rect) = tab_rect(w, count, cr.width());
            1
        }
        TCM_ADJUSTRECT => {
            if l == 0 {
                return 0;
            }
            let r = &mut *(l as *mut Rect);
            if w != 0 {
                r.left -= 4;
                r.right += 4;
                r.top -= TAB_HEIGHT + 4;
                r.bottom += 4;
            } else {
                r.left += 4;
                r.right -= 4;
                r.top += TAB_HEIGHT + 4;
                r.bottom -= 4;
            }
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = (l as i16 as i32, (l >> 16) as i16 as i32);
            let mut cr = Rect::default();
            if GetClientRect(hwnd, &mut cr) != 0 && y < TAB_HEIGHT + 2 {
                let (count, cur) = CONTROLS.lock().unwrap().get(&hwnd).map_or((0, -1), |c| (c.tabs.len(), c.selected));
                for i in 0..count {
                    if tab_rect(i, count, cr.width()).contains(x, y) {
                        if i as isize != cur && notify_wm(hwnd, TCN_SELCHANGING) == 0 {
                            CONTROLS.lock().unwrap().entry(hwnd).or_default().selected = i as isize;
                            repaint(hwnd);
                            notify_wm(hwnd, TCN_SELCHANGE);
                        }
                        break;
                    }
                }
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = [0u8; 72];
            let dc = paint::begin_paint(hwnd, ps.as_mut_ptr());
            if dc != 0 {
                if let Some((_, _, r, _, _)) = window_info(hwnd) {
                    gdi32::fill_rect(dc, r, gdi32::system_color_brush(COLOR_3DFACE));
                    let mut body = Rect::new(r.left, r.top + TAB_HEIGHT, r.right, r.bottom);
                    paint::draw_edge(dc, &mut body, 1, 0x080f);
                    let (tabs, sel) = CONTROLS.lock().unwrap()
                        .get(&hwnd).map_or((Vec::new(), -1), |c| (c.tabs.clone(), c.selected));
                    let old_font = setup_dc_font(hwnd, dc);
                    gdi32::set_bk_mode(dc, 1);
                    gdi32::set_text_color(dc, gdi32::swap_color(gdi32::system_color(COLOR_WINDOWTEXT)));
                    for (i, (label, _)) in tabs.iter().enumerate() {
                        let mut tr = tab_rect(i, tabs.len(), r.width());
                        let active = i as isize == sel;
                        if active {
                            tr.top -= 2;
                            tr.bottom += 1;
                            gdi32::fill_rect(dc, tr, gdi32::system_color_brush(COLOR_WINDOW));
                        } else {
                            gdi32::fill_rect(dc, tr, gdi32::system_color_brush(COLOR_3DFACE));
                        }
                        paint::draw_edge(dc, &mut tr, 1, 0x0007); // top, left, right
                        paint::draw_text_w(dc, label, &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                    }
                    gdi32::select_object(dc, old_font);
                }
                paint::end_paint(hwnd, ps.as_ptr());
            }
            0
        }
        _ => procedure::default(hwnd, message, w, l, true),
    }
}

// --- ScrollBar ---

unsafe extern "win64" fn scrollbar_proc(hwnd: Hwnd, message: u32, w: usize, l: isize) -> isize {
    if let Some(res) = common_message(hwnd, message, w, l) {
        return res;
    }
    match message {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = [0u8; 72];
            let dc = paint::begin_paint(hwnd, ps.as_mut_ptr());
            if dc != 0 {
                if let Some((_, _, r, _, _)) = window_info(hwnd) {
                    gdi32::fill_rect(dc, r, gdi32::system_color_brush(COLOR_3DSHADOW));
                }
                paint::end_paint(hwnd, ps.as_ptr());
            }
            0
        }
        _ => procedure::default(hwnd, message, w, l, true),
    }
}
