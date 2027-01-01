//! Curved surfaces: `DrawRectPatch` and `DrawTriPatch`.
//!
//! The vertices of the program are only points that pull at a surface. The processor calculates vertices that lie on it,
//! and they are drawn like those of `DrawIndexedPrimitiveUP`, with a description of their own.
use super::device::Device;
use super::draw::{dirty, Inner};
use super::objects::{Declaration, VertexElement};
use super::resource::INVALID_CALL;
use super::settings::Stream;
use crate::com::*;
use crate::context::half_to_float;
use crate::once;
use std::ops::Range;

const BEZIER: u32 = 0;
const SPLINE: u32 = 1;
/// Of Catmull and Rom. It goes through its points.
const THROUGH_POINTS: u32 = 2;

/// D3DRECTPATCH_INFO
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RectInfo {
    left: u32,
    top: u32,
    width: u32,
    height: u32,
    /// How many vertices lie between two rows.
    stride: u32,
    basis: u32,
    degree: u32,
}
/// D3DTRIPATCH_INFO
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct TriInfo {
    start: u32,
    count: u32,
    basis: u32,
    degree: u32,
}
narrow::same!(RectInfo, TriInfo);

/// A finished surface. Programs can keep one under a number, and draw it again without its points.
#[derive(Clone)]
pub struct Patch {
    elements: Vec<VertexElement>,
    vertices: Vec<u8>,
    stride: u32,
    indices: Vec<u8>,
}

// --- Curves ---

/// How strongly each point pulls at a place between 0 and 1.
fn weights(basis: u32, degree: usize, t: f32) -> Vec<f32> {
    if basis == THROUGH_POINTS {
        let (t2, t3) = (t * t, t * t * t);
        return vec![
            (-t3 + 2.0 * t2 - t) / 2.0, (3.0 * t3 - 5.0 * t2 + 2.0) / 2.0, (-3.0 * t3 + 4.0 * t2 + t) / 2.0, (t3 - t2) / 2.0,
        ];
    }
    let mut w = vec![1.0];
    for n in 1..=degree {
        w = (0..=n).map(|i| {
            let before = if i > 0 { w[i - 1] } else { 0.0 };
            let same = w.get(i).copied().unwrap_or(0.0);
            if basis == BEZIER {
                before * t + same * (1.0 - t)
            } else {
                (before * (t + (n - i) as f32) + same * ((i + 1) as f32 - t)) / n as f32
            }
        }).collect();
    }
    w
}
/// How that changes along the curve.
fn slopes(basis: u32, degree: usize, t: f32) -> Vec<f32> {
    if basis == THROUGH_POINTS {
        let t2 = t * t;
        return vec![
            (-3.0 * t2 + 4.0 * t - 1.0) / 2.0, (9.0 * t2 - 10.0 * t) / 2.0, (-9.0 * t2 + 8.0 * t + 1.0) / 2.0,
            (3.0 * t2 - 2.0 * t) / 2.0,
        ];
    }
    let lower = weights(basis, degree - 1, t);
    let factor = if basis == BEZIER { degree as f32 } else { 1.0 };
    (0..=degree).map(|i| {
        let before = if i > 0 { lower[i - 1] } else { 0.0 };
        (before - lower.get(i).copied().unwrap_or(0.0)) * factor
    }).collect()
}
/// Curves of Bezier share their last point with the next one. The others move on by one point.
fn curves(basis: u32, degree: u32, points: u32) -> Option<u32> {
    let is_known = match basis {
        BEZIER | SPLINE => matches!(degree, 1 | 2 | 3 | 5),
        THROUGH_POINTS => degree == 3,
        _ => false,
    };
    if !is_known || points <= degree {
        return None;
    }
    match basis {
        BEZIER => ((points - 1) % degree == 0).then_some((points - 1) / degree),
        _ => Some(points - degree),
    }
}
/// The first point of the curve at a place from 0 to 1 along all curves, and the place on that curve.
fn place_of(basis: u32, degree: u32, curves: u32, place: f32) -> (usize, f32) {
    let along = place * curves as f32;
    let curve = (along as u32).min(curves - 1);
    let step = if basis == BEZIER { degree } else { 1 };
    ((curve * step) as usize, along - curve as f32)
}

