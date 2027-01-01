//! Menus and keys for their commands. Programs can build and change menus and find everything in them again, and keys
//! send commands. Menus are not drawn: no title bar has one, and a menu that should pop up closes at once.
use super::messages::Msg;
use super::*;
use std::collections::BTreeMap;

api! {
    CreateMenu CreatePopupMenu DestroyMenu GetMenu SetMenu GetSystemMenu DrawMenuBar IsMenu GetSubMenu
    AppendMenuA AppendMenuW InsertMenuA InsertMenuW InsertMenuItemA InsertMenuItemW ModifyMenuA ModifyMenuW
    DeleteMenu RemoveMenu GetMenuItemCount GetMenuItemID GetMenuState GetMenuStringA GetMenuStringW
    GetMenuItemInfoA GetMenuItemInfoW SetMenuItemInfoA SetMenuItemInfoW SetMenuInfo GetMenuInfo
    CheckMenuItem CheckMenuRadioItem EnableMenuItem HiliteMenuItem SetMenuDefaultItem GetMenuDefaultItem
    TrackPopupMenu TrackPopupMenuEx EndMenu GetMenuBarInfo SetMenuItemBitmaps
    CreateAcceleratorTableA CreateAcceleratorTableW DestroyAcceleratorTable TranslateAcceleratorA TranslateAcceleratorW
    TranslateAccelerator TranslateMDISysAccel
}

const MF_BY_POSITION: u32 = 0x400;
const MF_BITMAP: u32 = 4;
const MF_POPUP: u32 = 0x10;
const MF_OWNER_DRAW: u32 = 0x100;
const MF_SEPARATOR: u32 = 0x800;
/// Grayed, disabled, checked, highlighted, and the default item.
const STATES: u32 = 0x1 | 0x2 | 0x8 | 0x80 | 0x1000;
const GRAYED_OR_DISABLED: u32 = 0x3;
const CHECKED: u32 = 8;
const DEFAULT: u32 = 0x1000;
const ERROR_INVALID_MENU_HANDLE: u32 = 1401;
const ERROR_MENU_ITEM_NOT_FOUND: u32 = 1456;

#[derive(Clone, Default)]
struct Item {
    kind: u32,
    state: u32,
    id: u32,
    submenu: Handle,
    text: String,
    /// What the program stored with the item.
    data: usize,
    /// Handles of pictures for checked and unchecked items, and a picture instead of the text.
    pictures: [Handle; 3],
}
#[derive(Default)]
struct Menus {
    last: Handle,
    all: BTreeMap<Handle, Vec<Item>>,
    /// The menus of windows.
    bars: BTreeMap<Hwnd, Handle>,
    accelerators: BTreeMap<Handle, Vec<Accelerator>>,
}
static MENUS: Mutex<Menus> =
    Mutex::new(Menus { last: 0x0300_0000, all: BTreeMap::new(), bars: BTreeMap::new(), accelerators: BTreeMap::new() });

impl Menus {
    fn add(&mut self) -> Handle {
        self.last += 4;
        self.all.insert(self.last, Vec::new());
        self.last
    }
    /// Finds an item by its position or its number. Numbers are also looked for in submenus.
    fn find(&self, menu: Handle, item: u32, by_position: bool) -> Option<(Handle, usize)> {
        let items = self.all.get(&menu)?;
        if by_position {
            return ((item as usize) < items.len()).then_some((menu, item as usize));
        }
        if let Some(i) = items.iter().position(|i| i.id == item && i.submenu == 0) {
            return Some((menu, i));
        }
        items.iter().filter(|i| i.submenu != 0 && i.submenu != menu).find_map(|i| self.find(i.submenu, item, false))
    }
    fn item(&mut self, menu: Handle, item: u32, by_position: bool) -> Option<&mut Item> {
        let (menu, i) = self.find(menu, item, by_position)?;
        self.all.get_mut(&menu)?.get_mut(i)
    }
    /// Puts an item in front of another one, or at the end.
    fn insert(&mut self, menu: Handle, before: u32, by_position: bool, item: Item) -> Bool {
        let place = self.find(menu, before, by_position);
        let (menu, i) = place.unwrap_or((menu, usize::MAX));
        let Some(items) = self.all.get_mut(&menu) else { return fail(ERROR_INVALID_MENU_HANDLE, 0) };
        items.insert(i.min(items.len()), item);
        1
    }
    fn destroy(&mut self, menu: Handle) -> bool {
        let Some(items) = self.all.remove(&menu) else { return false };
        items.iter().filter(|i| i.submenu != 0).for_each(|i| _ = self.destroy(i.submenu));
        true
    }
}
fn menus() -> MutexGuard<'static, Menus> {
    MENUS.lock().unwrap()
}

