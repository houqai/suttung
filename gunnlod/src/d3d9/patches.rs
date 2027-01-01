//! Curved surfaces: `DrawRectPatch` and `DrawTriPatch`, and triangles that `SetNPatchMode` makes round.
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
/// Vertices from the memory of the program take the place of the first stream, with the size of one.
type Given<'a> = Option<(&'a [u8], u32)>;
fn finish(
    streams: &[Stream], given: Given, from: &[VertexElement], numbers: &[usize], mixes: &[Mix], indices: Vec<u32>,
) -> Option<Patch> {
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
            let given = given.filter(|_| e.stream == 0);
            let (start, stride) = given.map_or((stream.offset, stream.stride), |(_, stride)| (0, stride));
            let point = |bytes: &[u8], n: &usize| {
                let first = start as usize + n * stride as usize + usize::from(e.offset);
                Some(read(e.kind, bytes.get(first..first + size)?))
            };
            let all = |bytes: &[u8]| numbers.iter().map(|n| point(bytes, n)).collect::<Option<Vec<_>>>();
            match given {
                Some((bytes, _)) => all(bytes)?,
                None => stream.buffer.as_ref()?.bytes(all)??,
            }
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

// --- Round triangles ---

type Three = [f32; 3];
fn mixed(parts: &[(Three, f32)]) -> Three {
    std::array::from_fn(|i| parts.iter().map(|(v, factor)| v[i] * factor).sum())
}
fn dot(a: Three, b: Three) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}
fn unit(v: Three) -> Three {
    let length = dot(v, v).sqrt();
    if length > 0.0 { v.map(|n| n / length) } else { v }
}
/// The surface over a triangle that is at a right angle to the normals in its corners. This is the "curved PN triangle"
/// of Vlachos, Peters, Boyd and Mitchell, which Direct3D describes as N-patch.
struct Round {
    corners: [Three; 3],
    normals: [Three; 3],
    /// Two points for each edge, the nearer one to its first corner first. The edges begin at corners 0, 1 and 2.
    edges: [[Three; 2]; 3],
    middle: Three,
    /// The normals in the middle of the edges.
    between: [Three; 3],
}
impl Round {
    fn new(corners: [Three; 3], normals: [Three; 3]) -> Round {
        let next = |i: usize| (i + 1) % 3;
        // A third of the way to the other corner, moved to the plane that the normal stands on.
        let point = |from: usize, to: usize| {
            let way = mixed(&[(corners[to], 1.0), (corners[from], -1.0)]);
            mixed(&[(corners[from], 2.0 / 3.0), (corners[to], 1.0 / 3.0), (normals[from], -dot(way, normals[from]) / 3.0)])
        };
        let edges = [0, 1, 2].map(|i| [point(i, next(i)), point(next(i), i)]);
        let center = mixed(&corners.map(|c| (c, 1.0 / 3.0)));
        let around = mixed(&[0, 1, 2].map(|i| (mixed(&[(edges[i][0], 1.0), (edges[i][1], 1.0)]), 1.0 / 6.0)));
        let between = [0, 1, 2].map(|i| {
            let way = mixed(&[(corners[next(i)], 1.0), (corners[i], -1.0)]);
            let both = mixed(&[(normals[i], 1.0), (normals[next(i)], 1.0)]);
            let length = dot(way, way);
            let factor = if length > 0.0 { 2.0 * dot(way, both) / length } else { 0.0 };
            unit(mixed(&[(both, 1.0), (way, -factor)]))
        });
        Round { corners, normals, edges, middle: mixed(&[(around, 1.5), (center, -0.5)]), between }
    }
    /// At a place that is given by how near each corner is.
    fn position(&self, near: Three) -> Three {
        let mut parts = vec![(self.middle, 6.0 * near[0] * near[1] * near[2])];
        for i in 0..3 {
            let (a, b) = (near[i], near[(i + 1) % 3]);
            parts.extend([(self.corners[i], a.powi(3)), (self.edges[i][0], 3.0 * a * a * b), (self.edges[i][1], 3.0 * a * b * b)]);
        }
        mixed(&parts)
    }
    fn normal(&self, near: Three) -> Three {
        let mut parts = Vec::with_capacity(6);
        for i in 0..3 {
            parts.extend([(self.normals[i], near[i].powi(2)), (self.between[i], 2.0 * near[i] * near[(i + 1) % 3])]);
        }
        unit(mixed(&parts))
    }
}
/// Cuts all triangles into `parts` for each edge. `corners` are three numbers of vertices for each of them.
fn rounded(
    streams: &[Stream], given: Given, from: &[VertexElement], corners: &[usize], parts: u32, is_linear: [bool; 2],
) -> Option<Patch> {
    const POSITION: u8 = 0;
    const NORMAL: u8 = 3;
    const THREE_FLOATS: u8 = 2;
    let of = |usage: u8| move |e: &&VertexElement| (e.usage, e.index) == (usage, 0);
    if from.iter().find(of(POSITION))?.kind != THREE_FLOATS {
        return None;
    }
    from.iter().find(of(NORMAL))?;
    let places: Vec<Three> = (0..=parts).flat_map(|y| (0..=y).map(move |x| {
        let n = parts as f32;
        [1.0 - y as f32 / n, (y - x) as f32 / n, x as f32 / n]
    })).collect();
    let mut mixes = Vec::with_capacity(corners.len() / 3 * places.len());
    let mut indices = Vec::with_capacity(corners.len() * (parts * parts) as usize);
    for triangle in 0..corners.len() / 3 {
        let first = mixes.len() as u32;
        mixes.extend(places.iter().map(|near| Mix {
            points: (0..3).map(|i| (triangle * 3 + i, [near[i], 0.0, 0.0])).collect(), at: [near[2], near[1] + near[2]],
        }));
        for y in 0..parts {
            for x in 0..=y {
                let (above, below) = (first + y * (y + 1) / 2 + x, first + (y + 1) * (y + 2) / 2 + x);
                indices.extend([above, below, below + 1]);
                if x < y {
                    indices.extend([above, below + 1, above + 1]);
                }
            }
        }
    }
    // All that is not a place or a normal changes evenly. Those come from the corners, whose vertices are there already.
    let plain: Vec<VertexElement> = from.iter().map(|e| VertexElement { method: method::SAME, ..*e }).collect();
    let mut patch = finish(streams, given, &plain, corners, &mixes, indices)?;
    let offset = |usage| patch.elements.iter().find(of(usage)).map(|e| usize::from(e.offset));
    let (position, normal, stride) = (offset(POSITION)?, offset(NORMAL)?, patch.stride as usize);
    let last_row = places.len() - 1 - parts as usize;
    for vertices in patch.vertices.chunks_exact_mut(stride * places.len()) {
        let at = |vertex: usize, offset: usize| {
            let bytes = &vertices[vertex * stride + offset..];
            std::array::from_fn(|i| f32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()))
        };
        let tips = [0, last_row, places.len() - 1];
        let round = Round::new(tips.map(|v| at(v, position)), tips.map(|v| at(v, normal)).map(unit));
        for (vertex, near) in vertices.chunks_exact_mut(stride).zip(&places) {
            let mut put = |offset: usize, v: Three| {
                vertex[offset..offset + 12].as_chunks_mut().0.iter_mut().zip(v).for_each(|(to, n)| *to = n.to_le_bytes());
            };
            if !is_linear[0] {
                put(position, round.position(*near));
            }
            if !is_linear[1] {
                put(normal, round.normal(*near));
            }
        }
    }
    Some(patch)
}