// --- Vertices ---

/// For one vertex of the surface: which points pull at it, and how much. Also for its two directions.
struct Mix {
    points: Vec<(usize, [f32; 3])>,
    at: [f32; 2],
}
type Four = [f32; 4];

fn sum(points: &[Four], mix: &Mix, which: usize) -> Four {
    let mut total = [0.0; 4];
    for (point, factors) in &mix.points {
        total.iter_mut().zip(points[*point]).for_each(|(t, v)| *t += v * factors[which]);
    }
    total
}
fn cross(a: Four, b: Four) -> Four {
    let c = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let length = c.iter().map(|n| n * n).sum::<f32>().sqrt();
    let over = if length > 0.0 { 1.0 / length } else { 0.0 };
    [c[0] * over, c[1] * over, c[2] * over, 1.0]
}
/// All kinds of numbers that vertices can have, the way that shaders see them.
fn read(kind: u8, b: &[u8]) -> Four {
    let float = |i: usize| f32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
    let word = |i: usize| u16::from_le_bytes([b[i * 2], b[i * 2 + 1]]);
    let short = |i: usize| f32::from(word(i) as i16);
    let bits = |i: u32| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) >> (i * 10) & 1023;
    let signed = |f: f32, most: f32| (f / most).max(-1.0);
    match kind {
        0 => [float(0), 0.0, 0.0, 1.0],
        1 => [float(0), float(1), 0.0, 1.0],
        2 => [float(0), float(1), float(2), 1.0],
        3 => [0, 1, 2, 3].map(float),
        4 => [2, 1, 0, 3].map(|i| f32::from(b[i]) / 255.0),
        5 => [0, 1, 2, 3].map(|i| f32::from(b[i])),
        6 => [short(0), short(1), 0.0, 1.0],
        7 => [0, 1, 2, 3].map(short),
        8 => [0, 1, 2, 3].map(|i| f32::from(b[i]) / 255.0),
        9 => [signed(short(0), 32767.0), signed(short(1), 32767.0), 0.0, 1.0],
        10 => [0, 1, 2, 3].map(|i| signed(short(i), 32767.0)),
        11 => [f32::from(word(0)) / 65535.0, f32::from(word(1)) / 65535.0, 0.0, 1.0],
        12 => [0, 1, 2, 3].map(|i| f32::from(word(i)) / 65535.0),
        13 => [bits(0) as f32, bits(1) as f32, bits(2) as f32, 1.0],
        14 => {
            let part = |i| signed(((bits(i) << 22) as i32 >> 22) as f32, 511.0);
            [part(0), part(1), part(2), 1.0]
        }
        15 => [half_to_float(word(0)), half_to_float(word(1)), 0.0, 1.0],
        16 => [0, 1, 2, 3].map(|i| half_to_float(word(i))),
        _ => [0.0, 0.0, 0.0, 1.0],
    }
}
/// What becomes of the parts of vertices, D3DDECLMETHOD.
mod method {
    pub const SAME: u8 = 0;
    pub const ALONG_U: u8 = 1;
    pub const ALONG_V: u8 = 2;
    pub const NORMAL: u8 = 3;
    pub const PLACE: u8 = 4;
}
fn finish(streams: &[Stream], from: &[VertexElement], numbers: &[usize], mixes: &[Mix], indices: Vec<u32>) -> Option<Patch> {
    const BYTES: u8 = 5;
    let mut elements = Vec::new();
    let mut columns: Vec<(u8, u8, Vec<Four>)> = Vec::new();
    let mut stride = 0;
    for e in from {
        // Most kinds become floats, which shaders do not see. Only bytes may be numbers of matrices.
        let kind = match e.method {
            method::SAME => if e.kind <= 3 || e.kind == BYTES { e.kind } else { 3 },
            method::ALONG_U | method::ALONG_V | method::NORMAL => 2,
            method::PLACE => 1,
            other => {
                once(format!("curved surfaces do not know the method {other} for parts of vertices"));
                continue;
            }
        };
        let points = if e.method == method::PLACE { Vec::new() } else {
            let stream = streams.get(usize::from(e.stream))?;
            let size = e.format()?.1 as usize;
            let point = |bytes: &[u8], n: &usize| {
                let first = stream.offset as usize + n * stream.stride as usize + usize::from(e.offset);
                Some(read(e.kind, bytes.get(first..first + size)?))
            };
            stream.buffer.as_ref()?.bytes(|bytes| numbers.iter().map(|n| point(bytes, n)).collect::<Option<Vec<_>>>())??
        };
        elements.push(VertexElement { stream: 0, offset: stride, kind, method: 0, ..*e });
        columns.push((e.method, kind, points));
        stride += if kind == BYTES { 4 } else { (u16::from(kind) + 1) * 4 };
    }
    let mut vertices = Vec::with_capacity(mixes.len() * usize::from(stride));
    for mix in mixes {
        for (method, kind, points) in &columns {
            let value = match *method {
                method::SAME => sum(points, mix, 0),
                method::ALONG_U => sum(points, mix, 1),
                method::ALONG_V => sum(points, mix, 2),
                method::NORMAL => cross(sum(points, mix, 1), sum(points, mix, 2)),
                _ => [mix.at[0], mix.at[1], 0.0, 1.0],
            };
            if *kind == BYTES {
                vertices.extend(value.map(|f| f.round() as u8));
            } else {
                value[..=usize::from(*kind)].iter().for_each(|f| vertices.extend(f.to_le_bytes()));
            }
        }
    }
    (stride > 0).then(|| Patch {
        elements, vertices, stride: stride.into(), indices: indices.iter().flat_map(|i| i.to_le_bytes()).collect(),
    })
}