unsafe extern "win64" fn CreateMenu() -> Handle {
    menus().add()
}
unsafe extern "win64" fn CreatePopupMenu() -> Handle {
    menus().add()
}
unsafe extern "win64" fn DestroyMenu(menu: Handle) -> Bool {
    if menus().destroy(menu) { 1 } else { fail(ERROR_INVALID_MENU_HANDLE, 0) }
}
unsafe extern "win64" fn IsMenu(menu: Handle) -> Bool {
    menus().all.contains_key(&menu) as Bool
}
/// The menu that a program gives to a new window.
pub fn give_to_window(hwnd: Hwnd, menu: Handle) {
    let mut menus = menus();
    if menus.all.contains_key(&menu) {
        menus.bars.insert(hwnd, menu);
    }
}
/// A window takes its menu along when it goes.
pub fn window_is_gone(hwnd: Hwnd) {
    let mut menus = menus();
    if let Some(menu) = menus.bars.remove(&hwnd) {
        menus.destroy(menu);
    }
}
unsafe extern "win64" fn GetMenu(hwnd: Hwnd) -> Handle {
    menus().bars.get(&hwnd).copied().unwrap_or(0)
}
unsafe extern "win64" fn SetMenu(hwnd: Hwnd, menu: Handle) -> Bool {
    let mut menus = menus();
    if menu == 0 {
        menus.bars.remove(&hwnd);
        return 1;
    }
    if !menus.all.contains_key(&menu) {
        return fail(ERROR_INVALID_MENU_HANDLE, 0);
    }
    menus.bars.insert(hwnd, menu);
    gunnlod::once("suttung: menus of windows are not drawn".into());
    1
}
/// Title bars belong to macOS and have no such menu.
unsafe extern "win64" fn GetSystemMenu(_hwnd: Hwnd, _reset: Bool) -> Handle {
    0
}
unsafe extern "win64" fn DrawMenuBar(_hwnd: Hwnd) -> Bool {
    1
}
unsafe extern "win64" fn GetSubMenu(menu: Handle, position: i32) -> Handle {
    menus().item(menu, position as u32, true).map_or(0, |i| i.submenu)
}

