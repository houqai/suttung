//! Cursors that programs bring along in files (.cur).
//!
//! Such a file has a header, 16 bytes about each picture, and the pictures. Each is either a PNG, or a bitmap
//! with the bottom row first, whose height counts twice, since a mask of 1 bit per pixel follows the colors.
use super::*;
use crate::cocoa::Picture;
use crate::kernel32::{fail, str_a, str_w, unix_path};
use std::os::unix::ffi::OsStrExt;

api! { LoadCursorFromFileA LoadCursorFromFileW }

/// Handles are positions in the list plus this. Pictures stay for ever: there are few, and equal ones are shared.
const PICTURES: usize = 0x0187_0000;
static LIST: Mutex<Vec<&'static Picture>> = Mutex::new(Vec::new());

pub fn picture(cursor: usize) -> Option<&'static Picture> {
    LIST.lock().unwrap().get(cursor.checked_sub(PICTURES)?).copied()
}
fn add(new: Picture) -> usize {
    let mut list = LIST.lock().unwrap();
    let at = list.iter().position(|p| p.has_same_look(&new)).unwrap_or_else(|| {
        list.push(Box::leak(Box::new(new)));
        list.len() - 1
    });
    PICTURES + at
}
/// From pixels with blue first, whose colours are not multiplied by alpha.
pub fn from_pixels(pixels: &[u8], width: usize, height: usize, hot: (usize, usize)) -> usize {
    let multiplied = pixels.chunks_exact(4).flat_map(|p| {
        let by_alpha = |c: u8| (u32::from(c) * u32::from(p[3]) / 255) as u8;
        [by_alpha(p[2]), by_alpha(p[1]), by_alpha(p[0]), p[3]]
    });
    add(Picture::new(width, height, hot, multiplied.collect()))
}
pub fn load(path: &str) -> usize {
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_INVALID_DATA: u32 = 13;
    let unix = unix_path(path);
    let file = unix.and_then(|p| std::fs::read(std::ffi::OsStr::from_bytes(p.as_bytes())).ok());
    let Some(file) = file else { return fail(ERROR_FILE_NOT_FOUND, 0) };
    match parse(&file) {
        Some(new) => add(new),
        None => {
            gunnlod::once(format!("the cursor {path} is of an unknown kind"));
            fail(ERROR_INVALID_DATA, 0)
        }
    }
}
unsafe extern "win64" fn LoadCursorFromFileA(path: *const i8) -> usize {
    load(&str_a(path))
}
unsafe extern "win64" fn LoadCursorFromFileW(path: *const u16) -> usize {
    load(&str_w(path))
}