// --- Surfaces ---

/// Into how many parts an edge is cut. More would only cost time.
fn parts(f: f32) -> u32 {
    const MOST: f32 = 256.0;
    if f.is_nan() { 1 } else { f.round().clamp(1.0, MOST) as u32 }
}
/// Edges may be cut into fewer parts than the inside. Their vertices move to the nearest cut, so that the next
/// surface with the same edge fits without a gap.
fn snap(place: f32, parts: u32) -> f32 {
    (place * parts as f32).round() / parts as f32
}
/// The edges are: the first row, the last column, the last row, the first column.
fn rectangle(info: &RectInfo, edges: [u32; 4]) -> Option<(Vec<usize>, Vec<Mix>, Vec<u32>)> {
    const MOST: u32 = 1 << 12;
    if info.width > MOST || info.height > MOST {
        return None;
    }
    let RectInfo { basis, degree, .. } = *info;
    let (across, down) = (curves(basis, degree, info.width)?, curves(basis, degree, info.height)?);
    let numbers = (0..info.height as usize).flat_map(|y| (0..info.width as usize).map(move |x| {
        info.left as usize + x + (info.top as usize + y) * info.stride as usize
    }));
    let (columns, rows) = (edges[0].max(edges[2]), edges[1].max(edges[3]));
    let mut mixes = Vec::new();
    for y in 0..=rows {
        for x in 0..=columns {
            let (mut u, mut v) = (x as f32 / columns as f32, y as f32 / rows as f32);
            if y == 0 || y == rows {
                u = snap(u, edges[if y == 0 { 0 } else { 2 }]);
            }
            if x == 0 || x == columns {
                v = snap(v, edges[if x == 0 { 3 } else { 1 }]);
            }
            let ((first_x, s), (first_y, t)) = (place_of(basis, degree, across, u), place_of(basis, degree, down, v));
            let degree = degree as usize;
            let (w, h) = (weights(basis, degree, s), weights(basis, degree, t));
            let (dw, dh) = (slopes(basis, degree, s), slopes(basis, degree, t));
            let mut points = Vec::with_capacity((degree + 1) * (degree + 1));
            for j in 0..=degree {
                for i in 0..=degree {
                    let point = first_x + i + (first_y + j) * info.width as usize;
                    points.push((point, [w[i] * h[j], dw[i] * h[j], w[i] * dh[j]]));
                }
            }
            mixes.push(Mix { points, at: [u, v] });
        }
    }
    let width = columns + 1;
    let cells = (0..rows).flat_map(|y| (0..columns).map(move |x| x + y * width));
    let indices = cells.flat_map(|i| [i, i + 1, i + width, i + 1, i + width + 1, i + width]).collect();
    Some((numbers.collect(), mixes, indices))
}
/// The points are in rows of 1, 2, 3 and so on, so the corners of a cubic one are 0, 6 and 9. The edges go from the
/// first point to the last one, from there to the beginning of the last row, and back.
fn triangle(info: &TriInfo, edges: [u32; 3]) -> Option<(Vec<usize>, Vec<Mix>, Vec<u32>)> {
    let degree = info.degree;
    if info.basis != BEZIER || !matches!(degree, 1 | 2 | 3 | 5) || info.count != (degree + 1) * (degree + 2) / 2 {
        return None;
    }
    let numbers: Range<usize> = info.start as usize..info.start as usize + info.count as usize;
    let rows = edges.into_iter().max()?;
    let corner = |row: u32| row * (row + 1) / 2;
    let mut mixes = Vec::new();
    for y in 0..=rows {
        for x in 0..=y {
            // How near the vertex is to the beginning and the end of the last row
            let (mut b, mut c) = ((y - x) as f32 / rows as f32, x as f32 / rows as f32);
            if x == y && y != rows {
                (b, c) = (0.0, snap(c, edges[0]));
            } else if y == rows {
                c = snap(c, edges[1]);
                b = 1.0 - c;
            } else if x == 0 {
                b = snap(b, edges[2]);
            }
            mixes.push(Mix { points: triangle_points(degree, 1.0 - b - c, b, c), at: [c, b + c] });
        }
    }
    let mut indices = Vec::new();
    for y in 0..rows {
        for x in 0..=y {
            let (above, below) = (corner(y) + x, corner(y + 1) + x);
            indices.extend([above, below + 1, below]);
            if x < y {
                indices.extend([above, above + 1, below + 1]);
            }
        }
    }
    Some((numbers.collect(), mixes, indices))
}
fn triangle_points(degree: u32, a: f32, b: f32, c: f32) -> Vec<(usize, [f32; 3])> {
    let factorial = |n: u32| (1..=n).product::<u32>() as f32;
    // The weight of a point, or nothing for one outside of the triangle
    let weight = |n: u32, i: i32, j: i32, k: i32| {
        if i < 0 || j < 0 || k < 0 {
            return 0.0;
        }
        let number = factorial(n) / (factorial(i as u32) * factorial(j as u32) * factorial(k as u32));
        number * a.powi(i) * b.powi(j) * c.powi(k)
    };
    let mut points = Vec::new();
    for row in 0..=degree as i32 {
        for column in 0..=row {
            let (i, j, k) = (degree as i32 - row, row - column, column);
            let (n, factor) = (degree - 1, degree as f32);
            let (to_a, to_b, to_c) = (weight(n, i - 1, j, k), weight(n, i, j - 1, k), weight(n, i, j, k - 1));
            points.push((points.len(), [weight(degree, i, j, k), (to_c - to_b) * factor, (to_b - to_a) * factor]));
        }
    }
    points
}