/// An item as the older functions describe it. The meaning of `content` depends on the flags.
unsafe fn old_item(flags: u32, id: usize, content: usize, unicode: bool) -> Item {
    let mut item = Item {
        kind: flags & !(STATES | MF_POPUP | MF_BY_POSITION), state: flags & STATES, id: id as u32, ..Item::default()
    };
    if flags & MF_POPUP != 0 {
        item.submenu = id;
    }
    if flags & MF_BITMAP != 0 {
        item.pictures[2] = content;
    } else if flags & MF_OWNER_DRAW != 0 {
        item.data = content;
    } else if flags & MF_SEPARATOR == 0 {
        item.text = string(content, unicode);
    }
    item
}
unsafe fn insert_old(menu: Handle, before: u32, flags: u32, id: usize, content: usize, unicode: bool) -> Bool {
    let item = old_item(flags, id, content, unicode);
    menus().insert(menu, before, flags & MF_BY_POSITION != 0, item)
}
unsafe extern "win64" fn AppendMenuA(menu: Handle, flags: u32, id: usize, content: usize) -> Bool {
    insert_old(menu, u32::MAX, flags | MF_BY_POSITION, id, content, false)
}
unsafe extern "win64" fn AppendMenuW(menu: Handle, flags: u32, id: usize, content: usize) -> Bool {
    insert_old(menu, u32::MAX, flags | MF_BY_POSITION, id, content, true)
}
unsafe extern "win64" fn InsertMenuA(menu: Handle, before: u32, flags: u32, id: usize, content: usize) -> Bool {
    insert_old(menu, before, flags, id, content, false)
}
unsafe extern "win64" fn InsertMenuW(menu: Handle, before: u32, flags: u32, id: usize, content: usize) -> Bool {
    insert_old(menu, before, flags, id, content, true)
}
unsafe fn modify(menu: Handle, which: u32, flags: u32, id: usize, content: usize, unicode: bool) -> Bool {
    let new = old_item(flags, id, content, unicode);
    match menus().item(menu, which, flags & MF_BY_POSITION != 0) {
        Some(item) => *item = new,
        None => return fail(ERROR_MENU_ITEM_NOT_FOUND, 0),
    }
    1
}
unsafe extern "win64" fn ModifyMenuA(menu: Handle, which: u32, flags: u32, id: usize, content: usize) -> Bool {
    modify(menu, which, flags, id, content, false)
}
unsafe extern "win64" fn ModifyMenuW(menu: Handle, which: u32, flags: u32, id: usize, content: usize) -> Bool {
    modify(menu, which, flags, id, content, true)
}
/// Takes an item out. Only DeleteMenu also destroys its submenu.
fn take_out(menu: Handle, which: u32, flags: u32, with_submenu: bool) -> Bool {
    let mut menus = menus();
    let Some((menu, i)) = menus.find(menu, which, flags & MF_BY_POSITION != 0) else {
        return fail(ERROR_MENU_ITEM_NOT_FOUND, 0);
    };
    let item = menus.all.get_mut(&menu).unwrap().remove(i);
    if with_submenu && item.submenu != 0 {
        menus.destroy(item.submenu);
    }
    1
}
unsafe extern "win64" fn DeleteMenu(menu: Handle, which: u32, flags: u32) -> Bool {
    take_out(menu, which, flags, true)
}
unsafe extern "win64" fn RemoveMenu(menu: Handle, which: u32, flags: u32) -> Bool {
    take_out(menu, which, flags, false)
}
unsafe extern "win64" fn GetMenuItemCount(menu: Handle) -> i32 {
    menus().all.get(&menu).map_or_else(|| fail(ERROR_INVALID_MENU_HANDLE, -1), |items| items.len() as i32)
}
unsafe extern "win64" fn GetMenuItemID(menu: Handle, position: i32) -> u32 {
    menus().item(menu, position as u32, true).filter(|i| i.submenu == 0).map_or(u32::MAX, |i| i.id)
}
/// For a submenu the second byte is the number of its items.
unsafe extern "win64" fn GetMenuState(menu: Handle, which: u32, flags: u32) -> u32 {
    let mut menus = menus();
    let Some(item) = menus.item(menu, which, flags & MF_BY_POSITION != 0).cloned() else { return u32::MAX };
    let state = item.kind | item.state;
    match menus.all.get(&item.submenu) {
        Some(items) => state & 0xff | MF_POPUP | (items.len() as u32 & 0xff) << 8,
        None => state,
    }
}
fn text_of(menu: Handle, which: u32, flags: u32) -> Option<String> {
    menus().item(menu, which, flags & MF_BY_POSITION != 0).map(|i| i.text.clone())
}
/// Gives the length when there is no room at all.
unsafe fn give_item_text<T: std::marker::Copy + Default>(text: &[T], out: *mut T, room: i32) -> i32 {
    if out.is_null() || room == 0 { text.len() as i32 } else { give_text(text, out, room) }
}
unsafe extern "win64" fn GetMenuStringA(menu: Handle, which: u32, out: *mut u8, room: i32, flags: u32) -> i32 {
    text_of(menu, which, flags).map_or(0, |t| give_item_text(t.as_bytes(), out, room))
}
unsafe extern "win64" fn GetMenuStringW(menu: Handle, which: u32, out: *mut u16, room: i32, flags: u32) -> i32 {
    text_of(menu, which, flags).map_or(0, |t| give_item_text(&t.encode_utf16().collect::<Vec<_>>(), out, room))
}

/// MENUITEMINFO. Programs for old versions of Windows leave out the last field.
#[repr(C)]
struct ItemInfo {
    size: u32,
    mask: u32,
    kind: u32,
    state: u32,
    id: u32,
    submenu: Handle,
    checked: Handle,
    unchecked: Handle,
    data: usize,
    text: usize,
    len: u32,
    picture: Handle,
}
narrow::sized_shape!(ItemInfo { size: u32, mask: u32, kind: u32, state: u32, id: u32, submenu: Handle, checked: Handle,
    unchecked: Handle, data: usize, text: usize, len: u32, picture: Handle });
