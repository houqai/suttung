//! XAudio2 up to version 2.7 and the small DLLs beside it. Many games make their sound with them, and expect that the
//! installer of DirectX from June 2010 has put them on the computer.
//!
//! They are not part of Suttung. But Steam downloads that installer along with the games that need it. Each DLL is in an
//! archive of its own there. Nothing of the installer runs.
use crate::kernel32::heap;
use crate::loader::{self, Symbol};
use gunnlod::com::{guid, Guid, Hresult, S_OK};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The DLLs, and the start of the names of their archives.
const ARCHIVES: [(&str, &str); 20] = [
    ("xaudio2_0.dll", "mar2008_xaudio"),
    ("xaudio2_1.dll", "jun2008_xaudio"),
    ("xaudio2_2.dll", "aug2008_xaudio"),
    ("xaudio2_3.dll", "nov2008_xaudio"),
    ("xaudio2_4.dll", "mar2009_xaudio"),
    ("xaudio2_5.dll", "aug2009_xaudio"),
    ("xaudio2_6.dll", "feb2010_xaudio"),
    ("xaudio2_7.dll", "jun2010_xaudio"),
    ("xapofx1_0.dll", "jun2008_xaudio"),
    ("xapofx1_1.dll", "aug2008_xaudio"),
    ("xapofx1_2.dll", "nov2008_xaudio"),
    ("xapofx1_3.dll", "aug2009_xaudio"),
    ("xapofx1_4.dll", "feb2010_xaudio"),
    ("xapofx1_5.dll", "jun2010_xaudio"),
    ("x3daudio1_2.dll", "nov2007_x3daudio"),
    ("x3daudio1_3.dll", "mar2008_x3daudio"),
    ("x3daudio1_4.dll", "jun2008_x3daudio"),
    ("x3daudio1_5.dll", "nov2008_x3daudio"),
    ("x3daudio1_6.dll", "mar2009_x3daudio"),
    ("x3daudio1_7.dll", "feb2010_x3daudio"),
];
/// The classes that the DLLs would have registered: the engines, and effects that measure the volume or add reverb.
const CLASSES: [(Guid, &str); 14] = [
    (guid(0x5a508685, 0xa254, 0x4fba, 0x9b82_9a24b00306af), "xaudio2_7.dll"),
    (guid(0xcac1105f, 0x619b, 0x4d04, 0x831a_44e1cbf12d57), "xaudio2_7.dll"),
    (guid(0x6a93130e, 0x1d53, 0x41d1, 0xa9cf_e758800bb179), "xaudio2_7.dll"),
    (guid(0x3eda9b49, 0x2085, 0x498b, 0x9bb2_39a6778493de), "xaudio2_6.dll"),
    (guid(0xe48c5a3f, 0x93ef, 0x43bb, 0xa092_2c7ceb946f27), "xaudio2_6.dll"),
    (guid(0xcecec95a, 0xd894, 0x491a, 0xbee3_5e106fb59f2d), "xaudio2_6.dll"),
    (guid(0x4c9b6dde, 0x6809, 0x46e6, 0xa278_9b6a97588670), "xaudio2_5.dll"),
    (guid(0x2139e6da, 0xc341, 0x4774, 0x9ac3_b4e026347f64), "xaudio2_5.dll"),
    (guid(0xd06df0d0, 0x8518, 0x441e, 0x822f_5451d5c595b8), "xaudio2_5.dll"),
    (guid(0x03219e78, 0x5bc3, 0x44d1, 0xb92e_f63d89cc6526), "xaudio2_4.dll"),
    (guid(0x8bb7778b, 0x645b, 0x4475, 0x9a73_1de3170bd3af), "xaudio2_4.dll"),
    (guid(0x4c5e637a, 0x16c7, 0x4de3, 0x9c46_5ed22181962d), "xaudio2_3.dll"),
    (guid(0xb802058a, 0x464a, 0x42db, 0xbc10_b650d6f2586a), "xaudio2_2.dll"),
    (guid(0xfac23f48, 0x31f5, 0x45a8, 0xb49b_5225d61401aa), "xaudio2_0.dll"),
];

/// The file of a DLL in `folder`, which is unpacked if it is not there yet. `name` must be in lower case.
pub fn find(name: &str, folder: &Path, installers: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    let (_, archive) = ARCHIVES.iter().find(|a| a.0 == name)?;
    let kind = if narrow::is_on() { "x86" } else { "x64" };
    let folder = folder.join("directx").join(kind);
    let dll = folder.join(name);
    if !dll.is_file() {
        let wanted = format!("{archive}_{kind}.cab");
        let Some(cab) = installers.filter_map(|i| entry(&i, &wanted)).next() else {
            // Some games try again every second.
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| eprintln!("suttung: {name} is missing. Steam has it in its folder for DirectX from June 2010"));
            return None;
        };
        if let Err(e) = unpack(&cab, name, &folder) {
            eprintln!("suttung: {name} cannot be unpacked: {e}");
        }
    }
    dll.is_file().then_some(dll)
}
/// The names have capital letters in some places, and disks may care about that.
fn entry(folder: &Path, name: &str) -> Option<PathBuf> {
    let all = std::fs::read_dir(folder).ok()?;
    all.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name)).map(|e| e.path())
}
/// The DLL appears when it is complete, because other programs may start meanwhile.
fn unpack(cab: &Path, name: &str, folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let work = folder.join(format!(".{}.{name}", std::process::id()));
    std::fs::create_dir(&work)?;
    let result = (|| {
        Command::new("/usr/bin/bsdtar").arg("-xf").arg(cab).arg("-C").arg(&work)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
        let file = entry(&work, name).ok_or_else(|| std::io::Error::other("it is not in the archive"))?;
        std::fs::rename(file, folder.join(name))
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}

/// For `CoCreateInstance`. None if the class belongs to none of the DLLs, or if its DLL is missing.
pub unsafe fn create_instance(class: &Guid, outer: usize, interface: *const Guid, out: *mut usize) -> Option<Hresult> {
    type GetClass = unsafe extern "win64" fn(*const Guid, *const Guid, *mut usize) -> Hresult;
    type CreateInstance = unsafe extern "win64" fn(usize, usize, *const Guid, *mut usize) -> Hresult;
    type Release = unsafe extern "win64" fn(usize) -> u32;
    const CLASS_FACTORY: Guid = guid(1, 0, 0, 0xc000_000000000046);
    let (_, dll) = CLASSES.iter().find(|c| c.0 == *class)?;
    // The DLL stays loaded, as its objects may live until the end.
    let library = loader::load_library(dll);
    if library == 0 {
        return None;
    }
    let get_class = loader::function(library, Symbol::Name("DllGetClassObject"));
    if get_class == 0 {
        return None;
    }
    let mut factory = 0;
    let result = narrow::function_at::<GetClass>(get_class)(class, &CLASS_FACTORY, &mut factory);
    if result != S_OK {
        return Some(result);
    }
    let create = narrow::method::<CreateInstance>(factory, 3);
    let result = heap::with_low_heaps(|| create(factory, outer, interface, out));
    narrow::method::<Release>(factory, 2)(factory);
    Some(result)
}