impl Inner {
    /// Without a description, the surface that the program has kept under the number is drawn.
    fn draw_patch(&mut self, device: &Ref<Device>, number: u32, new: Option<Option<Patch>>) -> Hresult {
        let patch = match new {
            Some(Some(patch)) => {
                if number != 0 {
                    self.patches.insert(number, patch.clone());
                }
                patch
            }
            None => match self.patches.get(&number) {
                Some(patch) => patch.clone(),
                None => return INVALID_CALL,
            },
            Some(None) => return INVALID_CALL,
        };
        const LIST: u32 = 4;
        const INDEX: usize = 4;
        let known = self.patch_declarations.iter().find(|d| d.elements == patch.elements).cloned();
        let declaration = known.unwrap_or_else(|| {
            let new = Declaration::new(device, patch.elements.clone());
            self.patch_declarations.push(new.clone());
            new
        });
        let before = self.now.declaration.replace(declaration);
        self.dirty = dirty::ALL;
        let count = patch.indices.len() / INDEX / 3;
        self.draw_given(device, LIST, &patch.vertices, patch.stride, Some((&patch.indices, true)), count as u32);
        self.now.declaration = before;
        self.dirty = dirty::ALL;
        S_OK
    }
    fn segments(&self) -> f32 {
        const PATCH_SEGMENTS: usize = 164;
        f32::from_bits(self.now.render[PATCH_SEGMENTS])
    }
}
type D = This<Device>;
pub unsafe extern "win64" fn DrawRectPatch(this: D, number: u32, segments: *const [f32; 4], info: *const RectInfo) -> Hresult {
    let device = this.object();
    let mut inner = device.lock();
    let new = info.as_ref().map(|info| {
        let edges = segments.as_ref().copied().unwrap_or([inner.segments(); 4]).map(parts);
        let (numbers, mixes, indices) = rectangle(info, edges)?;
        let from = inner.current_declaration(&device);
        finish(&inner.now.streams, &from.elements, &numbers, &mixes, indices)
    });
    inner.draw_patch(&device, number, new)
}
pub unsafe extern "win64" fn DrawTriPatch(this: D, number: u32, segments: *const [f32; 3], info: *const TriInfo) -> Hresult {
    let device = this.object();
    let mut inner = device.lock();
    let new = info.as_ref().map(|info| {
        let edges = segments.as_ref().copied().unwrap_or([inner.segments(); 3]).map(parts);
        let (numbers, mixes, indices) = triangle(info, edges)?;
        let from = inner.current_declaration(&device);
        // A triangle has no directions of its own.
        if from.elements.iter().any(|e| matches!(e.method, method::ALONG_U | method::ALONG_V)) {
            return None;
        }
        finish(&inner.now.streams, &from.elements, &numbers, &mixes, indices)
    });
    inner.draw_patch(&device, number, new)
}
pub unsafe extern "win64" fn DeletePatch(this: D, number: u32) -> Hresult {
    if this.lock().patches.remove(&number).is_some() { S_OK } else { INVALID_CALL }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-3, "{a} is not {b}");
    }
    #[test]
    fn curves_pull_with_all_of_their_strength() {
        for (basis, degree) in [(BEZIER, 1), (BEZIER, 3), (BEZIER, 5), (SPLINE, 2), (SPLINE, 3), (SPLINE, 5), (THROUGH_POINTS, 3)] {
            for t in [0.0, 0.3, 1.0] {
                near(weights(basis, degree, t).iter().sum(), 1.0);
                near(slopes(basis, degree, t).iter().sum(), 0.0);
                let step = 0.01;
                let (before, after) = (weights(basis, degree, t - step), weights(basis, degree, t + step));
                for (i, slope) in slopes(basis, degree, t).iter().enumerate() {
                    assert!(((after[i] - before[i]) / (2.0 * step) - slope).abs() < 0.01);
                }
            }
        }
        near(weights(SPLINE, 3, 0.0)[1], 2.0 / 3.0);
        near(weights(THROUGH_POINTS, 3, 1.0)[2], 1.0);
        assert_eq!((curves(BEZIER, 3, 7), curves(BEZIER, 3, 6), curves(SPLINE, 3, 6)), (Some(2), None, Some(3)));
    }
    #[test]
    fn triangles_have_their_corners() {
        let info = TriInfo { start: 2, count: 10, basis: BEZIER, degree: 3 };
        let (numbers, mixes, indices) = triangle(&info, [2, 3, 1]).unwrap();
        assert_eq!((numbers[0], numbers.len(), mixes.len(), indices.len()), (2, 10, 10, 27));
        for (vertex, point) in [(0, 0), (6, 6), (9, 9)] {
            near(mixes[vertex].points[point].1[0], 1.0);
        }
        for mix in &mixes {
            near(mix.points.iter().map(|p| p.1[0]).sum(), 1.0);
            near(mix.points.iter().map(|p| p.1[1]).sum(), 0.0);
        }
        assert!(indices.iter().all(|i| *i < 10));
    }
}