const WITH_STATE: u32 = 1;
const WITH_ID: u32 = 2;
const WITH_SUBMENU: u32 = 4;
const WITH_CHECK_MARKS: u32 = 8;
const WITH_KIND_AND_TEXT: u32 = 0x10;
const WITH_DATA: u32 = 0x20;
const WITH_TEXT: u32 = 0x40;
const WITH_PICTURE: u32 = 0x80;
const WITH_KIND: u32 = 0x100;

unsafe fn apply(item: &mut Item, info: &ItemInfo, unicode: bool) {
    let has = |what| info.mask & what != 0;
    if has(WITH_KIND | WITH_KIND_AND_TEXT) {
        item.kind = info.kind;
    }
    if has(WITH_STATE) {
        item.state = info.state;
    }
    if has(WITH_ID) {
        item.id = info.id;
    }
    if has(WITH_SUBMENU) {
        item.submenu = info.submenu;
    }
    if has(WITH_CHECK_MARKS) {
        item.pictures[..2].copy_from_slice(&[info.checked, info.unchecked]);
    }
    if has(WITH_DATA) {
        item.data = info.data;
    }
    if has(WITH_PICTURE) {
        item.pictures[2] = info.picture;
    }
    let is_text = info.kind & (MF_BITMAP | MF_SEPARATOR | MF_OWNER_DRAW) == 0;
    if has(WITH_TEXT) || has(WITH_KIND_AND_TEXT) && is_text {
        item.text = string(info.text, unicode);
    }
}
unsafe fn insert_item(menu: Handle, before: u32, by_position: Bool, info: *const ItemInfo, unicode: bool) -> Bool {
    let mut item = Item::default();
    apply(&mut item, &*info, unicode);
    menus().insert(menu, before, by_position != 0, item)
}
unsafe extern "win64" fn InsertMenuItemA(menu: Handle, before: u32, by_position: Bool, info: *const ItemInfo) -> Bool {
    insert_item(menu, before, by_position, info, false)
}
unsafe extern "win64" fn InsertMenuItemW(menu: Handle, before: u32, by_position: Bool, info: *const ItemInfo) -> Bool {
    insert_item(menu, before, by_position, info, true)
}
unsafe fn set_item(menu: Handle, which: u32, by_position: Bool, info: *const ItemInfo, unicode: bool) -> Bool {
    match menus().item(menu, which, by_position != 0) {
        Some(item) => apply(item, &*info, unicode),
        None => return fail(ERROR_MENU_ITEM_NOT_FOUND, 0),
    }
    1
}
unsafe extern "win64" fn SetMenuItemInfoA(menu: Handle, which: u32, by_position: Bool, info: *const ItemInfo) -> Bool {
    set_item(menu, which, by_position, info, false)
}
unsafe extern "win64" fn SetMenuItemInfoW(menu: Handle, which: u32, by_position: Bool, info: *const ItemInfo) -> Bool {
    set_item(menu, which, by_position, info, true)
}
unsafe fn get_item(menu: Handle, which: u32, by_position: Bool, out: *mut ItemInfo, unicode: bool) -> Bool {
    let Some(item) = menus().item(menu, which, by_position != 0).cloned() else {
        return fail(ERROR_MENU_ITEM_NOT_FOUND, 0);
    };
    let out = &mut *out;
    let has = |what| out.mask & what != 0;
    let wants_text = has(WITH_TEXT | WITH_KIND_AND_TEXT);
    if has(WITH_KIND | WITH_KIND_AND_TEXT) {
        out.kind = item.kind;
    }
    if has(WITH_STATE) {
        out.state = item.state;
    }
    if has(WITH_ID) {
        out.id = item.id;
    }
    if has(WITH_SUBMENU) {
        out.submenu = item.submenu;
    }
    if has(WITH_CHECK_MARKS) {
        [out.checked, out.unchecked] = [item.pictures[0], item.pictures[1]];
    }
    if has(WITH_DATA) {
        out.data = item.data;
    }
    if has(WITH_PICTURE) {
        out.picture = item.pictures[2];
    }
    if wants_text {
        let room = out.len as i32;
        out.len = if out.text == 0 {
            if unicode { item.text.encode_utf16().count() as u32 } else { item.text.len() as u32 }
        } else if unicode {
            give_text(&item.text.encode_utf16().collect::<Vec<_>>(), out.text as *mut u16, room) as u32
        } else {
            give_text(item.text.as_bytes(), out.text as *mut u8, room) as u32
        };
    }
    1
}
unsafe extern "win64" fn GetMenuItemInfoA(menu: Handle, which: u32, by_position: Bool, out: *mut ItemInfo) -> Bool {
    get_item(menu, which, by_position, out, false)
}
unsafe extern "win64" fn GetMenuItemInfoW(menu: Handle, which: u32, by_position: Bool, out: *mut ItemInfo) -> Bool {
    get_item(menu, which, by_position, out, true)
}
/// These describe how a whole menu looks.
unsafe extern "win64" fn SetMenuInfo(menu: Handle, _info: usize) -> Bool {
    IsMenu(menu)
}
unsafe extern "win64" fn GetMenuInfo(_menu: Handle, _out: usize) -> Bool {
    fail(ERROR_INVALID_PARAMETER, 0)
}