impl Inner {
    /// Into how many parts the edges of usual triangles are cut. Direct3D 8 has a render state for that.
    fn roundness(&self, device: &Device) -> u32 {
        if self.is_finished { 1 } else { parts(if device.is_eight { self.segments() } else { self.round_segments }) }
    }
    pub(super) fn is_round(&self, device: &Device, primitive: u32) -> bool {
        const TRIANGLES: std::ops::RangeInclusive<u32> = 4..=6;
        TRIANGLES.contains(&primitive) && self.roundness(device) > 1 && self.instances() == 1
    }
    /// Draws triangles that are cut into smaller ones. `vertices` are the numbers of their vertices, in the order of the
    /// primitive. Returns false if they have no normals, so that they stay as they are.
    pub(super) fn draw_round(&mut self, device: &Ref<Device>, primitive: u32, vertices: &[usize], given: Given) -> bool {
        const STRIP: u32 = 5;
        const FAN: u32 = 6;
        const POSITION_DEGREE: usize = 172;
        const NORMAL_DEGREE: usize = 173;
        const LINEAR: u32 = 1;
        let corners: Vec<usize> = match primitive {
            STRIP => vertices.windows(3).enumerate().flat_map(|(i, v)| if i % 2 == 0 { [v[0], v[1], v[2]] } else { [v[0], v[2], v[1]] })
                .collect(),
            FAN => vertices.get(1..).unwrap_or(&[]).windows(2).flat_map(|v| [v[0], v[1], vertices[0]]).collect(),
            _ => vertices.to_vec(),
        };
        let from = self.current_declaration(device);
        let is_linear = [POSITION_DEGREE, NORMAL_DEGREE].map(|state| self.now.render[state] == LINEAR);
        let patch = rounded(&self.now.streams, given, &from.elements, &corners, self.roundness(device), is_linear);
        patch.is_some_and(|patch| {
            self.draw_finished(device, &patch);
            true
        })
    }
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
        self.draw_finished(device, &patch);
        S_OK
    }
    fn draw_finished(&mut self, device: &Ref<Device>, patch: &Patch) {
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
        // These triangles are small enough.
        self.is_finished = true;
        self.draw_given(device, LIST, &patch.vertices, patch.stride, Some((&patch.indices, true)), count as u32);
        self.is_finished = false;
        self.now.declaration = before;
        self.dirty = dirty::ALL;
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
        finish(&inner.now.streams, None, &from.elements, &numbers, &mixes, indices)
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
        finish(&inner.now.streams, None, &from.elements, &numbers, &mixes, indices)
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
    fn round_triangles_follow_a_ball() {
        // Over an eighth of a ball the surface is flatter than the ball. The middle of an edge is at 5/8 by the formula.
        let corners = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        assert_eq!(Round::new(corners, corners).position([0.5, 0.5, 0.0]), [0.625, 0.625, 0.0]);
        // Over a smaller part, all places are nearly as far from the centre as the corners. Flat ones would be at 0.96.
        let corners = [[1.0, 0.3, 0.3], [0.3, 1.0, 0.3], [0.3, 0.3, 1.0]].map(|c| unit(mixed(&[(c, 1.0), ([1.0; 3], 0.3)])));
        let round = Round::new(corners, corners);
        for (i, corner) in corners.into_iter().enumerate() {
            let near = std::array::from_fn(|n| if n == i { 1.0 } else { 0.0 });
            let (position, normal) = (round.position(near), round.normal(near));
            assert!(dot(position, corner) > 0.9999 && dot(normal, corner) > 0.9999, "{position:?} {normal:?}");
        }
        for near in [[0.5, 0.5, 0.0], [0.25, 0.25, 0.5], [0.4, 0.3, 0.3]] {
            let (position, normal) = (round.position(near), round.normal(near));
            assert!((dot(position, position).sqrt() - 1.0).abs() < 0.01, "{position:?}");
            assert!(dot(unit(position), normal) > 0.99, "{normal:?}");
        }
        // With equal normals it stays flat.
        let flat = Round::new([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0; 3]], [[0.0, 0.0, 1.0]; 3]);
        near(flat.position([0.2, 0.5, 0.3])[0], 0.2);
        near(flat.position([0.2, 0.5, 0.3])[2], 0.0);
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