fn half(file: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(file.get(at..at + 2)?.try_into().unwrap()).into())
}
fn word(file: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(file.get(at..at + 4)?.try_into().unwrap()) as usize)
}
/// Takes the picture whose size is closest to 32, which is the size of cursors.
fn parse(file: &[u8]) -> Option<Picture> {
    const CURSOR: usize = 2;
    const USUAL: usize = 32;
    if half(file, 0)? != 0 || half(file, 2)? != CURSOR {
        return None;
    }
    let entries = (0..half(file, 4)?).map(|i| 6 + i * 16).filter(|at| at + 16 <= file.len());
    // 0 stands for 256.
    let at = entries.min_by_key(|at| (usize::from(file[*at]).wrapping_sub(1) & 0xff).abs_diff(USUAL - 1))?;
    let (x, y) = (half(file, at + 4)?, half(file, at + 6)?);
    let data = file.get(word(file, at + 12)?..)?;
    let data = data.get(..word(file, at + 8)?)?;
    let (width, height, pixels) = bitmap(data)?;
    Some(Picture::new(width, height, (x.min(width), y.min(height)), pixels))
}
/// The size and the pixels: red, green, blue and alpha, from the top left, multiplied by alpha.
fn bitmap(data: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    const MOST: usize = 256;
    let header = word(data, 0)?;
    let (width, height, bits) = (word(data, 4)?, word(data, 8)? / 2, half(data, 14)?);
    let is_plain = word(data, 16)? == 0;
    if header < 40 || !is_plain || !(1..=MOST).contains(&width) || !(1..=MOST).contains(&height) {
        return None;
    }
    let colors = match (bits, word(data, 32)?) {
        (1 | 4 | 8, 0) => 1 << bits,
        (1 | 4 | 8, n) if n <= 1 << bits => n,
        (24 | 32, _) => 0,
        _ => return None,
    };
    let row = |bits: usize| (width * bits).div_ceil(32) * 4;
    let palette = data.get(header..header + colors * 4)?;
    let rest = &data[header + colors * 4..];
    let picture = rest.get(..row(bits) * height)?;
    // Pictures with an alpha of their own may come without the mask.
    let mask = rest[picture.len()..].get(..row(1) * height);
    let has_alpha = bits == 32 && picture.chunks_exact(4).any(|p| p[3] != 0);

    let mut out = Vec::with_capacity(width * height * 4);
    for (y, x) in (0..height).rev().flat_map(|y| (0..width).map(move |x| (y, x))) {
        let line = &picture[y * row(bits)..];
        let [b, g, r, a] = match bits {
            32 => line[x * 4..][..4].try_into().unwrap(),
            24 => [line[x * 3], line[x * 3 + 1], line[x * 3 + 2], 0],
            _ => {
                let index = usize::from(line[x * bits / 8]) >> (8 - bits - x * bits % 8) & ((1 << bits) - 1);
                palette.get(index * 4..index * 4 + 4).map_or([0; 4], |c| c.try_into().unwrap())
            }
        };
        let is_outside = mask.is_some_and(|m| m[y * row(1) + x / 8] >> (7 - x % 8) & 1 != 0);
        let pixel = if has_alpha {
            [r, g, b, a].map(|c| (u32::from(c) * u32::from(a) / 255) as u8)
        } else if !is_outside {
            [r, g, b, 255]
        } else if [r, g, b] == [0; 3] {
            [0; 4]
        } else {
            [0, 0, 0, 255] // it would invert the screen, which macOS cannot do
        };
        out.extend(if has_alpha { [pixel[0], pixel[1], pixel[2], a] } else { pixel });
    }
    Some((width, height, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(bits: u16, palette: &[u8], picture: &[u8], mask: &[u8]) -> Vec<u8> {
        let mut data: Vec<u8> = [40u32, 2, 4, 1 | u32::from(bits) << 16, 0, 0, 0, 0, palette.len() as u32 / 4, 0]
            .iter().flat_map(|n| n.to_le_bytes()).collect();
        data.extend([palette, picture, mask].concat());
        let mut file = vec![0, 0, 2, 0, 1, 0, 2, 2, 0, 0, 1, 0, 1, 0];
        file.extend((data.len() as u32).to_le_bytes());
        file.extend(22u32.to_le_bytes());
        file.extend(data);
        file
    }
    #[test]
    fn colors_and_masks() {
        // The bottom row comes first.
        let with_alpha = file(32, &[], &[0, 0, 0, 0, 10, 20, 30, 255, 200, 100, 50, 128, 0, 0, 255, 255], &[0; 8]);
        let found = parse(&with_alpha).unwrap();
        assert_eq!((found.width, found.height, found.hot), (2, 2, (1, 1)));
        assert_eq!(found.pixels, [25, 50, 100, 128, 255, 0, 0, 255, 0, 0, 0, 0, 30, 20, 10, 255]);
        let two_colors = file(1, &[0, 0, 0, 0, 255, 255, 255, 0], &[0x40, 0, 0, 0, 0x80, 0, 0, 0], &[0x80, 0, 0, 0, 0x80, 0, 0, 0]);
        assert_eq!(parse(&two_colors).unwrap().pixels, [0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 0, 255, 255, 255, 255]);
        for len in 0..with_alpha.len() {
            parse(&with_alpha[..len]);
        }
        assert!(parse(b"RIFF").is_none());
    }
}
