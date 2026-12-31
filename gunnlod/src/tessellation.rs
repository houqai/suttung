//! Rebuilds the triangles of a tessellated patch from its domain points.
//!
//! Metal's tessellator makes the points of a triangle or quad patch, but it does not expose the
//! triangles that join them. A geometry shader needs each triangle as three vertices, so the
//! unique points are triangulated here. The point set is the one the tessellator made; only the
//! choice of diagonals is ours.

/// One in the fixed point units of the captured domain points.
const ONE: i64 = 65536;

fn cross(a: [i64; 2], b: [i64; 2], c: [i64; 2]) -> i64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn inside(domain: u32, p: [i64; 2]) -> bool {
    match domain {
        2 => p[0] >= -1 && p[1] >= -1 && p[0] + p[1] <= ONE + 1,
        3 => p[0] >= -1 && p[1] >= -1 && p[0] <= ONE + 1 && p[1] <= ONE + 1,
        _ => false,
    }
}

fn boundary(domain: u32, p: [i64; 2]) -> bool {
    match domain {
        2 => p[0] == 0 || p[1] == 0 || p[0] + p[1] == ONE,
        3 => p[0] == 0 || p[1] == 0 || p[0] == ONE || p[1] == ONE,
        _ => false,
    }
}

fn clean(domain: u32, p: [i64; 2]) -> [i64; 2] {
    let mut p = p;
    match domain {
        2 => {
            p[0] = p[0].clamp(0, ONE);
            p[1] = p[1].clamp(0, ONE);
            let sum = p[0] + p[1];
            if sum > ONE {
                // Captured boundary points can round one fixed point unit past an edge.
                if p[0] >= p[1] {
                    p[0] -= sum - ONE;
                } else {
                    p[1] -= sum - ONE;
                }
            }
        }
        3 => {
            p[0] = p[0].clamp(0, ONE);
            p[1] = p[1].clamp(0, ONE);
        }
        _ => {}
    }
    p
}

