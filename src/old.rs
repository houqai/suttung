//! Functions that older programs import, and mostly never call: printers, metafiles, dialogs for files and colours,
//! joysticks, media control, and arrays of COM. What does not exist here answers as a computer without it would.
#![allow(non_snake_case)]
use crate::kernel32::{fail, Bool, ERROR_INVALID_HANDLE};
use crate::modules::{api, Handle};
use crate::ole32::Value;
use crate::sys;
use gunnlod::once;

// --- gdi32 ---

api! { lookup_gdi:
    UnrealizeObject StartDocA StartDocW StartPage EndPage EndDoc AbortDoc SetAbortProc Escape ExtEscape
    CreateMetaFileA CreateMetaFileW CloseMetaFile DeleteMetaFile PlayMetaFile GetMetaFileA GetMetaFileW
    GetMetaFileBitsEx SetMetaFileBitsEx CopyMetaFileA CopyMetaFileW
    CreateEnhMetaFileA CreateEnhMetaFileW CloseEnhMetaFile DeleteEnhMetaFile PlayEnhMetaFile CopyEnhMetaFileA
    CopyEnhMetaFileW GetEnhMetaFileA GetEnhMetaFileW GetEnhMetaFileBits SetEnhMetaFileBits GetEnhMetaFileHeader
    GetEnhMetaFilePaletteEntries GetWinMetaFileBits SetWinMetaFileBits EnumEnhMetaFile
    GetPaletteEntries SetPaletteEntries GetNearestPaletteIndex ResizePalette AnimatePalette CreateHalftonePalette
    UpdateColors GetSystemPaletteUse SetSystemPaletteUse
}
unsafe extern "win64" fn UnrealizeObject(_object: Handle) -> Bool {
    1
}
/// Nothing can be printed. Negative numbers are errors, and there is no printer that a program could have opened.
const SP_ERROR: i32 = -1;
unsafe extern "win64" fn StartDocA(_dc: Handle, _info: usize) -> i32 {
    SP_ERROR
}
unsafe extern "win64" fn StartDocW(_dc: Handle, _info: usize) -> i32 {
    SP_ERROR
}
unsafe extern "win64" fn StartPage(_dc: Handle) -> i32 {
    SP_ERROR
}
unsafe extern "win64" fn EndPage(_dc: Handle) -> i32 {
    SP_ERROR
}
unsafe extern "win64" fn EndDoc(_dc: Handle) -> i32 {
    SP_ERROR
}
unsafe extern "win64" fn AbortDoc(_dc: Handle) -> i32 {
    SP_ERROR
}
unsafe extern "win64" fn SetAbortProc(_dc: Handle, _function: usize) -> i32 {
    SP_ERROR
}
unsafe extern "win64" fn Escape(_dc: Handle, _what: i32, _len: i32, _data: usize, _out: usize) -> i32 {
    0 // not supported
}
unsafe extern "win64" fn ExtEscape(_dc: Handle, _what: i32, _len: i32, _data: usize, _room: i32, _out: usize) -> i32 {
    0
}