/// Changes some bits of the state and returns what they were.
fn change_state(menu: Handle, which: u32, flags: u32, bits: u32) -> u32 {
    let mut menus = menus();
    let Some(item) = menus.item(menu, which, flags & MF_BY_POSITION != 0) else { return u32::MAX };
    let before = item.state & bits;
    item.state = item.state & !bits | flags & bits;
    before
}
unsafe extern "win64" fn CheckMenuItem(menu: Handle, which: u32, flags: u32) -> u32 {
    change_state(menu, which, flags, CHECKED)
}
unsafe extern "win64" fn EnableMenuItem(menu: Handle, which: u32, flags: u32) -> Bool {
    change_state(menu, which, flags, GRAYED_OR_DISABLED) as Bool
}
unsafe extern "win64" fn HiliteMenuItem(_hwnd: Hwnd, menu: Handle, which: u32, flags: u32) -> Bool {
    (change_state(menu, which, flags, 0x80) != u32::MAX) as Bool
}
unsafe extern "win64" fn CheckMenuRadioItem(menu: Handle, first: u32, last: u32, checked: u32, flags: u32) -> Bool {
    const RADIO: u32 = 0x200;
    let mut menus = menus();
    let mut is_found = false;
    for which in first..=last.min(first.saturating_add(0xffff)) {
        let Some(item) = menus.item(menu, which, flags & MF_BY_POSITION != 0) else { continue };
        item.state &= !CHECKED;
        if which == checked {
            item.state |= CHECKED;
            item.kind |= RADIO;
            is_found = true;
        }
    }
    is_found as Bool
}
unsafe extern "win64" fn SetMenuDefaultItem(menu: Handle, which: u32, by_position: u32) -> Bool {
    let mut menus = menus();
    let Some(items) = menus.all.get_mut(&menu) else { return fail(ERROR_INVALID_MENU_HANDLE, 0) };
    for (i, item) in items.iter_mut().enumerate() {
        let is_it = if by_position != 0 { i as u32 == which } else { item.id == which };
        item.state = item.state & !DEFAULT | if is_it { DEFAULT } else { 0 };
    }
    1
}
unsafe extern "win64" fn GetMenuDefaultItem(menu: Handle, by_position: u32, _flags: u32) -> u32 {
    let menus = menus();
    let found = menus.all.get(&menu).and_then(|items| items.iter().enumerate().find(|(_, i)| i.state & DEFAULT != 0));
    found.map_or(u32::MAX, |(i, item)| if by_position != 0 { i as u32 } else { item.id })
}
unsafe extern "win64" fn SetMenuItemBitmaps(
    menu: Handle, which: u32, flags: u32, unchecked: Handle, checked: Handle,
) -> Bool {
    match menus().item(menu, which, flags & MF_BY_POSITION != 0) {
        Some(item) => item.pictures[..2].copy_from_slice(&[checked, unchecked]),
        None => return fail(ERROR_MENU_ITEM_NOT_FOUND, 0),
    }
    1
}
/// Nothing was chosen, as if the person had clicked somewhere else.
unsafe extern "win64" fn TrackPopupMenuEx(
    menu: Handle, _flags: u32, _x: i32, _y: i32, _hwnd: Hwnd, _more: usize,
) -> Bool {
    if IsMenu(menu) == 0 {
        return fail(ERROR_INVALID_MENU_HANDLE, 0);
    }
    gunnlod::once("suttung: menus that pop up are not supported yet".into());
    0
}
unsafe extern "win64" fn TrackPopupMenu(
    menu: Handle, flags: u32, x: i32, y: i32, _reserved: i32, hwnd: Hwnd, _r: *const Rect,
) -> Bool {
    TrackPopupMenuEx(menu, flags, x, y, hwnd, 0)
}
unsafe extern "win64" fn EndMenu() -> Bool {
    1
}
unsafe extern "win64" fn GetMenuBarInfo(_hwnd: Hwnd, _object: i32, _item: i32, _out: usize) -> Bool {
    fail(ERROR_INVALID_MENU_HANDLE, 0)
}

