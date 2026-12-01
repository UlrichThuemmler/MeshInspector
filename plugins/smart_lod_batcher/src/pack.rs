//! Packing chart rectangles into the unit square.
//!
//! Every chart is first turned so its bounding box is as small as possible, then all
//! boxes are placed with a skyline (bottom-left) heuristic. The common scale is found
//! by bisection: the largest one for which everything still fits.

use crate::unwrap::Uv;

/// Rotates `uv` in place so that its axis-aligned bounding box has minimal area and is
/// wider than tall, moves its lower-left corner to the origin and returns its size.
pub fn fit_to_box(uv: &mut [Uv]) -> [f64; 2] {
    if uv.is_empty() {
        return [0.0, 0.0];
    }
    let hull = convex_hull(uv);
    let mut best = (f64::INFINITY, 1.0, 0.0);
    for i in 0..hull.len() {
        let (a, b) = (hull[i], hull[(i + 1) % hull.len()]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len = (dx * dx + dy * dy).sqrt();
        if len <= 0.0 {
            continue;
        }
        let (c, s) = (dx / len, dy / len);
        let (mut min, mut max) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in &hull {
            let r = [p[0] * c + p[1] * s, -p[0] * s + p[1] * c];
            for k in 0..2 {
                min[k] = min[k].min(r[k]);
                max[k] = max[k].max(r[k]);
            }
        }
        let area = (max[0] - min[0]) * (max[1] - min[1]);
        if area < best.0 {
            best = (area, c, s);
        }
    }
    let (_, c, s) = best;
    let (mut min, mut max) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in uv.iter_mut() {
        *p = [p[0] * c + p[1] * s, -p[0] * s + p[1] * c];
        for k in 0..2 {
            min[k] = min[k].min(p[k]);
            max[k] = max[k].max(p[k]);
        }
    }
    let size = [max[0] - min[0], max[1] - min[1]];
    if size[1] > size[0] {
        // Quarter turn (a rotation, not a mirror): (x, y) → (y, -x).
        for p in uv.iter_mut() {
            *p = [p[1] - min[1], max[0] - p[0]];
        }
        [size[1], size[0]]
    } else {
        for p in uv.iter_mut() {
            *p = [p[0] - min[0], p[1] - min[1]];
        }
        size
    }
}

/// Andrew's monotone chain; counter-clockwise, without the closing point.
fn convex_hull(points: &[Uv]) -> Vec<Uv> {
    let mut sorted: Vec<Uv> = points.to_vec();
    sorted.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    sorted.dedup();
    if sorted.len() < 3 {
        return sorted;
    }
    let cross = |o: Uv, a: Uv, b: Uv| (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
    let mut hull: Vec<Uv> = Vec::with_capacity(sorted.len() * 2);
    for pass in 0..2 {
        let start = hull.len();
        let iter: Box<dyn Iterator<Item = &Uv>> = if pass == 0 {
            Box::new(sorted.iter())
        } else {
            Box::new(sorted.iter().rev())
        };
        for &p in iter {
            while hull.len() >= start + 2
                && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0
            {
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
    }
    hull
}

/// Places rectangles of `sizes` (already including padding) into a `1 × 1` bin.
/// Returns the lower-left corners, or `None` if they do not fit.
fn skyline(sizes: &[[f64; 2]], order: &[usize]) -> Option<Vec<[f64; 2]>> {
    // The skyline as (x, y, width) segments from left to right.
    let mut segments: Vec<[f64; 3]> = vec![[0.0, 0.0, 1.0]];
    let mut positions = vec![[0.0; 2]; sizes.len()];
    const EPS: f64 = 1e-9;
    for &index in order {
        let [w, h] = sizes[index];
        if w > 1.0 + EPS || h > 1.0 + EPS {
            return None;
        }
        let mut best: Option<(usize, f64)> = None;
        for start in 0..segments.len() {
            let x = segments[start][0];
            if x + w > 1.0 + EPS {
                break;
            }
            // Resting height: the highest segment under the rectangle.
            let mut y: f64 = 0.0;
            let mut covered = 0.0;
            let mut i = start;
            while covered < w - EPS && i < segments.len() {
                y = y.max(segments[i][1]);
                covered += segments[i][2];
                i += 1;
            }
            if y + h > 1.0 + EPS {
                continue;
            }
            if best.is_none_or(|(_, best_y)| y < best_y - EPS) {
                best = Some((start, y));
            }
        }
        let (start, y) = best?;
        let x = segments[start][0];
        positions[index] = [x, y];

        // Replace the covered part of the skyline by the top of the new rectangle.
        let end = x + w;
        let i = start;
        while i < segments.len() && segments[i][0] + segments[i][2] <= end + EPS {
            segments.remove(i);
        }
        if i < segments.len() && segments[i][0] < end {
            let cut = end - segments[i][0];
            segments[i][0] = end;
            segments[i][2] -= cut;
        }
        segments.insert(start, [x, y + h, w]);
    }
    Some(positions)
}

/// Result of [`pack`]: multiply chart coordinates by `scale` and add the offset.
pub struct Packing {
    pub scale: f64,
    pub offsets: Vec<[f64; 2]>,
}

/// Packs boxes of `sizes` into the unit square with `padding` between neighbors and
/// half of it towards the border. All boxes are scaled by the same factor.
pub fn pack(sizes: &[[f64; 2]], padding: f64) -> Packing {
    if sizes.is_empty() {
        return Packing {
            scale: 1.0,
            offsets: Vec::new(),
        };
    }
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by(|&a, &b| {
        sizes[b][1]
            .total_cmp(&sizes[a][1])
            .then(sizes[b][0].total_cmp(&sizes[a][0]))
    });
    let padding = padding.clamp(0.0, 0.25);
    let try_scale = |scale: f64| {
        let padded: Vec<[f64; 2]> = sizes
            .iter()
            .map(|s| [s[0] * scale + padding, s[1] * scale + padding])
            .collect();
        skyline(&padded, &order)
    };

    let total_area: f64 = sizes.iter().map(|s| s[0] * s[1]).sum();
    let widest = sizes.iter().map(|s| s[0].max(s[1])).fold(0.0, f64::max);
    // Upper bound: all area used and the widest box exactly fits.
    let mut hi = (1.0 / total_area.max(f64::MIN_POSITIVE).sqrt())
        .min((1.0 - padding) / widest.max(f64::MIN_POSITIVE));
    let mut lo = 0.0;
    let mut best = None;
    // Shrink until something fits, then refine between the last two.
    let mut scale = hi;
    for _ in 0..40 {
        if let Some(positions) = try_scale(scale) {
            lo = scale;
            best = Some(positions);
            break;
        }
        hi = scale;
        scale *= 0.8;
    }
    for _ in 0..12 {
        let mid = (lo + hi) * 0.5;
        match try_scale(mid) {
            Some(positions) => {
                lo = mid;
                best = Some(positions);
            }
            None => hi = mid,
        }
    }
    let offsets = best
        .unwrap_or_else(|| vec![[0.0; 2]; sizes.len()])
        .into_iter()
        .map(|p| [p[0] + padding * 0.5, p[1] + padding * 0.5])
        .collect();
    Packing { scale: lo, offsets }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_fit_turns_a_diagonal_strip_flat() {
        // A thin strip along the diagonal: its axis-aligned box is almost square.
        let mut uv: Vec<Uv> = (0..=10)
            .flat_map(|i| {
                let t = f64::from(i);
                [[t, t], [t - 0.1, t + 0.1]]
            })
            .collect();
        let size = fit_to_box(&mut uv);
        assert!((size[0] - 200f64.sqrt()).abs() < 1e-6, "{size:?}");
        assert!((size[1] - 0.02f64.sqrt()).abs() < 1e-6, "{size:?}");
        for p in &uv {
            assert!(p[0] >= -1e-9 && p[1] >= -1e-9 && p[0] <= size[0] + 1e-9);
        }
    }

    #[test]
    fn box_fit_never_mirrors() {
        let mut uv: Vec<Uv> = vec![[0.0, 0.0], [1.0, 0.0], [0.0, 3.0]];
        let area = |uv: &[Uv]| {
            (uv[1][0] - uv[0][0]) * (uv[2][1] - uv[0][1])
                - (uv[2][0] - uv[0][0]) * (uv[1][1] - uv[0][1])
        };
        let before = area(&uv);
        fit_to_box(&mut uv);
        assert!((area(&uv) - before).abs() < 1e-9);
    }

    #[test]
    fn packed_boxes_stay_inside_and_apart() {
        let sizes: Vec<[f64; 2]> = (0..40)
            .map(|i| {
                let i = f64::from(i);
                [
                    1.0 + (i * 0.7).sin().abs() * 3.0,
                    0.5 + (i * 1.3).cos().abs() * 2.0,
                ]
            })
            .collect();
        let padding = 0.01;
        let packing = pack(&sizes, padding);
        assert!(packing.scale > 0.0);
        let boxes: Vec<[f64; 4]> = sizes
            .iter()
            .zip(&packing.offsets)
            .map(|(s, o)| {
                [
                    o[0],
                    o[1],
                    o[0] + s[0] * packing.scale,
                    o[1] + s[1] * packing.scale,
                ]
            })
            .collect();
        for b in &boxes {
            assert!(b[0] >= padding * 0.5 - 1e-9 && b[1] >= padding * 0.5 - 1e-9);
            assert!(b[2] <= 1.0 - padding * 0.5 + 1e-9 && b[3] <= 1.0 - padding * 0.5 + 1e-9);
        }
        for (i, a) in boxes.iter().enumerate() {
            for b in &boxes[i + 1..] {
                let gap_x = (b[0] - a[2]).max(a[0] - b[2]);
                let gap_y = (b[1] - a[3]).max(a[1] - b[3]);
                assert!(
                    gap_x.max(gap_y) >= padding - 1e-9,
                    "boxes closer than padding"
                );
            }
        }
        let used: f64 = boxes.iter().map(|b| (b[2] - b[0]) * (b[3] - b[1])).sum();
        assert!(used > 0.5, "occupancy {used}");
    }
}
