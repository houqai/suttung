//! What `D3D11_QUERY_PIPELINE_STATISTICS` counts.
//!
//! Metal does not have such counters on all graphics cards, so the numbers come from the commands themselves. Where the
//! graphics card decides how much work there is, its memory is kept, and read when the program asks for the answer.
//! Some numbers can only be estimates: vertices that the card takes from its cache count again, primitives count as drawn
//! even if they are outside of the screen, and pixels only count if they pass the depth test.
use crate::dxbc::Tess;
use crate::memory::Memory;

/// The numbers in the order of D3D11_QUERY_DATA_PIPELINE_STATISTICS. Direct3D 10 has the first eight.
pub const VERTICES: usize = 0;
pub const PRIMITIVES: usize = 1;
pub const VERTEX_RUNS: usize = 2;
pub const GEOMETRY_RUNS: usize = 3;
pub const GEOMETRY_PRIMITIVES: usize = 4;
pub const CLIPPER_RUNS: usize = 5;
pub const CLIPPER_PRIMITIVES: usize = 6;
pub const PIXEL_RUNS: usize = 7;
pub const HULL_RUNS: usize = 8;
pub const DOMAIN_RUNS: usize = 9;
pub const COMPUTE_RUNS: usize = 10;
pub type Numbers = [u64; 11];

/// Numbers that are in memory when the graphics card is done.
pub enum Later {
    /// How many samples passed the tests, and how many of them each pixel has.
    Samples { memory: Memory, per_pixel: u32 },
    /// The arguments of an indirect draw call.
    Draw { arguments: Memory, topology: u32, is_drawn: bool },
    /// Those of an indirect dispatch call, and the threads of a group.
    Dispatch { arguments: Memory, threads: u64 },
    /// How many indices each run of a geometry shader wrote, and how many of them make a primitive.
    Geometry { counts: Memory, runs: u32, corners: u32, is_drawn: bool },
    /// The factors of patches, as halves.
    Patches { factors: Memory, patches: u32, factors_each: u32, tess: Tess, is_drawn: bool },
}

/// How many primitives of a D3D_PRIMITIVE_TOPOLOGY these vertices make.
pub fn primitives(topology: u32, vertices: u32) -> u32 {
    match topology {
        1 => vertices,
        2 => vertices / 2,
        3 => vertices.saturating_sub(1),
        4 => vertices / 3,
        5 => vertices.saturating_sub(2),
        10 => vertices / 4,
        11 => vertices.saturating_sub(3),
        12 => vertices / 6,
        13 => vertices.saturating_sub(4) / 2,
        33..=64 => vertices / (topology - 32),
        _ => 0,
    }
}
pub fn add_draw(numbers: &mut Numbers, topology: u32, count: u32, instances: u32, is_drawn: bool) {
    let all = |n: u32| u64::from(n) * u64::from(instances);
    numbers[VERTICES] += all(count);
    numbers[VERTEX_RUNS] += all(count);
    numbers[PRIMITIVES] += all(primitives(topology, count));
    if is_drawn {
        add_drawn(numbers, all(primitives(topology, count)));
    }
}
pub fn add_drawn(numbers: &mut Numbers, primitives: u64) {
    numbers[CLIPPER_RUNS] += primitives;
    numbers[CLIPPER_PRIMITIVES] += primitives;
}

impl Later {
    /// The graphics card must have finished the work.
    pub fn add_to(&self, numbers: &mut Numbers) {
        let word = |memory: &Memory, i: usize| unsafe { (memory.contents() as *const u32).add(i).read_volatile() };
        match self {
            Later::Samples { memory, per_pixel } => {
                let samples = unsafe { (memory.contents() as *const u64).read_volatile() };
                numbers[PIXEL_RUNS] += samples.div_ceil(u64::from(*per_pixel).max(1));
            }
            Later::Draw { arguments, topology, is_drawn } => {
                add_draw(numbers, *topology, word(arguments, 0), word(arguments, 1), *is_drawn);
            }
            Later::Dispatch { arguments, threads } => {
                numbers[COMPUTE_RUNS] += (0..3).map(|i| u64::from(word(arguments, i))).product::<u64>() * threads;
            }
            Later::Geometry { counts, runs, corners, is_drawn } => {
                let indices: u64 = (0..*runs as usize).map(|i| u64::from(word(counts, i))).sum();
                let primitives = indices / u64::from(*corners).max(1);
                numbers[GEOMETRY_PRIMITIVES] += primitives;
                if *is_drawn {
                    add_drawn(numbers, primitives);
                }
            }
            Later::Patches { factors, patches, factors_each, tess, is_drawn } => {
                for patch in 0..*patches {
                    let first = (patch * factors_each) as usize;
                    let half = |i: u32| unsafe { (factors.contents() as *const u16).add(first + i as usize).read_volatile() };
                    let factors: Vec<f32> = (0..*factors_each).map(|i| crate::context::half_to_float(half(i))).collect();
                    let (points, primitives) = tessellated(tess, &factors);
                    numbers[DOMAIN_RUNS] += points;
                    if *is_drawn {
                        add_drawn(numbers, primitives);
                    }
                }
            }
        }
    }
}
/// How many points and primitives the tessellator makes from one patch.
fn tessellated(tess: &Tess, factors: &[f32]) -> (u64, u64) {
    const LINES: u32 = 1;
    const POINTS: u32 = 1;
    const CLOCKWISE: u32 = 3;
    if tess.domain == LINES {
        let (density, detail) = (factors[0], factors[1]);
        if !(density > 0.0 && detail > 0.0) {
            return (0, 0);
        }
        let lines = density.ceil().clamp(1.0, 64.0) as u64;
        let points = crate::context::line_positions(detail, tess.partition).len() as u64;
        return (lines * points, lines * if tess.primitive == POINTS { points } else { points - 1 });
    }
    let direction = if tess.primitive == POINTS { CLOCKWISE } else { tess.primitive };
    crate::tessellation::mesh(tess.domain, tess.partition, direction, factors).map_or((0, 0), |mesh| {
        let points = mesh.points.len() as u64;
        (points, if tess.primitive == POINTS { points } else { mesh.indices.len() as u64 / 3 })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draw_calls_are_counted() {
        let mut numbers = Numbers::default();
        add_draw(&mut numbers, 5, 6, 3, true);
        assert_eq!(numbers[..7], [18, 12, 18, 0, 0, 12, 12]);
        add_draw(&mut numbers, 35, 7, 1, false);
        assert_eq!(numbers[..7], [25, 14, 25, 0, 0, 12, 12]);
    }
    #[test]
    fn tessellated_patches_are_counted() {
        let tess = |domain, primitive| Tess { domain, partition: 1, primitive, input_count: 4, output_count: 4, most: 64.0 };
        assert_eq!(tessellated(&tess(3, 3), &[1.0; 6]), (4, 2));
        assert_eq!(tessellated(&tess(3, 3), &[2.0; 6]), (9, 8));
        assert_eq!(tessellated(&tess(2, 4), &[1.0; 4]), (3, 1));
        assert_eq!(tessellated(&tess(2, 1), &[0.0; 4]), (0, 0));
        assert_eq!(tessellated(&tess(1, 2), &[2.0, 3.0]), (8, 6));
    }
}