// Metafiles are recorded drawings. Nobody can make one here, so there are none to work with.
fn no_metafile() -> usize {
    once("suttung: recorded drawings (metafiles) are not supported".into());
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn CreateMetaFileA(_file: usize) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn CreateMetaFileW(_file: usize) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn CloseMetaFile(_dc: Handle) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn DeleteMetaFile(_file: Handle) -> Bool {
    0
}
unsafe extern "win64" fn PlayMetaFile(_dc: Handle, _file: Handle) -> Bool {
    no_metafile() as Bool
}
unsafe extern "win64" fn GetMetaFileA(_name: usize) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn GetMetaFileW(_name: usize) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn GetMetaFileBitsEx(_file: Handle, _room: u32, _out: usize) -> u32 {
    no_metafile() as u32
}
unsafe extern "win64" fn SetMetaFileBitsEx(_len: u32, _data: usize) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn CopyMetaFileA(_file: Handle, _name: usize) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn CopyMetaFileW(_file: Handle, _name: usize) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn CreateEnhMetaFileA(_dc: Handle, _file: usize, _r: usize, _description: usize) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn CreateEnhMetaFileW(_dc: Handle, _file: usize, _r: usize, _description: usize) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn CloseEnhMetaFile(_dc: Handle) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn DeleteEnhMetaFile(_file: Handle) -> Bool {
    0
}
unsafe extern "win64" fn PlayEnhMetaFile(_dc: Handle, _file: Handle, _r: usize) -> Bool {
    no_metafile() as Bool
}
unsafe extern "win64" fn CopyEnhMetaFileA(_file: Handle, _name: usize) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn CopyEnhMetaFileW(_file: Handle, _name: usize) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn GetEnhMetaFileA(_name: usize) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn GetEnhMetaFileW(_name: usize) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn GetEnhMetaFileBits(_file: Handle, _room: u32, _out: usize) -> u32 {
    no_metafile() as u32
}
unsafe extern "win64" fn SetEnhMetaFileBits(_len: u32, _data: usize) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn GetEnhMetaFileHeader(_file: Handle, _room: u32, _out: usize) -> u32 {
    no_metafile() as u32
}
unsafe extern "win64" fn GetEnhMetaFilePaletteEntries(_file: Handle, _room: u32, _out: usize) -> u32 {
    no_metafile() as u32
}
unsafe extern "win64" fn GetWinMetaFileBits(_file: Handle, _room: u32, _out: usize, _mode: i32, _dc: Handle) -> u32 {
    no_metafile() as u32
}
unsafe extern "win64" fn SetWinMetaFileBits(_len: u32, _data: usize, _dc: Handle, _picture: usize) -> Handle {
    no_metafile()
}
unsafe extern "win64" fn EnumEnhMetaFile(_dc: Handle, _file: Handle, _f: usize, _parameter: usize, _r: usize) -> Bool {
    no_metafile() as Bool
}

// Screens with all colours have no palettes.
unsafe extern "win64" fn GetPaletteEntries(_palette: Handle, _first: u32, _count: u32, _out: usize) -> u32 {
    0
}
unsafe extern "win64" fn SetPaletteEntries(_palette: Handle, _first: u32, _count: u32, _entries: usize) -> u32 {
    0
}
unsafe extern "win64" fn GetNearestPaletteIndex(_palette: Handle, _color: u32) -> u32 {
    u32::MAX
}
unsafe extern "win64" fn ResizePalette(_palette: Handle, _count: u32) -> Bool {
    0
}
unsafe extern "win64" fn AnimatePalette(_palette: Handle, _first: u32, _count: u32, _entries: usize) -> Bool {
    0
}
unsafe extern "win64" fn CreateHalftonePalette(_dc: Handle) -> Handle {
    0
}
unsafe extern "win64" fn UpdateColors(_dc: Handle) -> Bool {
    1
}
unsafe extern "win64" fn GetSystemPaletteUse(_dc: Handle) -> u32 {
    0 // no palette
}
unsafe extern "win64" fn SetSystemPaletteUse(_dc: Handle, _use: u32) -> u32 {
    0
}

// --- user32 and mpr ---

api! { lookup_user: WinHelpA WinHelpW DefFrameProcA DefFrameProcW DefMDIChildProcA DefMDIChildProcW }
unsafe extern "win64" fn WinHelpA(_hwnd: usize, _file: usize, _command: u32, _data: usize) -> Bool {
    0
}
unsafe extern "win64" fn WinHelpW(_hwnd: usize, _file: usize, _command: u32, _data: usize) -> Bool {
    0
}
// Windows with documents inside. The ordinary behaviour is enough for programs that only could have them.
unsafe extern "win64" fn DefFrameProcA(hwnd: usize, _client: usize, message: u32, w: usize, l: isize) -> isize {
    crate::user32::procedure::DefWindowProcA(hwnd, message, w, l)
}
unsafe extern "win64" fn DefFrameProcW(hwnd: usize, _client: usize, message: u32, w: usize, l: isize) -> isize {
    crate::user32::procedure::DefWindowProcW(hwnd, message, w, l)
}
unsafe extern "win64" fn DefMDIChildProcA(hwnd: usize, message: u32, w: usize, l: isize) -> isize {
    crate::user32::procedure::DefWindowProcA(hwnd, message, w, l)
}
unsafe extern "win64" fn DefMDIChildProcW(hwnd: usize, message: u32, w: usize, l: isize) -> isize {
    crate::user32::procedure::DefWindowProcW(hwnd, message, w, l)
}

api! { lookup_network_drives:
    WNetGetConnectionA WNetGetConnectionW WNetOpenEnumA WNetOpenEnumW WNetCloseEnum WNetGetUniversalNameA
    WNetGetUniversalNameW
}
const ERROR_NOT_CONNECTED: u32 = 2250;
const ERROR_NO_NETWORK: u32 = 1222;
unsafe extern "win64" fn WNetGetConnectionA(_drive: usize, _out: usize, _len: usize) -> u32 {
    ERROR_NOT_CONNECTED
}
unsafe extern "win64" fn WNetGetConnectionW(_drive: usize, _out: usize, _len: usize) -> u32 {
    ERROR_NOT_CONNECTED
}
unsafe extern "win64" fn WNetOpenEnumA(_scope: u32, _kind: u32, _usage: u32, _from: usize, _out: usize) -> u32 {
    ERROR_NO_NETWORK
}
unsafe extern "win64" fn WNetOpenEnumW(_scope: u32, _kind: u32, _usage: u32, _from: usize, _out: usize) -> u32 {
    ERROR_NO_NETWORK
}
unsafe extern "win64" fn WNetCloseEnum(_handle: Handle) -> u32 {
    ERROR_INVALID_HANDLE
}
unsafe extern "win64" fn WNetGetUniversalNameA(_path: usize, _level: u32, _out: usize, _len: usize) -> u32 {
    ERROR_NOT_CONNECTED
}
unsafe extern "win64" fn WNetGetUniversalNameW(_path: usize, _level: u32, _out: usize, _len: usize) -> u32 {
    ERROR_NOT_CONNECTED
}

// --- winspool.drv: there are no printers ---

api! { lookup_printers:
    OpenPrinterA OpenPrinterW ClosePrinter EnumPrintersA EnumPrintersW DocumentPropertiesA DocumentPropertiesW
    GetDefaultPrinterA GetDefaultPrinterW DeviceCapabilitiesA DeviceCapabilitiesW GetPrinterA GetPrinterW
}
const ERROR_INVALID_PRINTER_NAME: u32 = 1801;
const ERROR_FILE_NOT_FOUND: u32 = 2;
unsafe extern "win64" fn OpenPrinterA(_name: usize, out: *mut Handle, _defaults: usize) -> Bool {
    if !out.is_null() {
        *out = 0;
    }
    fail(ERROR_INVALID_PRINTER_NAME, 0)
}
unsafe extern "win64" fn OpenPrinterW(name: usize, out: *mut Handle, defaults: usize) -> Bool {
    OpenPrinterA(name, out, defaults)
}
unsafe extern "win64" fn ClosePrinter(_printer: Handle) -> Bool {
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn EnumPrintersA(
    _flags: u32, _name: usize, _level: u32, _out: usize, _room: u32, needed: *mut u32, count: *mut u32,
) -> Bool {
    for out in [needed, count] {
        if !out.is_null() {
            *out = 0;
        }
    }
    1
}
unsafe extern "win64" fn EnumPrintersW(
    flags: u32, name: usize, level: u32, out: usize, room: u32, needed: *mut u32, count: *mut u32,
) -> Bool {
    EnumPrintersA(flags, name, level, out, room, needed, count)
}
unsafe extern "win64" fn DocumentPropertiesA(
    _hwnd: usize, _printer: Handle, _name: usize, _out: usize, _in: usize, _mode: u32,
) -> i32 {
    -1
}
unsafe extern "win64" fn DocumentPropertiesW(
    _hwnd: usize, _printer: Handle, _name: usize, _out: usize, _in: usize, _mode: u32,
) -> i32 {
    -1
}
unsafe extern "win64" fn GetDefaultPrinterA(_out: usize, _len: usize) -> Bool {
    fail(ERROR_FILE_NOT_FOUND, 0)
}
unsafe extern "win64" fn GetDefaultPrinterW(_out: usize, _len: usize) -> Bool {
    fail(ERROR_FILE_NOT_FOUND, 0)
}
unsafe extern "win64" fn DeviceCapabilitiesA(_name: usize, _port: usize, _what: u16, _out: usize, _mode: usize) -> i32 {
    -1
}
unsafe extern "win64" fn DeviceCapabilitiesW(_name: usize, _port: usize, _what: u16, _out: usize, _mode: usize) -> i32 {
    -1
}
unsafe extern "win64" fn GetPrinterA(_printer: Handle, _level: u32, _out: usize, _room: u32, _needed: usize) -> Bool {
    fail(ERROR_INVALID_HANDLE, 0)
}
unsafe extern "win64" fn GetPrinterW(_printer: Handle, _level: u32, _out: usize, _room: u32, _needed: usize) -> Bool {
    fail(ERROR_INVALID_HANDLE, 0)
}

// --- comdlg32 and oledlg: all dialogs look as if they were cancelled ---

api! { lookup_dialogs:
    GetOpenFileNameA GetOpenFileNameW GetSaveFileNameA GetSaveFileNameW ChooseColorA ChooseColorW ChooseFontA ChooseFontW
    PrintDlgA PrintDlgW PageSetupDlgA PageSetupDlgW FindTextA FindTextW ReplaceTextA ReplaceTextW CommDlgExtendedError
    OleUIObjectPropertiesA OleUIObjectPropertiesW
}
fn cancelled(what: &str) -> Bool {
    once(format!("suttung: the dialog {what} is not supported and counts as cancelled"));
    0
}
unsafe extern "win64" fn GetOpenFileNameA(_options: usize) -> Bool {
    cancelled("for opening files")
}
unsafe extern "win64" fn GetOpenFileNameW(_options: usize) -> Bool {
    cancelled("for opening files")
}
unsafe extern "win64" fn GetSaveFileNameA(_options: usize) -> Bool {
    cancelled("for saving files")
}
unsafe extern "win64" fn GetSaveFileNameW(_options: usize) -> Bool {
    cancelled("for saving files")
}
unsafe extern "win64" fn ChooseColorA(_options: usize) -> Bool {
    cancelled("for colours")
}
unsafe extern "win64" fn ChooseColorW(_options: usize) -> Bool {
    cancelled("for colours")
}
unsafe extern "win64" fn ChooseFontA(_options: usize) -> Bool {
    cancelled("for fonts")
}
unsafe extern "win64" fn ChooseFontW(_options: usize) -> Bool {
    cancelled("for fonts")
}
unsafe extern "win64" fn PrintDlgA(_options: usize) -> Bool {
    cancelled("for printing")
}
unsafe extern "win64" fn PrintDlgW(_options: usize) -> Bool {
    cancelled("for printing")
}
unsafe extern "win64" fn PageSetupDlgA(_options: usize) -> Bool {
    cancelled("for pages")
}
unsafe extern "win64" fn PageSetupDlgW(_options: usize) -> Bool {
    cancelled("for pages")
}
unsafe extern "win64" fn FindTextA(_options: usize) -> usize {
    cancelled("for finding") as usize
}
unsafe extern "win64" fn FindTextW(_options: usize) -> usize {
    cancelled("for finding") as usize
}
unsafe extern "win64" fn ReplaceTextA(_options: usize) -> usize {
    cancelled("for replacing") as usize
}
unsafe extern "win64" fn ReplaceTextW(_options: usize) -> usize {
    cancelled("for replacing") as usize
}
/// 0 means that the person has cancelled the last dialog.
unsafe extern "win64" fn CommDlgExtendedError() -> u32 {
    0
}
const OLEUI_CANCEL: u32 = 2;
unsafe extern "win64" fn OleUIObjectPropertiesA(_options: usize) -> u32 {
    OLEUI_CANCEL
}
unsafe extern "win64" fn OleUIObjectPropertiesW(_options: usize) -> u32 {
    OLEUI_CANCEL
}

// --- winmm: media control, short sounds and joysticks ---

api! { lookup_media:
    mciSendCommandA mciSendCommandW mciSendStringA mciSendStringW mciGetErrorStringA mciGetErrorStringW mciGetDeviceIDA
    mciGetDeviceIDW sndPlaySoundA sndPlaySoundW
    joyGetNumDevs joyGetPos joyGetPosEx joyGetDevCapsA joyGetDevCapsW joySetCapture joyReleaseCapture joySetThreshold
    joyGetThreshold PlaySoundA PlaySoundW
    mixerGetNumDevs mixerOpen mixerClose mixerGetDevCapsA mixerGetDevCapsW mixerGetLineInfoA mixerGetLineInfoW
    mixerGetLineControlsA mixerGetLineControlsW mixerGetControlDetailsA mixerGetControlDetailsW mixerSetControlDetails mixerGetID
    auxGetNumDevs auxGetDevCapsA auxGetDevCapsW auxGetVolume auxSetVolume
    midiOutGetNumDevs midiOutGetDevCapsA midiOutGetDevCapsW midiOutOpen midiOutClose midiOutReset midiOutShortMsg midiOutLongMsg
    midiOutPrepareHeader midiOutUnprepareHeader midiOutSetVolume midiOutGetVolume midiStreamOpen midiStreamClose
    midiInGetNumDevs midiInGetDevCapsA midiInGetDevCapsW midiInOpen midiInClose midiInStart midiInStop midiInReset
    midiInPrepareHeader midiInUnprepareHeader midiInAddBuffer
}
/// There is no device for discs, films and MIDI music.
const MCIERR_CANNOT_LOAD_DRIVER: u32 = 266;
fn no_media() -> u32 {
    once("suttung: the media control interface (MCI) is not supported".into());
    MCIERR_CANNOT_LOAD_DRIVER
}
unsafe extern "win64" fn mciSendCommandA(_device: u32, _message: u32, _flags: usize, _parameter: usize) -> u32 {
    no_media()
}
unsafe extern "win64" fn mciSendCommandW(_device: u32, _message: u32, _flags: usize, _parameter: usize) -> u32 {
    no_media()
}
unsafe extern "win64" fn mciSendStringA(_command: usize, out: *mut u8, room: u32, _hwnd: usize) -> u32 {
    if !out.is_null() && room > 0 {
        *out = 0;
    }
    no_media()
}
unsafe extern "win64" fn mciSendStringW(_command: usize, out: *mut u16, room: u32, _hwnd: usize) -> u32 {
    if !out.is_null() && room > 0 {
        *out = 0;
    }
    no_media()
}
const NO_DRIVER: &str = "The driver for this device cannot be loaded.";
unsafe fn give<T: Copy + Default>(text: impl Iterator<Item = T>, out: *mut T, room: u32) -> Bool {
    if out.is_null() || room == 0 {
        return 0;
    }
    let mut at = 0;
    for c in text.take(room as usize - 1) {
        *out.add(at) = c;
        at += 1;
    }
    *out.add(at) = T::default();
    1
}
unsafe extern "win64" fn mciGetErrorStringA(_code: u32, out: *mut u8, room: u32) -> Bool {
    give(NO_DRIVER.bytes(), out, room)
}
unsafe extern "win64" fn mciGetErrorStringW(_code: u32, out: *mut u16, room: u32) -> Bool {
    give(NO_DRIVER.encode_utf16(), out, room)
}
unsafe extern "win64" fn mciGetDeviceIDA(_name: usize) -> u32 {
    0
}
unsafe extern "win64" fn mciGetDeviceIDW(_name: usize) -> u32 {
    0
}

/// Plays a short sound, which ends the one before. None stops it.
unsafe fn play_sound(wave: Option<Vec<u8>>, is_silence: bool, flags: u32) -> Bool {
    const ASYNC: u32 = 1;
    const LOOP: u32 = 8;
    const NO_STOP: u32 = 0x10;
    static PLAYING: std::sync::Mutex<u32> = std::sync::Mutex::new(0);
    use crate::dsound::mixer;
    let mut playing = PLAYING.lock().unwrap();
    if flags & NO_STOP != 0 && mixer::with(*playing, |v| v.is_playing) == Some(true) {
        return 0;
    }
    mixer::remove(std::mem::take(&mut *playing));
    let Some(mut voice) = wave.and_then(|w| crate::dmusic::segment::read_wave(&w)) else { return is_silence as Bool };
    if !mixer::has_device() {
        return 0;
    }
    voice.play(flags & LOOP != 0 && flags & ASYNC != 0);
    let id = mixer::add(voice);
    *playing = id;
    mixer::start();
    drop(playing);
    if flags & ASYNC == 0 {
        let _blocking = crate::thread::Blocking::enter();
        while mixer::with(id, |v| v.is_playing) == Some(true) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    1
}
const SND_MEMORY: u32 = 4;
unsafe fn sound_in_memory(p: *const u8) -> Vec<u8> {
    let len = (p.add(4) as *const u32).read_unaligned() as usize + 8;
    std::slice::from_raw_parts(p, if std::slice::from_raw_parts(p, 4) == b"RIFF" { len } else { 0 }).to_vec()
}
unsafe extern "win64" fn PlaySoundW(name: *const u16, module: crate::modules::Handle, flags: u32) -> Bool {
    const RESOURCE: u32 = 0x4_0004;
    if name.is_null() {
        return play_sound(None, true, flags);
    }
    if flags & RESOURCE == RESOURCE {
        let kind: Vec<u16> = "WAVE\0".encode_utf16().collect();
        let found = crate::kernel32::process::FindResourceW(module, name, kind.as_ptr());
        let data = crate::kernel32::process::LoadResource(module, found as *const _) as *const u8;
        return play_sound((!data.is_null()).then(|| sound_in_memory(data)), false, flags);
    }
    if flags & SND_MEMORY != 0 {
        return play_sound(Some(sound_in_memory(name as *const u8)), false, flags);
    }
    // Names of events of the system are no files, and have no sound here.
    let path = crate::kernel32::files::std_path(&crate::kernel32::str_w(name));
    play_sound(path.and_then(|p| std::fs::read(p).ok()), false, flags)
}
unsafe extern "win64" fn PlaySoundA(name: *const i8, module: crate::modules::Handle, flags: u32) -> Bool {
    // Small numbers and sounds in memory are no text.
    if (name as usize) < 0x1_0000 || flags & SND_MEMORY != 0 {
        return PlaySoundW(name as *const u16, module, flags);
    }
    let wide: Vec<u16> = crate::kernel32::str_a(name).encode_utf16().chain([0]).collect();
    PlaySoundW(wide.as_ptr(), module, flags)
}
unsafe extern "win64" fn sndPlaySoundA(name: *const i8, flags: u32) -> Bool {
    PlaySoundA(name, 0, flags)
}
unsafe extern "win64" fn sndPlaySoundW(name: *const u16, flags: u32) -> Bool {
    PlaySoundW(name, 0, flags)
}

// There are no mixers, other volumes, and devices for MIDI.
macro_rules! no_devices {
    ($($name:ident($($p:ident: $t:ty),*) = $answer:expr;)*) => { $(
        unsafe extern "win64" fn $name($($p: $t),*) -> u32 {
            $answer
        }
    )* };
}
// parameters: 0 mixerGetNumDevs auxGetNumDevs midiOutGetNumDevs midiInGetNumDevs
// parameters: 1 mixerClose midiOutClose midiOutReset midiInClose midiInStart midiInStop midiInReset midiStreamClose
// parameters: 2 midiOutShortMsg
// parameters: 3 mixerGetDevCapsA mixerGetDevCapsW mixerGetLineInfoA mixerGetLineInfoW mixerGetLineControlsA mixerGetLineControlsW
// parameters: 3 mixerGetControlDetailsA mixerGetControlDetailsW mixerSetControlDetails mixerGetID
// parameters: 3 midiOutGetDevCapsA midiOutGetDevCapsW midiInGetDevCapsA midiInGetDevCapsW midiOutPrepareHeader midiOutUnprepareHeader
// parameters: 3 midiOutLongMsg midiInPrepareHeader midiInUnprepareHeader midiInAddBuffer auxGetDevCapsA auxGetDevCapsW
// parameters: 2 midiOutSetVolume midiOutGetVolume auxSetVolume auxGetVolume
// parameters: 5 mixerOpen midiOutOpen midiInOpen
// parameters: 6 midiStreamOpen
const MMSYSERR_INVALHANDLE: u32 = 5;
no_devices! {
    mixerGetNumDevs() = 0;
    auxGetNumDevs() = 0;
    midiOutGetNumDevs() = 0;
    midiInGetNumDevs() = 0;
    mixerOpen(_out: usize, _id: u32, _callback: usize, _instance: usize, _flags: u32) = MMSYSERR_BADDEVICEID;
    mixerClose(_h: usize) = MMSYSERR_INVALHANDLE;
    mixerGetDevCapsA(_id: usize, _out: usize, _size: u32) = MMSYSERR_BADDEVICEID;
    mixerGetDevCapsW(_id: usize, _out: usize, _size: u32) = MMSYSERR_BADDEVICEID;
    mixerGetLineInfoA(_h: usize, _line: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    mixerGetLineInfoW(_h: usize, _line: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    mixerGetLineControlsA(_h: usize, _controls: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    mixerGetLineControlsW(_h: usize, _controls: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    mixerGetControlDetailsA(_h: usize, _details: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    mixerGetControlDetailsW(_h: usize, _details: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    mixerSetControlDetails(_h: usize, _details: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    mixerGetID(_h: usize, _out: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    auxGetDevCapsA(_id: usize, _out: usize, _size: u32) = MMSYSERR_BADDEVICEID;
    auxGetDevCapsW(_id: usize, _out: usize, _size: u32) = MMSYSERR_BADDEVICEID;
    auxGetVolume(_id: u32, _out: usize) = MMSYSERR_BADDEVICEID;
    auxSetVolume(_id: u32, _volume: u32) = MMSYSERR_BADDEVICEID;
    midiOutGetDevCapsA(_id: usize, _out: usize, _size: u32) = MMSYSERR_BADDEVICEID;
    midiOutGetDevCapsW(_id: usize, _out: usize, _size: u32) = MMSYSERR_BADDEVICEID;
    midiOutOpen(_out: usize, _id: u32, _callback: usize, _instance: usize, _flags: u32) = MMSYSERR_BADDEVICEID;
    midiOutClose(_h: usize) = MMSYSERR_INVALHANDLE;
    midiOutReset(_h: usize) = MMSYSERR_INVALHANDLE;
    midiOutShortMsg(_h: usize, _message: u32) = MMSYSERR_INVALHANDLE;
    midiOutLongMsg(_h: usize, _header: usize, _size: u32) = MMSYSERR_INVALHANDLE;
    midiOutPrepareHeader(_h: usize, _header: usize, _size: u32) = MMSYSERR_INVALHANDLE;
    midiOutUnprepareHeader(_h: usize, _header: usize, _size: u32) = MMSYSERR_INVALHANDLE;
    midiOutSetVolume(_h: usize, _volume: u32) = MMSYSERR_INVALHANDLE;
    midiOutGetVolume(_h: usize, _out: usize) = MMSYSERR_INVALHANDLE;
    midiInGetDevCapsA(_id: usize, _out: usize, _size: u32) = MMSYSERR_BADDEVICEID;
    midiInGetDevCapsW(_id: usize, _out: usize, _size: u32) = MMSYSERR_BADDEVICEID;
    midiInOpen(_out: usize, _id: u32, _callback: usize, _instance: usize, _flags: u32) = MMSYSERR_BADDEVICEID;
    midiInClose(_h: usize) = MMSYSERR_INVALHANDLE;
    midiInStart(_h: usize) = MMSYSERR_INVALHANDLE;
    midiInStop(_h: usize) = MMSYSERR_INVALHANDLE;
    midiInReset(_h: usize) = MMSYSERR_INVALHANDLE;
    midiInPrepareHeader(_h: usize, _header: usize, _size: u32) = MMSYSERR_INVALHANDLE;
    midiInUnprepareHeader(_h: usize, _header: usize, _size: u32) = MMSYSERR_INVALHANDLE;
    midiInAddBuffer(_h: usize, _header: usize, _size: u32) = MMSYSERR_INVALHANDLE;
    midiStreamOpen(_out: usize, _ids: usize, _count: u32, _callback: usize, _instance: usize, _flags: u32) = MMSYSERR_BADDEVICEID;
    midiStreamClose(_h: usize) = MMSYSERR_INVALHANDLE;
}

// --- msacm32: there are no codecs ---

api! { lookup_codecs:
    acmGetVersion acmMetrics acmStreamOpen acmStreamClose acmStreamSize acmStreamPrepareHeader acmStreamUnprepareHeader
    acmStreamConvert acmStreamReset acmFormatSuggest acmDriverEnum acmDriverOpen acmDriverClose acmFormatEnumA acmFormatEnumW
    acmFormatTagDetailsA acmFormatTagDetailsW acmDriverDetailsA acmDriverDetailsW
}
// parameters: 0 acmGetVersion
// parameters: 2 acmStreamClose acmDriverClose acmStreamReset
// parameters: 3 acmMetrics acmStreamPrepareHeader acmStreamUnprepareHeader acmStreamConvert acmDriverEnum acmDriverOpen
// parameters: 3 acmFormatTagDetailsA acmFormatTagDetailsW acmDriverDetailsA acmDriverDetailsW
// parameters: 4 acmStreamSize
// parameters: 5 acmFormatSuggest acmFormatEnumA acmFormatEnumW
// parameters: 8 acmStreamOpen
const ACMERR_NOTPOSSIBLE: u32 = 512;
no_devices! {
    acmGetVersion() = 0x0500_0000;
    acmStreamOpen(_out: usize, _driver: usize, _from: usize, _to: usize, _filter: usize, _callback: usize, _instance: usize, _flags: u32)
        = ACMERR_NOTPOSSIBLE;
    acmStreamClose(_h: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    acmStreamSize(_h: usize, _bytes: u32, _out: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    acmStreamPrepareHeader(_h: usize, _header: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    acmStreamUnprepareHeader(_h: usize, _header: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    acmStreamConvert(_h: usize, _header: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    acmStreamReset(_h: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    acmFormatSuggest(_driver: usize, _from: usize, _to: usize, _size: u32, _flags: u32) = ACMERR_NOTPOSSIBLE;
    acmDriverEnum(_callback: usize, _instance: usize, _flags: u32) = 0;
    acmDriverOpen(_out: usize, _id: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    acmDriverClose(_h: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    acmFormatEnumA(_driver: usize, _details: usize, _callback: usize, _instance: usize, _flags: u32) = 0;
    acmFormatEnumW(_driver: usize, _details: usize, _callback: usize, _instance: usize, _flags: u32) = 0;
    acmFormatTagDetailsA(_driver: usize, _details: usize, _flags: u32) = ACMERR_NOTPOSSIBLE;
    acmFormatTagDetailsW(_driver: usize, _details: usize, _flags: u32) = ACMERR_NOTPOSSIBLE;
    acmDriverDetailsA(_id: usize, _details: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
    acmDriverDetailsW(_id: usize, _details: usize, _flags: u32) = MMSYSERR_INVALHANDLE;
}
/// Says how large a format can be, which programs ask before they make room for one.
unsafe extern "win64" fn acmMetrics(_object: usize, what: u32, out: *mut u32) -> u32 {
    const MAX_SIZE_FORMAT: u32 = 50;
    *out = if what == MAX_SIZE_FORMAT { 18 } else { 0 };
    0
}

const JOYSTICKS: u32 = 16;
const JOYERR_NOERROR: u32 = 0;
const JOYERR_UNPLUGGED: u32 = 167;
const MMSYSERR_BADDEVICEID: u32 = 2;
/// Sticks, the triggers as one axis, buttons, and the direction of the cross in hundredths of a degree.
struct Joystick {
    axes: [u32; 5],
    buttons: u32,
    cross: u32,
}
fn joystick(id: u32) -> Result<Joystick, u32> {
    if id >= JOYSTICKS {
        return Err(MMSYSERR_BADDEVICEID);
    }
    let pad = crate::gamepad::pad(id).ok_or(JOYERR_UNPLUGGED)?;
    // From -32768..32767 to 0..65535. Here the vertical axes grow downwards.
    let across = |v: i16| (i32::from(v) + 0x8000) as u32;
    let down = |v: i16| (0x7fff - i32::from(v)) as u32;
    let triggers = (0x8000 + (i32::from(pad.triggers[0]) - i32::from(pad.triggers[1])) * 128).clamp(0, 0xffff) as u32;
    // A, B, X, Y, the shoulders, back, start, and the sticks, as the driver of Windows numbers them.
    const ORDER: [u16; 10] = [0x1000, 0x2000, 0x4000, 0x8000, 0x100, 0x200, 0x20, 0x10, 0x40, 0x80];
    let buttons = ORDER.iter().enumerate().filter(|(_, b)| pad.buttons & **b != 0).map(|(i, _)| 1 << i).sum();
    let held = |bit: u16| (pad.buttons & bit != 0) as i32;
    const CENTERED: u32 = 0xffff;
    let cross = match (held(8) - held(4), held(1) - held(2)) {
        (0, 1) => 0,
        (1, 1) => 4500,
        (1, 0) => 9000,
        (1, -1) => 13500,
        (0, -1) => 18000,
        (-1, -1) => 22500,
        (-1, 0) => 27000,
        (-1, 1) => 31500,
        _ => CENTERED,
    };
    let [lx, ly, rx, ry] = pad.sticks;
    Ok(Joystick { axes: [across(lx), down(ly), triggers, across(rx), down(ry)], buttons, cross })
}
unsafe extern "win64" fn joyGetNumDevs() -> u32 {
    JOYSTICKS
}
unsafe extern "win64" fn joyGetPos(id: u32, out: *mut [u32; 4]) -> u32 {
    match joystick(id) {
        Ok(j) => {
            *out = [j.axes[0], j.axes[1], j.axes[2], j.buttons & 15];
            JOYERR_NOERROR
        }
        Err(code) => code,
    }
}
/// JOYINFOEX: size, flags, the axes X Y Z R U V, buttons, the number of a button, the cross, and two reserved fields.
unsafe extern "win64" fn joyGetPosEx(id: u32, out: *mut [u32; 13]) -> u32 {
    const SIZE: u32 = 52;
    const JOYERR_PARMS: u32 = 165;
    if out.is_null() || (*out)[0] < SIZE {
        return JOYERR_PARMS;
    }
    match joystick(id) {
        Ok(j) => {
            let [x, y, z, u, r] = j.axes;
            let [size, flags, ..] = *out;
            *out = [size, flags, x, y, z, r, u, 0x8000, j.buttons, j.buttons.count_ones(), j.cross, 0, 0];
            JOYERR_NOERROR
        }
        Err(code) => code,
    }
}
/// JOYCAPS begins with two numbers and the name of the product. Then come 18 numbers and two more names.
unsafe fn joystick_caps<T: Copy + Default>(id: usize, out: *mut u8, room: u32, name: &[T]) -> u32 {
    const NAME: usize = 32;
    if let Err(code) = joystick(id as u32) {
        return code;
    }
    const MAKER_AND_PRODUCT: u32 = 0x045e | 0x028e << 16;
    const MOST: u32 = 0xffff;
    // Z, R, U and a cross with directions between its points.
    const KINDS: u32 = 1 | 2 | 4 | 0x10 | 0x20;
    let numbers = [0, MOST, 0, MOST, 0, MOST, 10, 10, 1000, 0, MOST, 0, MOST, 0, MOST, KINDS, 5, 5, 32];
    let mut caps: Vec<u8> = MAKER_AND_PRODUCT.to_le_bytes().to_vec();
    let mut text = [T::default(); NAME];
    text[..name.len()].copy_from_slice(name);
    caps.extend(std::slice::from_raw_parts(text.as_ptr() as *const u8, size_of_val(&text)));
    caps.extend(numbers.iter().flat_map(|n: &u32| n.to_le_bytes()));
    caps.resize(caps.len() + (NAME + 260) * size_of::<T>(), 0);
    std::ptr::copy_nonoverlapping(caps.as_ptr(), out, caps.len().min(room as usize));
    JOYERR_NOERROR
}
unsafe extern "win64" fn joyGetDevCapsA(id: usize, out: *mut u8, room: u32) -> u32 {
    joystick_caps(id, out, room, b"Controller (XBOX 360)")
}
unsafe extern "win64" fn joyGetDevCapsW(id: usize, out: *mut u8, room: u32) -> u32 {
    joystick_caps(id, out, room, &"Controller (XBOX 360)".encode_utf16().collect::<Vec<_>>())
}
unsafe extern "win64" fn joySetCapture(_hwnd: usize, id: u32, _period: u32, _changes_only: Bool) -> u32 {
    once("suttung: messages about joysticks are not supported".into());
    joystick(id).err().unwrap_or(JOYERR_UNPLUGGED)
}
unsafe extern "win64" fn joyReleaseCapture(_id: u32) -> u32 {
    JOYERR_NOERROR
}
unsafe extern "win64" fn joySetThreshold(_id: u32, _threshold: u32) -> u32 {
    JOYERR_NOERROR
}
unsafe extern "win64" fn joyGetThreshold(_id: u32, out: *mut u32) -> u32 {
    *out = 0;
    JOYERR_NOERROR
}

// --- ole32 and oleaut32 ---

api! { lookup_ole:
    CreateILockBytesOnHGlobal StgCreateDocfileOnILockBytes StgCreateDocfile StgOpenStorage OleGetIconOfClass
    OleSetMenuDescriptor OleDraw OleRun DoDragDrop OleSetClipboard OleGetClipboard OleFlushClipboard
    OleIsCurrentClipboard IsAccelerator ProgIDFromCLSID CLSIDFromProgID CoRegisterClassObject CoRevokeClassObject
    CoGetClassObject CoCreateInstanceEx CoAddRefServerProcess CoReleaseServerProcess CoResumeClassObjects
    CoSuspendClassObjects CoFreeUnusedLibraries CoDisconnectObject
    CreateBindCtx
    SafeArrayCreate SafeArrayCreateVector SafeArrayDestroy SafeArrayGetDim SafeArrayGetElemsize SafeArrayGetLBound
    SafeArrayGetUBound SafeArrayAccessData SafeArrayUnaccessData SafeArrayLock SafeArrayUnlock SafeArrayPtrOfIndex
    SafeArrayGetElement SafeArrayPutElement
    VariantChangeType VariantChangeTypeEx VariantCopyInd
}
const S_OK: u32 = 0;
const S_FALSE: u32 = 1;
const E_NOTIMPL: u32 = 0x8000_4001;
const E_POINTER: u32 = 0x8000_4003;
const E_INVALIDARG: u32 = 0x8007_0057;
const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;
const CO_E_CLASSSTRING: u32 = 0x8004_01f3;
const CLIPBRD_E_CANT_OPEN: u32 = 0x8004_01d0;

// Files with documents inside of each other, and programs that show their documents in others, do not exist here.
unsafe extern "win64" fn CreateILockBytesOnHGlobal(_memory: Handle, _deletes: Bool, out: *mut usize) -> u32 {
    *out = 0;
    E_NOTIMPL
}
unsafe extern "win64" fn StgCreateDocfileOnILockBytes(_bytes: usize, _mode: u32, _reserved: u32, out: *mut usize) -> u32 {
    *out = 0;
    E_NOTIMPL
}
unsafe extern "win64" fn StgCreateDocfile(_name: usize, _mode: u32, _reserved: u32, out: *mut usize) -> u32 {
    *out = 0;
    E_NOTIMPL
}
unsafe extern "win64" fn StgOpenStorage(
    _name: usize, _first: usize, _mode: u32, _exclude: usize, _reserved: u32, out: *mut usize,
) -> u32 {
    *out = 0;
    E_NOTIMPL
}
unsafe extern "win64" fn OleGetIconOfClass(_class: usize, _label: usize, _uses_type: Bool) -> Handle {
    0
}
unsafe extern "win64" fn OleSetMenuDescriptor(
    _menu: Handle, _frame: usize, _active: usize, _object: usize, _place: usize,
) -> u32 {
    S_OK
}
unsafe extern "win64" fn OleDraw(_object: usize, _aspect: u32, _dc: Handle, _r: usize) -> u32 {
    E_NOTIMPL
}
unsafe extern "win64" fn OleRun(_object: usize) -> u32 {
    S_OK
}
unsafe extern "win64" fn DoDragDrop(_data: usize, _source: usize, _effects: u32, effect: *mut u32) -> u32 {
    const DRAGDROP_S_CANCEL: u32 = 0x0004_0101;
    *effect = 0;
    DRAGDROP_S_CANCEL
}
unsafe extern "win64" fn OleSetClipboard(_data: usize) -> u32 {
    CLIPBRD_E_CANT_OPEN
}
unsafe extern "win64" fn OleGetClipboard(out: *mut usize) -> u32 {
    *out = 0;
    CLIPBRD_E_CANT_OPEN
}
unsafe extern "win64" fn OleFlushClipboard() -> u32 {
    S_OK
}
unsafe extern "win64" fn OleIsCurrentClipboard(_data: usize) -> u32 {
    S_FALSE
}
unsafe extern "win64" fn IsAccelerator(_table: Handle, _count: i32, _message: usize, _command: usize) -> Bool {
    0
}
unsafe extern "win64" fn ProgIDFromCLSID(_class: usize, out: *mut usize) -> u32 {
    *out = 0;
    REGDB_E_CLASSNOTREG
}
unsafe extern "win64" fn CLSIDFromProgID(_name: usize, out: *mut [u8; 16]) -> u32 {
    *out = [0; 16];
    CO_E_CLASSSTRING
}
unsafe extern "win64" fn CoRegisterClassObject(
    _class: usize, _object: usize, _context: u32, _flags: u32, cookie: *mut u32,
) -> u32 {
    *cookie = 1;
    S_OK // nobody else could ask for it
}
unsafe extern "win64" fn CoRevokeClassObject(_cookie: u32) -> u32 {
    S_OK
}
unsafe extern "win64" fn CoGetClassObject(
    _class: usize, _context: u32, _server: usize, _id: usize, out: *mut usize,
) -> u32 {
    *out = 0;
    REGDB_E_CLASSNOTREG
}
unsafe extern "win64" fn CoCreateInstanceEx(
    _class: usize, _outer: usize, _context: u32, _server: usize, _count: u32, _results: usize,
) -> u32 {
    REGDB_E_CLASSNOTREG
}
unsafe extern "win64" fn CreateBindCtx(_reserved: u32, out: *mut usize) -> u32 {
    *out = 0;
    E_NOTIMPL
}
unsafe extern "win64" fn CoAddRefServerProcess() -> u32 {
    1
}
unsafe extern "win64" fn CoReleaseServerProcess() -> u32 {
    0
}
unsafe extern "win64" fn CoResumeClassObjects() -> u32 {
    S_OK
}
unsafe extern "win64" fn CoSuspendClassObjects() -> u32 {
    S_OK
}
unsafe extern "win64" fn CoFreeUnusedLibraries() {}
unsafe extern "win64" fn CoDisconnectObject(_object: usize, _reserved: u32) -> u32 {
    S_OK
}

/// SAFEARRAY. The bounds follow it, the last dimension first: how many elements, and the index of the first one.
#[repr(C)]
struct Head {
    dimensions: u16,
    features: u16,
    element: u32,
    locks: u32,
    data: usize,
}
narrow::shape!(Head { dimensions: u16, features: u16, element: u32, locks: u32, data: usize });
const HAS_KIND: u16 = 0x80;
const DISP_E_BADINDEX: u32 = 0x8002_000b;
const KIND_ROOM: usize = 16; // the kind is in front of the array, which stays aligned
unsafe fn head(array: usize) -> Head {
    narrow::types::read(array as *const Head)
}
unsafe fn bounds(array: usize) -> *mut [u32; 2] {
    (array + narrow::types::size::<Head>()) as *mut [u32; 2]
}
fn element_size(kind: u16) -> u32 {
    match kind {
        16 | 17 => 1,
        2 | 11 | 18 => 2,
        3 | 4 | 10 | 19 | 22 | 23 => 4,
        5 | 6 | 7 | 20 | 21 => 8,
        8 | 9 | 13 => if narrow::is_on() { 4 } else { 8 },
        12 => if narrow::is_on() { 16 } else { 24 },
        14 => 16,
        _ => 0,
    }
}
unsafe extern "win64" fn SafeArrayCreate(kind: u16, dimensions: u32, sizes: *const [u32; 2]) -> usize {
    let element = element_size(kind);
    if element == 0 || !(1..=60).contains(&dimensions) || sizes.is_null() {
        return 0;
    }
    let count = (0..dimensions as usize).map(|i| (*sizes.add(i))[0] as usize).try_fold(1usize, |a, b| a.checked_mul(b));
    let Some(len) = count.and_then(|n| n.checked_mul(element as usize)) else { return 0 };
    let size = KIND_ROOM + narrow::types::size::<Head>() + dimensions as usize * 8;
    let memory = sys::calloc(1, size) as usize;
    let data = sys::calloc(1, len.max(1)) as usize;
    if memory == 0 || data == 0 {
        return 0;
    }
    let array = memory + KIND_ROOM;
    *((array - 4) as *mut u32) = kind.into();
    // Whoever destroys it must know who owns the elements.
    let owned = match kind {
        8 => 0x100,
        9 => 0x400,
        12 => 0x800,
        13 => 0x200,
        _ => 0,
    };
    let features = HAS_KIND | owned;
    narrow::types::write(array as *mut Head, Head { dimensions: dimensions as u16, features, element, locks: 0, data });
    for i in 0..dimensions as usize {
        *bounds(array).add(dimensions as usize - 1 - i) = *sizes.add(i);
    }
    array
}
unsafe extern "win64" fn SafeArrayCreateVector(kind: u16, first: i32, count: u32) -> usize {
    SafeArrayCreate(kind, 1, &[count, first as u32])
}
unsafe fn elements(array: usize) -> usize {
    (0..head(array).dimensions as usize).map(|i| (*bounds(array).add(i))[0] as usize).product()
}
unsafe extern "win64" fn SafeArrayDestroy(array: usize) -> u32 {
    const DISP_E_ARRAYISLOCKED: u32 = 0x8002_000d;
    if array == 0 {
        return S_OK;
    }
    let h = head(array);
    if h.locks > 0 {
        return DISP_E_ARRAYISLOCKED;
    }
    let kind = if h.features & HAS_KIND != 0 { *((array - 4) as *const u32) as u16 } else { 0 };
    for i in 0..elements(array) {
        let at = h.data + i * h.element as usize;
        match kind {
            12 => crate::ole32::clear(&mut narrow::types::read(at as *const Value)),
            8 | 9 | 13 => {
                let address = if narrow::is_on() { *(at as *const u32) as usize } else { *(at as *const usize) };
                let mut value = Value([if kind == 8 { 8 } else { 13 }, address, 0]);
                crate::ole32::clear(&mut value);
            }
            _ => {}
        }
    }
    sys::free(h.data as *mut _);
    sys::free((array - KIND_ROOM) as *mut _);
    S_OK
}
unsafe extern "win64" fn SafeArrayGetDim(array: usize) -> u32 {
    if array == 0 { 0 } else { head(array).dimensions.into() }
}
unsafe extern "win64" fn SafeArrayGetElemsize(array: usize) -> u32 {
    if array == 0 { 0 } else { head(array).element }
}
/// Dimensions count from 1.
unsafe fn bound(array: usize, dimension: u32) -> Result<[u32; 2], u32> {
    if array == 0 {
        return Err(E_INVALIDARG);
    }
    let all = u32::from(head(array).dimensions);
    if !(1..=all).contains(&dimension) {
        return Err(DISP_E_BADINDEX);
    }
    Ok(*bounds(array).add((all - dimension) as usize))
}
unsafe extern "win64" fn SafeArrayGetLBound(array: usize, dimension: u32, out: *mut i32) -> u32 {
    match bound(array, dimension) {
        Ok([_, first]) => *out = first as i32,
        Err(code) => return code,
    }
    S_OK
}
unsafe extern "win64" fn SafeArrayGetUBound(array: usize, dimension: u32, out: *mut i32) -> u32 {
    match bound(array, dimension) {
        Ok([count, first]) => *out = (first as i32).wrapping_add(count as i32).wrapping_sub(1),
        Err(code) => return code,
    }
    S_OK
}
unsafe extern "win64" fn SafeArrayLock(array: usize) -> u32 {
    if array == 0 {
        return E_INVALIDARG;
    }
    let mut h = head(array);
    h.locks += 1;
    narrow::types::write(array as *mut Head, h);
    S_OK
}
unsafe extern "win64" fn SafeArrayUnlock(array: usize) -> u32 {
    const E_UNEXPECTED: u32 = 0x8000_ffff;
    if array == 0 {
        return E_INVALIDARG;
    }
    let mut h = head(array);
    if h.locks == 0 {
        return E_UNEXPECTED;
    }
    h.locks -= 1;
    narrow::types::write(array as *mut Head, h);
    S_OK
}
unsafe extern "win64" fn SafeArrayAccessData(array: usize, out: *mut usize) -> u32 {
    let result = SafeArrayLock(array);
    if result == S_OK {
        *out = head(array).data;
    }
    result
}
unsafe extern "win64" fn SafeArrayUnaccessData(array: usize) -> u32 {
    SafeArrayUnlock(array)
}
/// The first index belongs to the first dimension, whose elements are next to each other.
unsafe extern "win64" fn SafeArrayPtrOfIndex(array: usize, indices: *const i32, out: *mut usize) -> u32 {
    if array == 0 || indices.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let h = head(array);
    let (mut at, mut step) = (0, 1);
    for i in 0..usize::from(h.dimensions) {
        let [count, first] = *bounds(array).add(usize::from(h.dimensions) - 1 - i);
        let index = i64::from(*indices.add(i)) - i64::from(first as i32);
        if !(0..i64::from(count)).contains(&index) {
            return DISP_E_BADINDEX;
        }
        at += index as usize * step;
        step *= count as usize;
    }
    *out = h.data + at * h.element as usize;
    S_OK
}
unsafe fn has_plain_elements(array: usize) -> bool {
    const OWNS_SOMETHING: u16 = 0xf00;
    array != 0 && head(array).features & OWNS_SOMETHING == 0
}
unsafe fn copy_element(array: usize, indices: *const i32, value: *mut u8, stores: bool) -> u32 {
    if !has_plain_elements(array) {
        once("suttung: elements of arrays that own something are not copied yet".into());
        return E_NOTIMPL;
    }
    let mut at = 0;
    let result = SafeArrayPtrOfIndex(array, indices, &mut at);
    if result != S_OK {
        return result;
    }
    let len = head(array).element as usize;
    if stores {
        std::ptr::copy_nonoverlapping(value, at as *mut u8, len);
    } else {
        std::ptr::copy_nonoverlapping(at as *const u8, value, len);
    }
    S_OK
}
unsafe extern "win64" fn SafeArrayGetElement(array: usize, indices: *const i32, out: *mut u8) -> u32 {
    copy_element(array, indices, out, false)
}
unsafe extern "win64" fn SafeArrayPutElement(array: usize, indices: *const i32, value: *mut u8) -> u32 {
    copy_element(array, indices, value, true)
}

/// What a VARIANT of a simple kind contains.
enum Simple {
    Empty,
    Whole(i64),
    Real(f64),
    Text(String),
}
const DISP_E_TYPEMISMATCH: u32 = 0x8002_0005;
const DISP_E_OVERFLOW: u32 = 0x8002_000a;
unsafe fn simple(value: &Value) -> Result<Simple, u32> {
    let n = value.0[1];
    Ok(match value.0[0] as u16 {
        0 => Simple::Empty,
        2 | 11 => Simple::Whole(n as i16 as i64),
        3 | 10 | 22 => Simple::Whole(n as i32 as i64),
        4 => Simple::Real(f32::from_bits(n as u32).into()),
        5 | 7 => Simple::Real(f64::from_bits(n as u64)),
        6 => Simple::Real(n as i64 as f64 / 10000.0),
        8 => Simple::Text(crate::ole32::text_of(n)),
        16 => Simple::Whole(n as i8 as i64),
        17 => Simple::Whole(n as u8 as i64),
        18 => Simple::Whole(n as u16 as i64),
        19 | 23 => Simple::Whole(n as u32 as i64),
        20 | 21 => Simple::Whole(n as i64),
        _ => return Err(DISP_E_TYPEMISMATCH),
    })
}
/// Converts between numbers, truth values and texts. Dates and money count as numbers.
unsafe extern "win64" fn VariantChangeTypeEx(
    out: *mut Value, from: *const Value, _language: u32, _flags: u16, kind: u16,
) -> u32 {
    if out.is_null() || from.is_null() {
        return E_INVALIDARG;
    }
    let source = *from;
    if source.0[0] as u16 == kind {
        return if std::ptr::eq(out, from) { S_OK } else { crate::ole32::replace(out, from) };
    }
    let content = match simple(&source) {
        Ok(content) => content,
        Err(code) => return code,
    };
    const VT_BOOL: u16 = 11;
    let is_bool = source.0[0] as u16 == VT_BOOL;
    let number = || match &content {
        Simple::Empty => Some(0.0),
        Simple::Whole(n) => Some(*n as f64),
        Simple::Real(n) => Some(*n),
        Simple::Text(t) => match t.trim().to_ascii_lowercase().as_str() {
            "true" => Some(-1.0),
            "false" => Some(0.0),
            t => t.parse().ok(),
        },
    };
    let text = || match &content {
        Simple::Empty => String::new(),
        Simple::Whole(n) if is_bool => if *n != 0 { "True" } else { "False" }.into(),
        Simple::Whole(n) => n.to_string(),
        Simple::Real(n) => n.to_string(),
        Simple::Text(t) => t.clone(),
    };
    // Halves go to the even neighbour.
    let whole = |low: f64, high: f64| match (&content, number()) {
        (_, None) => Err(DISP_E_TYPEMISMATCH),
        (Simple::Whole(n), _) if (low..=high).contains(&(*n as f64)) => Ok(*n as usize),
        (_, Some(n)) if (low..=high).contains(&n.round_ties_even()) => Ok(n.round_ties_even() as i64 as usize),
        _ => Err(DISP_E_OVERFLOW),
    };
    let real = || number().ok_or(DISP_E_TYPEMISMATCH);
    let result = match kind {
        0 => Ok(0),
        2 => whole(-32768.0, 32767.0).map(|n| n as u16 as usize),
        3 | 22 => whole(i32::MIN.into(), i32::MAX.into()).map(|n| n as u32 as usize),
        4 => real().map(|n| (n as f32).to_bits() as usize),
        5 | 7 => real().map(|n| n.to_bits() as usize),
        6 => real().map(|n| (n * 10000.0).round_ties_even() as i64 as usize),
        8 => Ok(crate::ole32::new_text(&text())),
        11 => real().map(|n| if n != 0.0 { 0xffff } else { 0 }),
        16 => whole(-128.0, 127.0).map(|n| n as u8 as usize),
        17 => whole(0.0, 255.0),
        18 => whole(0.0, 65535.0),
        19 | 23 => whole(0.0, u32::MAX.into()),
        20 => whole(i64::MIN as f64, i64::MAX as f64),
        21 => whole(0.0, u64::MAX as f64),
        _ => Err(DISP_E_TYPEMISMATCH),
    };
    match result {
        Ok(n) => {
            crate::ole32::clear(out);
            *out = Value([kind.into(), n, 0]);
            S_OK
        }
        Err(code) => code,
    }
}
unsafe extern "win64" fn VariantChangeType(out: *mut Value, from: *const Value, flags: u16, kind: u16) -> u32 {
    VariantChangeTypeEx(out, from, 0, flags, kind)
}
/// Copies what a VARIANT points to, if it contains an address of a value.
unsafe extern "win64" fn VariantCopyInd(out: *mut Value, from: *const Value) -> u32 {
    const BY_REFERENCE: u16 = 0x4000;
    if out.is_null() || from.is_null() {
        return E_POINTER;
    }
    let value = *from;
    let kind = value.0[0] as u16;
    if kind & BY_REFERENCE == 0 {
        return if std::ptr::eq(out, from) { S_OK } else { crate::ole32::replace(out, from) };
    }
    let (kind, at) = (kind & !BY_REFERENCE, value.0[1] as u32 as usize | if narrow::is_on() { 0 } else { value.0[1] });
    const VARIANT: u16 = 12;
    if kind == VARIANT {
        let inner = narrow::types::read(at as *const Value);
        return crate::ole32::replace(out, &inner);
    }
    let len = element_size(kind) as usize;
    if len == 0 || len > 8 || at == 0 {
        return E_INVALIDARG;
    }
    let mut bytes = [0; 8];
    std::ptr::copy_nonoverlapping(at as *const u8, bytes.as_mut_ptr(), len);
    crate::ole32::replace(out, &Value([kind.into(), usize::from_le_bytes(bytes), 0]))
}

// --- shell32 ---

api! { lookup_shell: DragQueryFileA DragQueryPoint SHGetMalloc SHGetDesktopFolder SHBrowseForFolderA SHBrowseForFolderW }
/// Files cannot be dropped on windows yet, so there is never a list of them.
unsafe extern "win64" fn DragQueryFileA(_drop: Handle, _index: u32, _out: usize, _room: u32) -> u32 {
    0
}
unsafe extern "win64" fn DragQueryPoint(_drop: Handle, out: *mut (i32, i32)) -> Bool {
    *out = (0, 0);
    0
}
unsafe extern "win64" fn SHGetMalloc(out: *mut usize) -> u32 {
    crate::ole32::malloc(out)
}
unsafe extern "win64" fn SHGetDesktopFolder(out: *mut usize) -> u32 {
    *out = 0;
    once("suttung: folders of the shell as objects are not supported".into());
    E_NOTIMPL
}
unsafe extern "win64" fn SHBrowseForFolderA(_options: usize) -> usize {
    cancelled("for folders") as usize
}
unsafe extern "win64" fn SHBrowseForFolderW(_options: usize) -> usize {
    cancelled("for folders") as usize
}