/// Returns counterclockwise triangles that use every point of a triangle or quad domain.
///
/// The points are in units of 1/65536 of the domain. They may be unordered, and points on a
/// boundary may be collinear with their neighbours. The result is a plain triangulation: Direct3D
/// does not promise the order in which a tessellator produces triangles.
pub fn triangulate(domain: u32, points: &[[i64; 2]]) -> Option<Vec<[u32; 3]>> {
    if !matches!(domain, 2 | 3) || points.len() < 3 {
        return None;
    }
    if points.iter().any(|&p| !inside(domain, p)) {
        return None;
    }
    let points: Vec<[i64; 2]> = points.iter().map(|&p| clean(domain, p)).collect();
    let points = points.as_slice();
    let mut edges: Vec<usize> = points.iter().enumerate().filter(|(_, p)| boundary(domain, **p))
        .map(|(at, _)| at).collect();
    if edges.len() < 3 {
        return None;
    }
    let mut middle = [0i64; 2];
    for p in points {
        middle[0] += p[0];
        middle[1] += p[1];
    }
    let middle = [
        middle[0] as f64 / points.len() as f64,
        middle[1] as f64 / points.len() as f64,
    ];
    edges.sort_by(|&a, &b| {
        let pa = points[a];
        let pb = points[b];
        let aa = ((pa[1] as f64 - middle[1]).atan2(pa[0] as f64 - middle[0]))
            .partial_cmp(&((pb[1] as f64 - middle[1]).atan2(pb[0] as f64 - middle[0])))
            .unwrap_or(std::cmp::Ordering::Equal);
        aa.then_with(|| pa.cmp(&pb))
    });
    for i in 0..edges.len() {
        let a = points[edges[i]];
        let b = points[edges[(i + 1) % edges.len()]];
        let c = points[edges[(i + 2) % edges.len()]];
        if cross(a, b, c) < 0 {
            // The boundary must go around the domain. Direct3D's points do; this catches a bad
            // capture before it makes a broken mesh.
            return None;
        }
    }
    let mut triangles: Vec<[u32; 3]> = Vec::new();
    let mut interior: Vec<usize> = (0..points.len()).filter(|i| !boundary(domain, points[*i])).collect();
    interior.sort_by(|&a, &b| {
        let depth = |p: [i64; 2]| match domain {
            2 => p[0].min(p[1]).min(ONE - p[0] - p[1]),
            3 => p[0].min(p[1]).min(ONE - p[0]).min(ONE - p[1]),
            _ => 0,
        };
        depth(points[b]).cmp(&depth(points[a])).then_with(|| points[a].cmp(&points[b]))
    });
    if let Some(&center) = interior.first() {
        // Join every boundary edge to the deepest interior point. This uses all boundary points,
        // including those in the middle of a straight side.
        for i in 0..edges.len() {
            let a = edges[i];
            let b = edges[(i + 1) % edges.len()];
            let triangle = [center as u32, a as u32, b as u32];
            if cross(points[center], points[a], points[b]) <= 0 {
                return None;
            }
            triangles.push(triangle);
        }
        interior.remove(0);
    } else {
        // There is no interior point to fan from. Clip ears of the convex polygon. A vertex in the
        // middle of a straight side is not an ear until its neighbours have gone.
        let mut outline = edges;
        while outline.len() > 3 {
            let mut found = None;
            for i in 0..outline.len() {
                let a = outline[(i + outline.len() - 1) % outline.len()];
                let b = outline[i];
                let c = outline[(i + 1) % outline.len()];
                if cross(points[a], points[b], points[c]) > 0 {
                    found = Some(i);
                    break;
                }
            }
            let i = found?;
            let a = outline[(i + outline.len() - 1) % outline.len()];
            let b = outline[i];
            let c = outline[(i + 1) % outline.len()];
            triangles.push([a as u32, b as u32, c as u32]);
            outline.remove(i);
        }
        if cross(points[outline[0]], points[outline[1]], points[outline[2]]) <= 0 {
            return None;
        }
        triangles.push([outline[0] as u32, outline[1] as u32, outline[2] as u32]);
    }
    // Insert the remaining interior points. Every triangle whose closed area holds the point is
    // replaced by the triangles around it. A point on an existing edge is handled the same way:
    // both triangles on that edge are found and the zero area pieces are skipped.
    for &point in &interior {
        let p = points[point];
        let mut gone = Vec::new();
        let mut remain = Vec::with_capacity(triangles.len());
        for triangle in triangles {
            let [a, b, c] = triangle.map(|i| points[i as usize]);
            if cross(a, b, p) >= 0 && cross(b, c, p) >= 0 && cross(c, a, p) >= 0 {
                gone.push(triangle);
            } else {
                remain.push(triangle);
            }
        }
        if gone.is_empty() {
            return None;
        }
        triangles = remain;
        for triangle in gone {
            for edge in 0..3 {
                let a = triangle[edge];
                let b = triangle[(edge + 1) % 3];
                let turn = cross(points[a as usize], points[b as usize], p);
                if turn > 0 {
                    triangles.push([a, b, point as u32]);
                } else if turn < 0 {
                    return None;
                }
            }
        }
    }
    let mut used = vec![false; points.len()];
    for triangle in &triangles {
        for &i in triangle {
            used[i as usize] = true;
        }
    }
    if used.iter().any(|i| !i) {
        return None;
    }
    Some(triangles)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corners(domain: u32) -> Vec<[i64; 2]> {
        if domain == 2 {
            vec![[0, 0], [ONE, 0], [0, ONE]]
        } else {
            vec![[0, 0], [ONE, 0], [ONE, ONE], [0, ONE]]
        }
    }

    fn check(domain: u32, points: &[[i64; 2]], expected: usize) -> Vec<[u32; 3]> {
        let triangles = triangulate(domain, points).unwrap();
        assert_eq!(triangles.len(), expected);
        let mut used = vec![false; points.len()];
        for t in &triangles {
            assert!(cross(points[t[0] as usize], points[t[1] as usize], points[t[2] as usize]) > 0);
            for &i in t {
                used[i as usize] = true;
            }
        }
        assert!(used.iter().all(|u| *u));
        triangles
    }

    #[test]
    fn triangulates_the_corners_of_a_domain() {
        check(2, &corners(2), 1);
        check(3, &corners(3), 2);
    }

    #[test]
    fn triangulates_points_along_the_sides() {
        let points = vec![[0, 0], [ONE / 2, 0], [ONE, 0], [ONE / 2, ONE / 2], [0, ONE / 2], [0, ONE]];
        check(2, &points, 4);
        let points = vec![
            [0, 0], [ONE / 2, 0], [ONE, 0], [ONE, ONE / 2], [ONE, ONE], [ONE / 2, ONE], [0, ONE],
            [0, ONE / 2], [ONE / 2, ONE / 2],
        ];
        check(3, &points, 8);
    }

    #[test]
    fn triangulates_a_grid_with_interior_points() {
        let mut points = Vec::new();
        for y in 0..=4 {
            for x in 0..=4 {
                points.push([x * ONE / 4, y * ONE / 4]);
            }
        }
        // A square grid has 16 boundary points and 9 interior points, so 2 * 9 + 16 - 2 triangles.
        let triangles = check(3, &points, 32);
        assert!(triangles.iter().all(|t| t.len() == 3));
    }

    #[test]
    fn a_point_near_the_edge_is_not_on_it() {
        let points = vec![[0, 0], [ONE, 0], [ONE, ONE], [0, ONE], [1, 1]];
        check(3, &points, 4);
        let points = vec![[0, 0], [ONE, 1], [0, ONE]];
        assert_eq!(triangulate(2, &points).unwrap().len(), 1);
    }
}