// --- Keys for commands ---

/// ACCEL
#[repr(C)]
#[derive(Clone, std::marker::Copy)]
struct Accelerator {
    flags: u8,
    key: u16,
    command: u16,
}
narrow::same!(Accelerator);
unsafe extern "win64" fn CreateAcceleratorTableA(list: *const Accelerator, count: i32) -> Handle {
    if list.is_null() || count <= 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    let list = std::slice::from_raw_parts(list, count as usize).to_vec();
    let mut menus = menus();
    menus.last += 4;
    let handle = menus.last;
    menus.accelerators.insert(handle, list);
    handle
}
unsafe extern "win64" fn CreateAcceleratorTableW(list: *const Accelerator, count: i32) -> Handle {
    CreateAcceleratorTableA(list, count)
}
unsafe extern "win64" fn DestroyAcceleratorTable(table: Handle) -> Bool {
    menus().accelerators.remove(&table).is_some() as Bool
}
/// Turns a key into WM_COMMAND if the table has it. The window gets the command before this returns.
unsafe extern "win64" fn TranslateAcceleratorW(hwnd: Hwnd, table: Handle, m: *const Msg) -> i32 {
    const WM_KEYDOWN: u32 = 0x100;
    const WM_CHAR: u32 = 0x102;
    const WM_SYSKEYDOWN: u32 = 0x104;
    const WM_SYSCHAR: u32 = 0x106;
    const WM_COMMAND: u32 = 0x111;
    const IS_KEY: u8 = 1;
    const FROM_ACCELERATOR: usize = 1 << 16;
    let m = &*m;
    let is_key = match m.message {
        WM_KEYDOWN | WM_SYSKEYDOWN => true,
        WM_CHAR | WM_SYSCHAR => false,
        _ => return 0,
    };
    let Some(list) = menus().accelerators.get(&table).cloned() else { return 0 };
    // Shift, control and alt, as they are in the flags.
    const KEYS: [(i32, u8); 3] = [(0x10, 4), (0x11, 8), (0x12, 0x10)];
    let held: u8 = KEYS.iter().filter(|(code, _)| input::is_held(*code)).map(|(_, flag)| flag).sum();
    let fits = |a: &&Accelerator| {
        let same_kind = (a.flags & IS_KEY != 0) == is_key;
        // A character already contains shift and control.
        let same_keys = if is_key { a.flags & 0x1c == held } else { a.flags & 0x10 == held & 0x10 };
        same_kind && same_keys && usize::from(a.key) == m.w
    };
    let Some(command) = list.iter().find(fits).map(|a| a.command) else { return 0 };
    let bar = GetMenu(hwnd);
    let is_off = menus().item(bar, command.into(), false).is_some_and(|i| i.state & GRAYED_OR_DISABLED != 0);
    if !is_off {
        send(hwnd, WM_COMMAND, usize::from(command) | FROM_ACCELERATOR, 0, true);
    }
    1
}
unsafe extern "win64" fn TranslateAcceleratorA(hwnd: Hwnd, table: Handle, m: *const Msg) -> i32 {
    TranslateAcceleratorW(hwnd, table, m)
}
unsafe extern "win64" fn TranslateAccelerator(hwnd: Hwnd, table: Handle, m: *const Msg) -> i32 {
    TranslateAcceleratorW(hwnd, table, m)
}
unsafe extern "win64" fn TranslateMDISysAccel(_hwnd: Hwnd, _m: *const Msg) -> Bool {
    0
}
