//! The fixed function triangle and quad tessellation pattern of Direct3D 11.
//!
//! Geometry shaders see the triangles of the tessellator, so the points and the connections
//! between them must follow the fixed function pattern. The Direct3D 11 reference tessellator
//! describes that pattern with fixed point arithmetic and concentric rings. This module makes the
//! same points and triangles for a patch. Points are in the domain coordinates of Direct3D: (u, v)
//! for quads and (u, v) with w = 1 - u - v for triangles.
//!
//! The rules and fixed point tables follow the Microsoft Direct3D 11 reference tessellator, which
//! accompanies the specification under the MIT license.

const ONE: u32 = 1 << 16;
const ONE_HALF: u32 = ONE >> 1;
const ONE_THIRD: u32 = 0x5555;
const TWO_THIRDS: u32 = 0xaaaa;
const INTEGER_MASK: u32 = 0x7fff0000;

/// Reciprocals of the numbers of segments, in fixed point.
const RECIPROCAL: [u32; 65] = [
    0xffffffff, 0x10000, 0x8000, 0x5555, 0x4000, 0x3333, 0x2aab, 0x2492, 0x2000, 0x1c72, 0x199a, 0x1746,
    0x1555, 0x13b1, 0x1249, 0x1111, 0x1000, 0xf0f, 0xe39, 0xd79, 0xccd, 0xc31, 0xba3, 0xb21, 0xaab, 0xa3d,
    0x9d9, 0x97b, 0x925, 0x8d4, 0x889, 0x842, 0x800, 0x7c2, 0x788, 0x750, 0x71c, 0x6eb, 0x6bd, 0x690, 0x666,
    0x63e, 0x618, 0x5f4, 0x5d1, 0x5b0, 0x591, 0x572, 0x555, 0x539, 0x51f, 0x505, 0x4ec, 0x4d5, 0x4be, 0x4a8,
    0x492, 0x47e, 0x46a, 0x457, 0x444, 0x432, 0x421, 0x410, 0x400,
];
/// The position of each point on a half edge after the ruler function split it.
const FINAL_POINT_POSITION: [i32; 33] = [
    0, 32, 16, 8, 17, 4, 18, 9, 19, 2, 20, 10, 21, 5, 22, 11, 23, 1, 24, 12, 25, 6, 26, 13, 27, 3, 28, 14, 29,
    7, 30, 15, 31,
];
const LOOP_START: [i32; 33] = [
    1, 1, 17, 9, 9, 5, 5, 5, 5, 3, 3, 3, 3, 3, 3, 3, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
];
const LOOP_END: [i32; 33] = [
    0, 0, 17, 17, 25, 25, 25, 25, 29, 29, 29, 29, 29, 29, 29, 29, 31, 31, 31, 31, 31, 31, 31, 31, 31, 31, 31, 31,
    31, 31, 31, 31, 32,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Parity {
    #[default]
    Even,
    Odd,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Partition {
    Integer,
    Pow2,
    Odd,
    Even,
}

impl Partition {
    fn from_code(code: u32) -> Option<Partition> {
        match code {
            1 => Some(Partition::Integer),
            2 => Some(Partition::Pow2),
            3 => Some(Partition::Odd),
            4 => Some(Partition::Even),
            _ => None,
        }
    }

    fn is_integer(self) -> bool {
        matches!(self, Partition::Integer | Partition::Pow2)
    }

    fn bounds(self) -> (f32, f32) {
        if self == Partition::Odd {
            (1.0, 63.0)
        } else if self == Partition::Even {
            (2.0, 64.0)
        } else {
            (1.0, 64.0)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Diagonals {
    InsideToOutside,
    InsideToOutsideExceptMiddle,
    Mirrored,
}

#[derive(Clone, Copy, Default)]
struct FactorContext {
    inv_floor: u32,
    inv_ceil: u32,
    fraction: u32,
    half_points: i32,
    split: i32,
}

#[derive(Clone, Copy, Default)]
struct Triangle {
    outside: [u32; 3],
    inside: u32,
    outside_parity: [Parity; 3],
    inside_parity: Parity,
    outside_ctx: [FactorContext; 3],
    inside_ctx: FactorContext,
    outside_points: [i32; 3],
    inside_points: i32,
    inside_base: i32,
    minimum: bool,
    culled: bool,
}

#[derive(Clone, Copy, Default)]
struct Quad {
    outside: [u32; 4],
    inside: [u32; 2],
    outside_parity: [Parity; 4],
    inside_parity: [Parity; 2],
    outside_ctx: [FactorContext; 4],
    inside_ctx: [FactorContext; 2],
    outside_points: [i32; 4],
    inside_points: [i32; 2],
    inside_base: i32,
    minimum: bool,
    culled: bool,
}

#[derive(Clone, Default)]
struct Patch1 {
    inside_delta: i32,
    inside_bad: i32,
    inside_replace: i32,
    outside_base: i32,
    outside_delta: i32,
    outside_bad: i32,
    outside_replace: i32,
}

#[derive(Clone, Default)]
struct Patch2 {
    base: i32,
    end: i32,
    bad: i32,
    replace: i32,
}

struct Builder {
    clockwise: bool,
    points: Vec<[f32; 2]>,
    indices: Vec<u32>,
    using1: bool,
    using2: bool,
    patch1: Patch1,
    patch2: Patch2,
}

/// The points of a patch and the triangle list between them.
pub struct Mesh {
    /// Direct3D domain coordinates. For a triangle the third coordinate is one minus both.
    pub points: Vec<[f32; 2]>,
    /// Three entries for each triangle, in Direct3D's declared winding.
    pub indices: Vec<u32>,
}

/// Keep patch numbers intact even when a single patch spans several dispatches.
pub fn batches(
    patches: u32, per_instance: u32, limit: usize, mut pattern: impl FnMut(u32) -> Option<Mesh>,
    mut submit: impl FnMut(&[f32], &[u32], bool) -> Option<()>,
) -> Option<()> {
    let mut coordinates = Vec::new();
    let mut ids = Vec::new();
    for patch in 0..patches {
        let mesh = pattern(patch)?;
        for triangle in mesh.indices.chunks_exact(3) {
            if ids.len() == limit {
                submit(&coordinates, &ids, true)?;
                coordinates.clear();
                ids.clear();
            }
            ids.push(patch % per_instance);
            for &corner in triangle {
                let point = mesh.points[corner as usize];
                // The domain kernel reads the absolute patch number from the bits of this float.
                coordinates.extend_from_slice(&[point[0], point[1], f32::from_bits(patch), 0.0]);
            }
        }
    }
    if !ids.is_empty() {
        submit(&coordinates, &ids, false)?;
    }
    Some(())
}

#[test]
fn split_patch_between_dispatches() {
    let mut seen = Vec::new();
    batches(4, 2, 3, |_| Some(Mesh { points: vec![[0.0; 2]], indices: vec![0; 6] }), |coords, ids, more| {
        assert_eq!(coords.len(), ids.len() * 12);
        assert_eq!(ids.len(), if more { 3 } else { 2 });
        for (triangle, id) in coords.chunks_exact(12).zip(ids) {
            seen.push((triangle[2].to_bits(), *id));
        }
        Some(())
    }).unwrap();
    assert_eq!(seen, [(0,0), (0,0), (1,1), (1,1), (2,0), (2,0), (3,1), (3,1)]);
}

fn to_fixed(value: f32) -> u32 {
    if value.is_nan() || value <= 0.0 {
        return 0;
    }
    let scaled = value as f64 * ONE as f64;
    if scaled >= u32::MAX as f64 {
        return u32::MAX;
    }
    scaled.round_ties_even() as u32
}

fn to_float(value: u32) -> f32 {
    value as f32 / ONE as f32
}

/// Direct3D clamps a NaN factor to the lower bound.
fn clamp_factor(value: f32, lower: f32, upper: f32) -> f32 {
    if value.is_nan() || value < lower {
        lower
    } else if value > upper {
        upper
    } else {
        value
    }
}

fn is_even(value: f32) -> bool {
    (value as i32) & 1 == 0
}

fn fxp_ceil(value: u32) -> u32 {
    if value & 0xffff != 0 {
        (value & INTEGER_MASK) + ONE
    } else {
        value
    }
}

fn fxp_floor(value: u32) -> u32 {
    value & INTEGER_MASK
}

fn remove_msb(value: u32) -> u32 {
    if value == 0 {
        0
    } else {
        value & !(1 << (31 - value.leading_zeros()))
    }
}

fn number_of_points(factor: u32, odd: bool) -> i32 {
    let half = (factor + 1) / 2;
    if odd {
        (((fxp_ceil(ONE_HALF + half) * 2) >> 16)) as i32
    } else {
        (((fxp_ceil(half) * 2) >> 16) + 1) as i32
    }
}

fn factor_context(factor: u32, parity: Parity) -> FactorContext {
    let odd = parity == Parity::Odd;
    let mut half = (factor + 1) / 2;
    if odd || half == ONE_HALF {
        half += ONE_HALF;
    }
    let floor_half = fxp_floor(half);
    let ceil_half = fxp_ceil(half);
    let half_points = (ceil_half >> 16) as i32;
    let split = if ceil_half == floor_half {
        half_points + 1
    } else if odd {
        if floor_half == ONE {
            0
        } else {
            (remove_msb((floor_half >> 16).wrapping_sub(1)) << 1) as i32 + 1
        }
    } else {
        (remove_msb(floor_half >> 16) << 1) as i32 + 1
    };
    let mut floor_segments = ((floor_half * 2) >> 16) as usize;
    let mut ceil_segments = ((ceil_half * 2) >> 16) as usize;
    if odd {
        floor_segments -= 1;
        ceil_segments -= 1;
    }
    FactorContext {
        inv_floor: RECIPROCAL[floor_segments],
        inv_ceil: RECIPROCAL[ceil_segments],
        fraction: half - floor_half,
        half_points,
        split,
    }
}

fn place_point(ctx: &FactorContext, point: i32, odd: bool) -> u32 {
    let mut point = point;
    let mut flip = false;
    if point >= ctx.half_points {
        point = (ctx.half_points << 1) - point;
        if odd {
            point -= 1;
        }
        flip = true;
    }
    if point == ctx.half_points {
        return ONE_HALF;
    }
    let ceil_index = point as u32;
    let mut floor_index = ceil_index;
    if point > ctx.split {
        floor_index = floor_index.wrapping_sub(1);
    }
    let floor_at = floor_index.wrapping_mul(ctx.inv_floor);
    let ceil_at = ceil_index.wrapping_mul(ctx.inv_ceil);
    let mut at = floor_at.wrapping_mul(ONE - ctx.fraction)
        .wrapping_add(ceil_at.wrapping_mul(ctx.fraction))
        .wrapping_add(ONE_HALF) >> 16;
    if flip {
        at = ONE.wrapping_sub(at);
    }
    at
}

fn process_triangle(partition: Partition, edges: [f32; 3], inside: f32) -> Triangle {
    let mut out = Triangle::default();
    if edges.iter().any(|&e| !(e > 0.0)) {
        out.culled = true;
        return out;
    }
    let (mut lower, upper) = partition.bounds();
    let mut outside = edges.map(|e| clamp_factor(e, lower, upper));
    if partition.is_integer() {
        outside = outside.map(f32::ceil);
    }
    let mut inside = inside;
    if partition == Partition::Odd {
        let epsilon = 1.0 / ONE as f32;
        if outside.iter().any(|&e| e > 1.0 + epsilon / 2.0) {
            lower = 1.0 + epsilon;
        }
    }
    inside = clamp_factor(inside, lower, upper);
    if partition.is_integer() {
        inside = inside.ceil();
    }
    if partition.is_integer() {
        for edge in 0..3 {
            out.outside_parity[edge] = if is_even(outside[edge]) { Parity::Even } else { Parity::Odd };
        }
        out.inside_parity = if is_even(inside) || inside == 1.0 { Parity::Even } else { Parity::Odd };
    } else {
        let parity = if partition == Partition::Odd { Parity::Odd } else { Parity::Even };
        out.outside_parity = [parity; 3];
        out.inside_parity = parity;
    }
    out.outside = outside.map(to_fixed);
    out.inside = to_fixed(inside);
    if (partition.is_integer() || partition == Partition::Odd)
        && out.inside == ONE && out.outside.iter().all(|&e| e == ONE)
    {
        out.minimum = true;
        return out;
    }
    for edge in 0..3 {
        out.outside_ctx[edge] = factor_context(out.outside[edge], out.outside_parity[edge]);
    }
    out.inside_ctx = factor_context(out.inside, out.inside_parity);
    let mut total = 0;
    for edge in 0..3 {
        out.outside_points[edge] = number_of_points(out.outside[edge], out.outside_parity[edge] == Parity::Odd);
        total += out.outside_points[edge];
    }
    total -= 3;
    out.inside_points = number_of_points(out.inside, out.inside_parity == Parity::Odd)
        .max(if out.inside_parity == Parity::Odd { 4 } else { 3 });
    out.inside_base = total;
    out
}

fn process_quad(partition: Partition, edges: [f32; 4], inside: [f32; 2]) -> Quad {
    let mut out = Quad::default();
    if edges.iter().any(|&e| !(e > 0.0)) {
        out.culled = true;
        return out;
    }
    let (mut lower, upper) = partition.bounds();
    let mut outside = edges.map(|e| clamp_factor(e, lower, upper));
    if partition.is_integer() {
        outside = outside.map(f32::ceil);
    }
    if partition == Partition::Odd {
        let epsilon = 1.0 / ONE as f32;
        let threshold = 1.0 + epsilon / 2.0;
        if outside.iter().any(|&e| e > threshold) || inside.iter().any(|&e| e > threshold) {
            lower = 1.0 + epsilon;
        }
    }
    let mut inside = inside.map(|e| clamp_factor(e, lower, upper));
    if partition.is_integer() {
        inside = inside.map(f32::ceil);
    }
    if partition.is_integer() {
        for edge in 0..4 {
            out.outside_parity[edge] = if is_even(outside[edge]) { Parity::Even } else { Parity::Odd };
        }
        for axis in 0..2 {
            out.inside_parity[axis] =
                if is_even(inside[axis]) || inside[axis] == 1.0 { Parity::Even } else { Parity::Odd };
        }
    } else {
        let parity = if partition == Partition::Odd { Parity::Odd } else { Parity::Even };
        out.outside_parity = [parity; 4];
        out.inside_parity = [parity; 2];
    }
    out.outside = outside.map(to_fixed);
    out.inside = inside.map(to_fixed);
    if (partition.is_integer() || partition == Partition::Odd)
        && out.outside.iter().all(|&e| e == ONE) && out.inside.iter().all(|&e| e == ONE)
    {
        out.minimum = true;
        return out;
    }
    for edge in 0..4 {
        out.outside_ctx[edge] = factor_context(out.outside[edge], out.outside_parity[edge]);
    }
    for axis in 0..2 {
        out.inside_ctx[axis] = factor_context(out.inside[axis], out.inside_parity[axis]);
    }
    let mut total = 0;
    for edge in 0..4 {
        out.outside_points[edge] = number_of_points(out.outside[edge], out.outside_parity[edge] == Parity::Odd);
        total += out.outside_points[edge];
    }
    total -= 4;
    for axis in 0..2 {
        out.inside_points[axis] = number_of_points(out.inside[axis], out.inside_parity[axis] == Parity::Odd)
            .max(if out.inside_parity[axis] == Parity::Odd { 4 } else { 3 });
    }
    out.inside_base = total;
    out
}

impl Builder {
    fn new(clockwise: bool) -> Builder {
        Builder { clockwise, points: Vec::new(), indices: Vec::new(), using1: false, using2: false,
            patch1: Patch1::default(), patch2: Patch2::default() }
    }

    fn patch_index(&self, mut index: i32) -> i32 {
        if self.using1 {
            let p = &self.patch1;
            if index >= p.outside_base {
                if index == p.outside_bad {
                    index = p.outside_replace;
                } else {
                    index += p.outside_delta;
                }
            } else if index == p.inside_bad {
                index = p.inside_replace;
            } else {
                index += p.inside_delta;
            }
        } else if self.using2 {
            let p = &self.patch2;
            if index >= p.base {
                if index == p.bad {
                    index = p.replace;
                } else {
                    index = p.end - index;
                }
            } else if index == p.bad {
                index = p.replace;
            }
        }
        index
    }

    fn push_index(&mut self, index: i32) {
        self.indices.push(self.patch_index(index) as u32);
    }

    fn define_point(&mut self, u: u32, v: u32) {
        self.points.push([to_float(u), to_float(v)]);
    }

    fn define_triangle(&mut self, a: i32, b: i32, c: i32) {
        let (second, third) = if self.clockwise { (b, c) } else { (c, b) };
        self.push_index(a);
        self.push_index(second);
        self.push_index(third);
    }
}

fn stitch_regular(builder: &mut Builder, trapezoid: bool, diagonals: Diagonals, inside_count: i32,
    inside_base: i32, outside_base: i32) {
    let mut inside = inside_base;
    let mut outside = outside_base;
    if trapezoid {
        builder.define_triangle(outside, outside + 1, inside);
        outside += 1;
    }
    match diagonals {
        Diagonals::InsideToOutside => {
            for _ in 0..inside_count - 1 {
                builder.define_triangle(inside, outside, outside + 1);
                builder.define_triangle(inside, outside + 1, inside + 1);
                inside += 1;
                outside += 1;
            }
        }
        Diagonals::InsideToOutsideExceptMiddle => {
            for _ in 0..inside_count / 2 - 1 {
                builder.define_triangle(outside, outside + 1, inside);
                builder.define_triangle(inside, outside + 1, inside + 1);
                inside += 1;
                outside += 1;
            }
            builder.define_triangle(outside, inside + 1, inside);
            builder.define_triangle(outside, outside + 1, inside + 1);
            inside += 1;
            outside += 1;
            for _ in inside_count / 2 + 1..inside_count {
                builder.define_triangle(outside, outside + 1, inside);
                builder.define_triangle(inside, outside + 1, inside + 1);
                inside += 1;
                outside += 1;
            }
        }
        Diagonals::Mirrored => {
            for _ in 0..inside_count / 2 {
                builder.define_triangle(outside, inside + 1, inside);
                builder.define_triangle(outside, outside + 1, inside + 1);
                inside += 1;
                outside += 1;
            }
            for _ in inside_count / 2..inside_count - 1 {
                builder.define_triangle(inside, outside, outside + 1);
                builder.define_triangle(inside, outside + 1, inside + 1);
                inside += 1;
                outside += 1;
            }
        }
    }
    if trapezoid {
        builder.define_triangle(outside, outside + 1, inside);
    }
}

fn stitch_transition(builder: &mut Builder, inside_base: i32, inside_half: i32, inside_parity: Parity,
    outside_base: i32, outside_half: i32, outside_parity: Parity) {
    let mut inside_half = inside_half;
    let mut outside_half = outside_half;
    if inside_parity == Parity::Odd {
        inside_half -= 1;
    }
    if outside_parity == Parity::Odd {
        outside_half -= 1;
    }
    let mut inside = inside_base;
    let mut outside = outside_base;
    let start = LOOP_START[inside_half as usize].min(LOOP_START[outside_half as usize]);
    let end = LOOP_END[inside_half as usize].max(LOOP_END[outside_half as usize]);
    if FINAL_POINT_POSITION[0] < outside_half {
        builder.define_triangle(outside, outside + 1, inside);
        outside += 1;
    }
    for i in start..=end {
        let position = FINAL_POINT_POSITION[i as usize];
        if position < inside_half {
            builder.define_triangle(inside, outside, inside + 1);
            inside += 1;
        }
        if position < outside_half {
            builder.define_triangle(outside, outside + 1, inside);
            outside += 1;
        }
    }
    if inside_parity != outside_parity || inside_parity == Parity::Odd {
        if inside_parity == outside_parity {
            builder.define_triangle(inside, outside, inside + 1);
            builder.define_triangle(inside + 1, outside, outside + 1);
            inside += 1;
            outside += 1;
        } else if inside_parity == Parity::Even {
            builder.define_triangle(inside, outside, outside + 1);
            outside += 1;
        } else {
            builder.define_triangle(inside, outside, inside + 1);
            inside += 1;
        }
    }
    for i in (start..=end).rev() {
        let position = FINAL_POINT_POSITION[i as usize];
        if position < outside_half {
            builder.define_triangle(outside, outside + 1, inside);
            outside += 1;
        }
        if position < inside_half {
            builder.define_triangle(inside, outside, inside + 1);
            inside += 1;
        }
    }
    if FINAL_POINT_POSITION[0] < outside_half {
        builder.define_triangle(outside, outside + 1, inside);
    }
}

fn generate_triangle_points(out: &Triangle, builder: &mut Builder) {
    for edge in 0..3 {
        let side = edge & 1;
        let end = out.outside_points[edge] - 1;
        for p in 0..end {
            let q = if side != 0 { p } else { end - p };
            let at = place_point(&out.outside_ctx[edge], q, out.outside_parity[edge] == Parity::Odd);
            match edge {
                0 => builder.define_point(0, at),
                1 => builder.define_point(at, 0),
                _ => builder.define_point(at, ONE.wrapping_sub(at)),
            }
        }
    }
    let odd_inside = out.inside_parity == Parity::Odd;
    let rings = out.inside_points >> 1;
    for ring in 1..rings {
        let start = ring;
        let end = out.inside_points - 1 - ring;
        for edge in 0..3 {
            let side = edge & 1;
            let mut perpendicular = place_point(&out.inside_ctx, start, odd_inside);
            perpendicular = ((perpendicular as u64 * TWO_THIRDS as u64 + ONE_HALF as u64) >> 16) as u32;
            for p in start..end {
                let q = if side != 0 { p } else { end - (p - start) };
                let at = place_point(&out.inside_ctx, q, odd_inside);
                let other = at.wrapping_sub((perpendicular + 1) / 2);
                match edge {
                    0 => builder.define_point(perpendicular, other),
                    1 => builder.define_point(other, perpendicular),
                    _ => builder.define_point(other, ONE.wrapping_sub(other).wrapping_sub(perpendicular)),
                }
            }
        }
    }
    if !odd_inside {
        builder.define_point(ONE_THIRD, ONE_THIRD);
    }
}

fn generate_triangle_connectivity(out: &Triangle, builder: &mut Builder) {
    let rings = (out.inside_points + 1) >> 1;
    let mut outside_ctx = out.outside_ctx;
    let mut outside_parity = out.outside_parity;
    let mut outside_points = out.outside_points;
    let mut inside_base = out.inside_base;
    let mut outside_base = 0;
    for ring in 1..rings {
        let inside_points = out.inside_points - 2 * ring;
        let first_inside = inside_base;
        let first_outside = outside_base;
        for edge in 0..3 {
            let triangles = inside_points + outside_points[edge] - 2;
            let (inside_at, outside_at) = if edge == 2 {
                builder.patch1 = Patch1 {
                    inside_delta: inside_base,
                    inside_bad: inside_points - 1,
                    inside_replace: first_inside,
                    outside_base: inside_points,
                    outside_delta: outside_base - inside_points,
                    outside_bad: inside_points + outside_points[edge] - 1,
                    outside_replace: first_outside,
                };
                builder.using1 = true;
                (0, builder.patch1.outside_base)
            } else {
                (inside_base, outside_base)
            };
            let before = builder.indices.len();
            if ring == 1 {
                stitch_transition(builder, inside_at, out.inside_ctx.half_points, out.inside_parity,
                    outside_at, outside_ctx[edge].half_points, outside_parity[edge]);
            } else {
                stitch_regular(builder, true, Diagonals::Mirrored, inside_points, inside_at, outside_at);
            }
            if edge == 2 {
                builder.using1 = false;
            }
            debug_assert_eq!(builder.indices.len() - before, triangles as usize * 3);
            outside_base += outside_points[edge] - 1;
            inside_base += inside_points - 1;
            outside_points[edge] = inside_points;
        }
        if ring == 1 {
            outside_ctx = [out.inside_ctx; 3];
            outside_parity = [out.inside_parity; 3];
        }
    }
    if out.inside_parity == Parity::Odd {
        builder.define_triangle(outside_base, outside_base + 1, outside_base + 2);
    }
}

fn generate_quad_points(out: &Quad, builder: &mut Builder) {
    for edge in 0..4 {
        let side = edge & 1;
        let end = out.outside_points[edge] - 1;
        for p in 0..end {
            let q = if edge == 1 || edge == 2 { p } else { end - p };
            let at = place_point(&out.outside_ctx[edge], q, out.outside_parity[edge] == Parity::Odd);
            if side != 0 {
                builder.define_point(at, if edge == 3 { ONE } else { 0 });
            } else {
                builder.define_point(if edge == 2 { ONE } else { 0 }, at);
            }
        }
    }
    let minimum = out.inside_points[0].min(out.inside_points[1]);
    let rings = minimum >> 1;
    for ring in 1..rings {
        let start = ring;
        let end = [out.inside_points[0] - 1 - start, out.inside_points[1] - 1 - start];
        for edge in 0..4 {
            let axis = [edge & 1, (edge + 1) & 1];
            let perpendicular_at = if edge < 2 { start } else { end[axis[0] as usize] };
            let perpendicular = place_point(&out.inside_ctx[axis[0] as usize], perpendicular_at,
                out.inside_parity[axis[0] as usize] == Parity::Odd);
            for p in start..end[axis[1] as usize] {
                let q = if edge == 1 || edge == 2 { p } else { end[axis[1] as usize] - (p - start) };
                let at = place_point(&out.inside_ctx[axis[1] as usize], q,
                    out.inside_parity[axis[1] as usize] == Parity::Odd);
                if axis[1] != 0 {
                    builder.define_point(perpendicular, at);
                } else {
                    builder.define_point(at, perpendicular);
                }
            }
        }
    }
    if out.inside_points[0] > out.inside_points[1] && out.inside_parity[1] == Parity::Even {
        let start = rings;
        let end = out.inside_points[0] - 1 - start;
        for p in start..=end {
            let at = place_point(&out.inside_ctx[0], p, out.inside_parity[0] == Parity::Odd);
            builder.define_point(at, ONE_HALF);
        }
    } else if out.inside_points[1] >= out.inside_points[0] && out.inside_parity[0] == Parity::Even {
        let start = rings;
        let end = out.inside_points[1] - 1 - start;
        for p in (start..=end).rev() {
            let at = place_point(&out.inside_ctx[1], p, out.inside_parity[1] == Parity::Odd);
            builder.define_point(ONE_HALF, at);
        }
    }
}

fn generate_quad_connectivity(out: &Quad, builder: &mut Builder) {
    let rows = [(out.inside_points[0] + 1) >> 1, (out.inside_points[1] + 1) >> 1];
    let rings = rows[0].min(rows[1]);
    let degenerate = [
        if out.inside_parity[1] == Parity::Even { rows[1] - 1 } else { -1 },
        if out.inside_parity[0] == Parity::Even { rows[0] - 1 } else { -1 },
    ];
    let mut outside_ctx = out.outside_ctx;
    let mut outside_parity = out.outside_parity;
    let mut outside_points = out.outside_points;
    let mut inside_base = out.inside_base;
    let mut outside_base = 0;
    for ring in 1..rings {
        let inside_points = [out.inside_points[0] - 2 * ring, out.inside_points[1] - 2 * ring];
        let first_inside = inside_base;
        let first_outside = outside_base;
        for edge in 0..4 {
            let side = ((edge + 1) & 1) as usize;
            let triangles = inside_points[side] + outside_points[edge] - 2;
            let (inside_at, outside_at) = if edge == 3 {
                if ring == degenerate[side] {
                    builder.patch2 = Patch2 {
                        base: inside_base + 1,
                        end: (inside_base + 1) * 2 - 1,
                        bad: outside_base + outside_points[edge] - 1,
                        replace: first_outside,
                    };
                    builder.using2 = true;
                    (inside_base + 1, outside_base)
                } else {
                    builder.patch1 = Patch1 {
                        inside_delta: inside_base,
                        inside_bad: inside_points[side] - 1,
                        inside_replace: first_inside,
                        outside_base: inside_points[side],
                        outside_delta: outside_base - inside_points[side],
                        outside_bad: inside_points[side] + outside_points[edge] - 1,
                        outside_replace: first_outside,
                    };
                    builder.using1 = true;
                    (0, builder.patch1.outside_base)
                }
            } else if edge == 2 && ring == degenerate[side] {
                builder.patch2 = Patch2 { base: inside_base, end: inside_base * 2, bad: -1, replace: -1 };
                builder.using2 = true;
                (inside_base, outside_base)
            } else {
                (inside_base, outside_base)
            };
            let before = builder.indices.len();
            if ring == 1 {
                stitch_transition(builder, inside_at, out.inside_ctx[side].half_points, out.inside_parity[side],
                    outside_at, outside_ctx[edge].half_points, outside_parity[edge]);
            } else {
                stitch_regular(builder, true, Diagonals::Mirrored, inside_points[side], inside_at, outside_at);
            }
            builder.using1 = false;
            builder.using2 = false;
            debug_assert_eq!(builder.indices.len() - before, triangles as usize * 3);
            outside_base += outside_points[edge] - 1;
            if edge == 2 && ring == degenerate[side] {
                inside_base -= inside_points[side] - 1;
            } else {
                inside_base += inside_points[side] - 1;
            }
            outside_points[edge] = inside_points[side];
        }
        if ring == 1 {
            for edge in 0..4 {
                outside_ctx[edge] = out.inside_ctx[edge & 1];
                outside_parity[edge] = out.inside_parity[edge & 1];
            }
        }
    }
    if out.inside_points[0] > out.inside_points[1] && out.inside_parity[1] == Parity::Odd {
        builder.using2 = true;
        let quads = (((out.inside_points[0] >> 1) - (out.inside_points[1] >> 1)) << 1)
            + if out.inside_parity[0] == Parity::Even { 2 } else { 1 };
        builder.patch2 = Patch2 {
            base: outside_base + quads + 2,
            end: (outside_base + quads + 2) * 2 + quads,
            bad: outside_base + quads + 2,
            replace: outside_base,
        };
        stitch_regular(builder, false, Diagonals::InsideToOutside, quads + 1, builder.patch2.base,
            outside_base + 1);
        builder.using2 = false;
        debug_assert_eq!(builder.indices.len() % 3, 0);
    } else if out.inside_points[1] >= out.inside_points[0] && out.inside_parity[0] == Parity::Odd {
        builder.using2 = true;
        let quads = (((out.inside_points[1] >> 1) - (out.inside_points[0] >> 1)) << 1)
            + if out.inside_parity[1] == Parity::Even { 2 } else { 1 };
        builder.patch2 = Patch2 {
            base: outside_base + quads + 1,
            end: (outside_base + quads + 1) * 2 + quads,
            bad: -1,
            replace: -1,
        };
        let diagonal = if out.inside_parity[1] == Parity::Even {
            Diagonals::InsideToOutside
        } else {
            Diagonals::InsideToOutsideExceptMiddle
        };
        stitch_regular(builder, false, diagonal, quads + 1, builder.patch2.base, outside_base);
        builder.using2 = false;
        debug_assert_eq!(builder.indices.len() % 3, 0);
    }
}

/// Makes the points and triangles of one patch with Direct3D's fixed function pattern.
///
/// `partition` is the DXBC code: 1 integer, 2 powers of two, 3 fractional odd, 4 fractional even.
/// `primitive` is 3 for clockwise and 4 for counterclockwise triangles.
pub fn mesh(domain: u32, partition: u32, primitive: u32, factors: &[f32]) -> Option<Mesh> {
    let partition = Partition::from_code(partition)?;
    let clockwise = match primitive {
        3 => true,
        4 => false,
        _ => return None,
    };
    let mut builder = Builder::new(clockwise);
    if domain == 2 {
        if factors.len() < 4 {
            return None;
        }
        let processed = process_triangle(partition, [factors[0], factors[1], factors[2]], factors[3]);
        if processed.culled {
            return Some(Mesh { points: Vec::new(), indices: Vec::new() });
        }
        if processed.minimum {
            builder.define_point(0, ONE);
            builder.define_point(0, 0);
            builder.define_point(ONE, 0);
            builder.define_triangle(0, 1, 2);
        } else {
            generate_triangle_points(&processed, &mut builder);
            generate_triangle_connectivity(&processed, &mut builder);
        }
    } else if domain == 3 {
        if factors.len() < 6 {
            return None;
        }
        let processed = process_quad(partition, [factors[0], factors[1], factors[2], factors[3]],
            [factors[4], factors[5]]);
        if processed.culled {
            return Some(Mesh { points: Vec::new(), indices: Vec::new() });
        }
        if processed.minimum {
            builder.define_point(0, 0);
            builder.define_point(ONE, 0);
            builder.define_point(ONE, ONE);
            builder.define_point(0, ONE);
            builder.define_triangle(0, 1, 3);
            builder.define_triangle(1, 2, 3);
        } else {
            generate_quad_points(&processed, &mut builder);
            generate_quad_connectivity(&processed, &mut builder);
        }
    } else {
        return None;
    }
    Some(Mesh { points: builder.points, indices: builder.indices })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(mesh: &Mesh) -> f32 {
        let mut sum = 0.0f32;
        for triangle in mesh.indices.chunks_exact(3) {
            let a = mesh.points[triangle[0] as usize];
            let b = mesh.points[triangle[1] as usize];
            let c = mesh.points[triangle[2] as usize];
            sum += ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])) * 0.5;
        }
        sum.abs()
    }

    fn validate(domain: u32, mesh: &Mesh) {
        for &index in &mesh.indices {
            assert!((index as usize) < mesh.points.len());
        }
        for p in &mesh.points {
            let [u, v] = *p;
            assert!(u >= 0.0 && v >= 0.0, "point outside the domain: {p:?}");
            if domain == 2 {
                assert!(u + v <= 1.0 + 1e-4, "point outside the triangle: {p:?}");
            } else {
                assert!(u <= 1.0 + 1e-4 && v <= 1.0 + 1e-4, "point outside the quad: {p:?}");
            }
        }
        let expected = if domain == 2 { 0.5 } else { 1.0 };
        assert!((area(mesh) - expected).abs() < 1e-3);
    }

    #[test]
    fn the_minimum_patch_keeps_direct3d_winding() {
        let triangle = mesh(2, 1, 3, &[1.0, 1.0, 1.0, 1.0]).unwrap();
        assert_eq!(triangle.points, vec![[0.0, 1.0], [0.0, 0.0], [1.0, 0.0]]);
        assert_eq!(triangle.indices, vec![0, 1, 2]);
        let counter = mesh(2, 1, 4, &[1.0, 1.0, 1.0, 1.0]).unwrap();
        assert_eq!(counter.indices, vec![0, 2, 1]);
        let quad = mesh(3, 1, 3, &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0]).unwrap();
        assert_eq!(quad.points, vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
        assert_eq!(quad.indices, vec![0, 1, 3, 1, 2, 3]);
    }

    #[test]
    fn factor_two_makes_the_reference_number_of_points() {
        let triangle = mesh(2, 1, 3, &[2.0, 2.0, 2.0, 2.0]).unwrap();
        assert_eq!(triangle.points.len(), 7);
        assert_eq!(triangle.indices.len(), 18);
        validate(2, &triangle);
        let quad = mesh(3, 1, 3, &[2.0, 2.0, 2.0, 2.0, 2.0, 2.0]).unwrap();
        assert_eq!(quad.points.len(), 9);
        assert_eq!(quad.indices.len(), 24);
        validate(3, &quad);
    }

    #[test]
    fn fractional_partitioning_covers_the_domain() {
        for partition in 1..=4 {
            let triangle = mesh(2, partition, 3, &[3.5, 3.5, 3.5, 3.5]).unwrap();
            assert!(!triangle.indices.is_empty());
            validate(2, &triangle);
            let quad = mesh(3, partition, 4, &[3.5, 3.5, 3.5, 3.5, 3.5, 3.5]).unwrap();
            assert!(!quad.indices.is_empty());
            validate(3, &quad);
        }
    }

    #[test]
    fn different_factors_still_cover_the_domain() {
        let triangle = mesh(2, 1, 3, &[2.0, 5.0, 3.0, 4.0]).unwrap();
        validate(2, &triangle);
        let quad = mesh(3, 1, 3, &[2.0, 5.0, 3.0, 4.0, 3.0, 6.0]).unwrap();
        validate(3, &quad);
    }

    #[test]
    fn mixed_factors_follow_the_reference_mesh() {
        let triangle = mesh(2, 1, 3, &[2.0, 5.0, 3.0, 4.0]).unwrap();
        let expected = [
            [0.0, 1.0], [0.0, 0.5], [0.0, 0.0], [0.199996948, 0.0], [0.399993896, 0.0],
            [0.600006104, 0.0], [0.800003052, 0.0], [1.0, 0.0], [0.666671753, 0.333328247],
            [0.333328247, 0.666671753], [0.166671753, 0.666656494], [0.166671753, 0.416656494],
            [0.166656494, 0.166671753], [0.416656494, 0.166671753], [0.666656494, 0.166671753],
            [0.416656494, 0.416671753], [0.333328247, 0.333328247],
        ];
        assert_eq!(triangle.points.len(), expected.len());
        for (at, want) in triangle.points.iter().zip(expected) {
            assert!((at[0] - want[0]).abs() < 1e-6 && (at[1] - want[1]).abs() < 1e-6);
        }
        assert_eq!(triangle.indices, vec![
            0, 1, 10, 10, 1, 11, 11, 1, 12, 1, 2, 12, 2, 3, 12, 12, 3, 13, 3, 4, 13,
            13, 4, 5, 5, 6, 13, 13, 6, 14, 6, 7, 14, 7, 8, 14, 14, 8, 15, 15, 8, 9,
            15, 9, 10, 9, 0, 10, 10, 11, 16, 11, 12, 16, 12, 13, 16, 13, 14, 16, 14, 15,
            16, 15, 10, 16,
        ]);

        let quad = mesh(3, 2, 4, &[2.0, 3.0, 2.0, 3.0, 2.0, 3.0]).unwrap();
        let expected = [
            [0.0, 1.0], [0.0, 0.5], [0.0, 0.0], [0.333328247, 0.0], [0.666671753, 0.0],
            [1.0, 0.0], [1.0, 0.5], [1.0, 1.0], [0.666671753, 1.0], [0.333328247, 1.0],
            [0.5, 0.666671753], [0.5, 0.333328247],
        ];
        assert_eq!(quad.points.len(), expected.len());
        for (at, want) in quad.points.iter().zip(expected) {
            assert!((at[0] - want[0]).abs() < 1e-6 && (at[1] - want[1]).abs() < 1e-6);
        }
        assert_eq!(quad.indices, vec![
            0, 10, 1, 10, 11, 1, 1, 11, 2, 2, 11, 3, 11, 4, 3, 4, 11, 5, 5, 11, 6, 11, 10,
            6, 6, 10, 7, 7, 10, 8, 10, 9, 8, 9, 10, 0,
        ]);
    }
}
