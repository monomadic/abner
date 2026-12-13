//! Screen-space overlay proposals. No registration or scene trajectories are used.
use super::{Check, Frame, blend, native_luma, temporal_rows, variation_floor};
use super::evidence::{CONFIDENCE, OPACITY, select_islands, threshold_factor};
use rayon::prelude::*;

pub(super) struct Maps {
    pub opacity: Vec<f32>,
    pub confidence: Vec<f32>,
    pub edge: Vec<f32>,
    pub variation: Vec<f32>,
    pub refine_seeds: Vec<bool>,
    pub blend_veto: Vec<bool>,
    pub min_component: usize,
}

#[cfg(test)]
fn detect(frames: &[Frame], region: [usize; 4], radius: usize) -> Maps {
    let mut maps = detect_checked(frames, region, radius, 1, &|| Ok(())).unwrap();
    let selected = maps.selection(region[2], super::evidence::DEFAULT_SENSITIVITY, &|| Ok(())).unwrap();
    for (i, selected) in selected.into_iter().enumerate() {
        if selected == 0 {
            maps.opacity[i] = 0.;
            maps.confidence[i] = 0.;
        }
    }
    maps
}

pub(super) fn detect_checked(
    frames: &[Frame],
    region: [usize; 4],
    radius: usize,
    scale: usize,
    checkpoint: Check<'_>,
) -> Result<Maps, String> {
    checkpoint()?;
    let [ox, oy, w, h] = region;
    let fw = frames[0].width;
    let fh = frames[0].height;
    // Include a halo of unselected pixels so tightly drawn boxes have clean context.
    let radius = radius.div_ceil(scale);
    let halo = radius * 3;
    // A mark smaller than `min_component` (a full stop, the dot of an i) is kept only
    // beside a component that passed on its own; alone it is a speckle.
    let small_component = 12usize.div_ceil(scale * scale);
    let min_component = (radius * radius / 32).max(small_component);
    let min_seeds = 3usize.div_ceil(scale);
    let full_seeds = 6usize.div_ceil(scale) as f32;
    let edge_offset = (2 / scale).max(1);
    let band_reach = (radius / 3).max(4usize.div_ceil(scale)) as u32;
    let x0 = ox.saturating_sub(halo);
    let y0 = oy.saturating_sub(halo);
    let x1 = (ox + w + halo).min(fw);
    let y1 = (oy + h + halo).min(fh);
    let cw = x1 - x0;
    let ch = y1 - y0;
    let mut ranges = vec![0.; cw * ch];
    let mut medians = vec![[0.; 3]; cw * ch];
    temporal_rows(
        frames,
        [x0, y0, cw],
        medians.par_chunks_mut(cw).zip(ranges.par_chunks_mut(cw)),
        |(medians, ranges), x, median, range| {
            medians[x] = median;
            ranges[x] = range;
        },
        checkpoint,
    )?;
    // Letterbox / pillarbox bars: constant rows or columns contiguous with the frame edge.
    let mut bar = vec![false; cw * ch];
    let quiet_floor = variation_floor(frames, 0.012);
    let quiet_row = |y: usize| (0..cw).filter(|&x| ranges[y * cw + x] < quiet_floor).count() * 50 >= cw * 49;
    let quiet_col = |x: usize| (0..ch).filter(|&y| ranges[y * cw + x] < quiet_floor).count() * 50 >= ch * 49;
    if y0 == 0 { for y in 0..ch { if !quiet_row(y) { break; } for x in 0..cw { bar[y * cw + x] = true; } } }
    if y1 == fh { for y in (0..ch).rev() { if !quiet_row(y) { break; } for x in 0..cw { bar[y * cw + x] = true; } } }
    if x0 == 0 { for x in 0..cw { if !quiet_col(x) { break; } for y in 0..ch { bar[y * cw + x] = true; } } }
    if x1 == fw { for x in (0..cw).rev() { if !quiet_col(x) { break; } for y in 0..ch { bar[y * cw + x] = true; } } }
    // Context references vary slowly: evaluate on a 4px lattice and interpolate.
    const G: usize = 4;
    let (gw, gh) = ((cw - 1) / G + 2, (ch - 1) / G + 2);
    let mut local_grid = vec![0f32; gw * gh];
    let mut outer_grid = vec![0f32; gw * gh];
    local_grid
        .par_chunks_mut(gw)
        .zip(outer_grid.par_chunks_mut(gw))
        .enumerate()
        .try_for_each_init(
            || (Vec::new(), Vec::new()),
            |(context, ring), (gy, (local, outer))| {
                checkpoint()?;
                for gx in 0..gw {
                    let (cx, cy) = ((gx * G).min(cw - 1), (gy * G).min(ch - 1));
                    context.clear();
                    for yy in (cy.saturating_sub(radius)..=(cy + radius).min(ch - 1)).step_by(4) {
                        for xx in (cx.saturating_sub(radius)..=(cx + radius).min(cw - 1)).step_by(4) {
                            if !bar[yy * cw + xx] { context.push(ranges[yy * cw + xx]); }
                        }
                    }
                    ring.clear();
                    for yy in (cy.saturating_sub(halo)..=(cy + halo).min(ch - 1)).step_by(8) {
                        for xx in (cx.saturating_sub(halo)..=(cx + halo).min(cw - 1)).step_by(8) {
                            if (xx.abs_diff(cx) > radius || yy.abs_diff(cy) > radius) && !bar[yy * cw + xx] {
                                ring.push(ranges[yy * cw + xx]);
                            }
                        }
                    }
                    if !context.is_empty() {
                        let k = context.len() * 3 / 4;
                        local[gx] = *context.select_nth_unstable_by(k, f32::total_cmp).1;
                    }
                    if !ring.is_empty() {
                        let k = ring.len() / 2;
                        outer[gx] = *ring.select_nth_unstable_by(k, f32::total_cmp).1;
                    }
                }
                Ok::<(), String>(())
            },
        )?;
    let lerp = |grid: &[f32], cx: usize, cy: usize| {
        let (gx, gy) = (cx / G, cy / G);
        let (tx, ty) = ((cx % G) as f32 / G as f32, (cy % G) as f32 / G as f32);
        let at = |x: usize, y: usize| grid[y * gw + x];
        (at(gx, gy) * (1. - tx) + at(gx + 1, gy) * tx) * (1. - ty)
            + (at(gx, gy + 1) * (1. - tx) + at(gx + 1, gy + 1) * tx) * ty
    };
    let mut maps = Maps {
        opacity: vec![0.; w * h],
        confidence: vec![0.; w * h],
        edge: vec![0.; w * h],
        variation: vec![0.; w * h],
        refine_seeds: Vec::new(),
        blend_veto: Vec::new(),
        min_component,
    };
    let native = native_luma(frames);
    let mut wider_opacity = vec![0.; w * h];
    let mut wider_variation = vec![0.; w * h];
    (
        maps.opacity.par_chunks_mut(w),
        maps.variation.par_chunks_mut(w),
        maps.edge.par_chunks_mut(w),
        wider_opacity.par_chunks_mut(w),
        wider_variation.par_chunks_mut(w),
    )
        .into_par_iter()
        .enumerate()
        .try_for_each_init(
            || Vec::with_capacity(frames.len()),
            |magnitudes, (y, (opacity, variation, edge, wider_opacity, wider_variation))| {
                checkpoint()?;
                for x in 0..w {
                    let px = ox + x;
                    let py = oy + y;
                    let cx = px - x0;
                    let cy = py - y0;
                    if bar[cy * cw + cx] { continue; }
                    let local_reference = lerp(&local_grid, cx, cy);
                    let outer_reference = lerp(&outer_grid, cx, cy);
                    let reference = local_reference.max(outer_reference);
                    let spread = ranges[cy * cw + cx];
                    wider_opacity[x] = if reference >= 0.06 {
                        (1. - spread / reference).clamp(0., 1.)
                    } else {
                        0.
                    };
                    wider_variation[x] = reference;
                    variation[x] = local_reference;
                    if local_reference < 0.06 {
                        continue;
                    }
                    opacity[x] = (1. - spread / local_reference).clamp(0., 1.);
                    // Repeated signed RGB differences distinguish a persistent boundary from
                    // edges passing through a pixel. Test both axes; avoid luminance-only failure on colored logos.
                    let mut coherence = 0f32;
                    for (dx, dy) in [(edge_offset, 0), (0, edge_offset)] {
                        let ax = px.saturating_sub(dx).max(x0);
                        let ay = py.saturating_sub(dy).max(y0);
                        let bx = (px + dx).min(x1 - 1);
                        let by = (py + dy).min(y1 - 1);
                        // A gray overlay reverses contrast over light versus dark scenery.
                        // Require strong temporal attenuation as well as an edge present in
                        // at least three quarters of the observations; sign alone is not evidence.
                        if opacity[x] >= 0.55 {
                            magnitudes.clear();
                            magnitudes.extend(frames.iter().map(|f| {
                                let a = f.edge_pixel(ax, ay, native);
                                let b = f.edge_pixel(bx, by, native);
                                (0..3).map(|c| (b[c] - a[c]).powi(2)).sum::<f32>().sqrt()
                            }));
                            let quartile = magnitudes.len() / 4;
                            let persistent = *magnitudes.select_nth_unstable_by(quartile, f32::total_cmp).1;
                            coherence = coherence.max((persistent / 0.08).clamp(0., 1.));
                        }
                        let a = medians[(ay - y0) * cw + ax - x0];
                        let b = medians[(by - y0) * cw + bx - x0];
                        let mut direction: [f32; 3] = std::array::from_fn(|c| b[c] - a[c]);
                        if native {
                            // Luma supplied the median and spread. Chroma only
                            // contributes to the persistent edge direction.
                            let mut chroma = [0.; 2];
                            for frame in frames {
                                let a = frame.edge_pixel(ax, ay, true);
                                let b = frame.edge_pixel(bx, by, true);
                                for c in 0..2 {
                                    chroma[c] += b[c + 1] - a[c + 1];
                                }
                            }
                            for c in 0..2 {
                                direction[c + 1] = chroma[c] / frames.len() as f32;
                            }
                        }
                        let norm = direction.iter().map(|v| v * v).sum::<f32>().sqrt();
                        if norm < 0.04 {
                            continue;
                        }
                        let consistent = frames
                            .iter()
                            .filter(|f| {
                                let a = f.edge_pixel(ax, ay, native);
                                let b = f.edge_pixel(bx, by, native);
                                let dot = (0..3).map(|c| (b[c] - a[c]) * direction[c]).sum::<f32>() / norm;
                                dot > 0.025
                            })
                            .count() as f32
                            / frames.len() as f32;
                        coherence = coherence
                            .max(((consistent - 0.65) / 0.35).clamp(0., 1.) * (norm / 0.12).min(1.));
                    }
                    edge[x] = coherence;
                }
                Ok::<(), String>(())
            },
        )?;
    if scale > 1 {
        // Averaging across a thin stroke weakens its opacity and can break its
        // coarse component. Persistent edges can still guide native refinement.
        maps.refine_seeds = (0..w * h)
            .map(|p| maps.opacity[p] >= 0.18 && maps.edge[p] > 0.85)
            .collect();
    }
    // Use wider context only for enclosed interiors, not open background.
    // A one-pixel closing seals sampling gaps in a persistent outline. Actual
    // holes remain clean unless their temporal evidence also supports an overlay.
    let solid: Vec<_> = maps.opacity.iter().map(|&a| a >= 0.35).collect();
    let mut expanded = vec![false; w * h];
    let mut closed = vec![false; w * h];
    for y in 0..h {
        checkpoint()?;
        for x in 0..w {
            expanded[y * w + x] = (y.saturating_sub(1)..=(y + 1).min(h - 1))
                .any(|yy| (x.saturating_sub(1)..=(x + 1).min(w - 1)).any(|xx| solid[yy * w + xx]));
        }
    }
    for y in 0..h {
        checkpoint()?;
        for x in 0..w {
            closed[y * w + x] = (y.saturating_sub(1)..=(y + 1).min(h - 1)).all(|yy| {
                (x.saturating_sub(1)..=(x + 1).min(w - 1)).all(|xx| expanded[yy * w + xx])
            });
        }
    }
    let mut outside = vec![false; w * h];
    let mut queue = Vec::new();
    for y in 0..h {
        checkpoint()?;
        for x in 0..w {
            if (x == 0 || y == 0 || x + 1 == w || y + 1 == h) && !closed[y * w + x] {
                outside[y * w + x] = true;
                queue.push(y * w + x);
            }
        }
    }
    let mut cursor = 0;
    while cursor < queue.len() {
        if cursor % 4096 == 0 {
            checkpoint()?;
        }
        let p = queue[cursor];
        cursor += 1;
        let (x, y) = (p % w, p / w);
        for q in [
            if x > 0 { Some(p - 1) } else { None },
            if x + 1 < w { Some(p + 1) } else { None },
            if y > 0 { Some(p - w) } else { None },
            if y + 1 < h { Some(p + w) } else { None },
        ]
        .into_iter()
        .flatten()
        {
            if !outside[q] && !closed[q] {
                outside[q] = true;
                queue.push(q);
            }
        }
    }
    for p in 0..w * h {
        if !outside[p] && wider_opacity[p] >= 0.6 {
            maps.opacity[p] = maps.opacity[p].max(wider_opacity[p]);
            maps.variation[p] = wider_variation[p];
        }
    }
    // Retain spatially connected stable interiors only if supported by persistent
    // boundaries. This fills strokes rather than returning just their outlines.
    let mut stamp = vec![0u32; cw * ch];
    let mut stamp_id = 0u32;
    let mut visited = vec![false; w * h];
    let mut small_marks: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
    let confirm = |maps: &mut Maps, component: &[usize], edge_evidence: f32| {
        for &p in component {
            let dynamic = ((maps.variation[p] - 0.06) / 0.12).clamp(0., 1.);
            maps.confidence[p] = edge_evidence
                * dynamic
                * ((maps.opacity[p] - 0.25) / 0.55).clamp(0., 1.)
                * (frames.len() as f32 / 16.).min(1.);
        }
    };
    for start in 0..w * h {
        if start % 4096 == 0 {
            checkpoint()?;
        }
        if visited[start] || maps.opacity[start] < 0.35 {
            continue;
        }
        let mut component = vec![start];
        visited[start] = true;
        let mut cursor = 0;
        let mut seeds = 0;
        while cursor < component.len() {
            if cursor % 4096 == 0 {
                checkpoint()?;
            }
            let p = component[cursor];
            cursor += 1;
            if maps.edge[p] > 0.85 {
                seeds += 1;
            }
            let (x, y) = (p % w, p / w);
            for q in [
                if x > 0 { Some(p - 1) } else { None },
                if x + 1 < w { Some(p + 1) } else { None },
                if y > 0 { Some(p - w) } else { None },
                if y + 1 < h { Some(p + w) } else { None },
            ]
            .into_iter()
            .flatten()
            {
                if !visited[q] && maps.opacity[q] >= 0.35 {
                    visited[q] = true;
                    component.push(q);
                }
            }
        }
        let edge_evidence = (seeds as f32 / full_seeds).min(1.);
        // An overlay is an island: the band around it must be mostly changing scenery.
        // Stationary scenery beside motion, and anything hugging a bar, is not.
        stamp_id += 1;
        let mut frontier: Vec<(usize, u32)> = component
            .iter()
            .map(|&p| ((oy + p / w - y0) * cw + ox + p % w - x0, 0))
            .collect();
        for &(q, _) in &frontier { stamp[q] = stamp_id; }
        let (mut band, mut moving, mut at) = (0usize, 0usize, 0);
        let small = component.len() < min_component;
        let mut neighbours = Vec::new();
        while at < frontier.len() {
            let (q, d) = frontier[at];
            at += 1;
            if d == band_reach { continue; }
            let (qx, qy) = (q % cw, q / cw);
            for n in [
                if qx > 0 { Some(q - 1) } else { None },
                if qx + 1 < cw { Some(q + 1) } else { None },
                if qy > 0 { Some(q - cw) } else { None },
                if qy + 1 < ch { Some(q + cw) } else { None },
            ].into_iter().flatten() {
                if stamp[n] == stamp_id { continue; }
                stamp[n] = stamp_id;
                let (nx, ny) = (n % cw + x0, n / cw + y0);
                let inside = nx >= ox && nx < ox + w && ny >= oy && ny < oy + h;
                if inside && maps.opacity[(ny - oy) * w + nx - ox] >= 0.35 {
                    if small { neighbours.push((ny - oy) * w + nx - ox); }
                    continue;
                }
                band += 1;
                moving += usize::from(!bar[n] && ranges[n] >= 0.04);
                frontier.push((n, d + 1));
            }
        }
        let surrounded = band > 0 && moving as f32 >= band as f32 * 0.7;
        let enough = if small {
            component.len() >= small_component && seeds as f32 >= full_seeds && !neighbours.is_empty()
        } else {
            seeds >= min_seeds
        };
        if !enough || !surrounded {
            for p in component {
                maps.opacity[p] = 0.;
            }
            continue;
        }
        if scale == 1 && blend::contradicts(
            frames, &component, &maps.opacity, [ox, oy, w],
            frontier.iter()
                .filter(|&&(p, d)| d > 0 && !bar[p] && ranges[p] >= 0.04)
                .map(|&(p, _)| [x0 + p % cw, y0 + p / cw]),
            checkpoint,
        )? {
            if maps.blend_veto.is_empty() {
                maps.blend_veto.resize(w * h, false);
            }
            for p in component {
                // Zero confidence keeps it out of review. Preserve opacity so
                // later components still exclude it from their background band.
                maps.blend_veto[p] = true;
            }
            continue;
        }
        if small {
            // Its neighbours may not have been judged yet.
            small_marks.push((component, neighbours));
        } else {
            confirm(&mut maps, &component, edge_evidence);
        }
    }
    for (component, neighbours) in small_marks {
        if neighbours.iter().any(|&p| maps.confidence[p] > 0.) {
            confirm(&mut maps, &component, 1.);
        } else {
            for p in component {
                maps.opacity[p] = 0.;
            }
        }
    }
    // The islands a selection keeps are parts of components judged above.
    maps.min_component = small_component;

    Ok(maps)
}

impl Maps {
    pub fn selection(&self, width: usize, level: u8, check: Check<'_>) -> Result<Vec<u8>, String> {
        let factor = threshold_factor(level);
        select_islands(width, self.opacity.len(), self.min_component,
            |i| self.opacity[i] >= OPACITY * factor && self.confidence[i] >= CONFIDENCE * factor,
            check,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_check_keeps_translucent_logos_and_rejects_independent_scenery() {
        let blend = |bg: u8, fg: u8, linear: bool| {
            let (bg, fg) = (f32::from(bg) / 255., f32::from(fg) / 255.);
            // Approximate display transfer for the linear-light fixture.
            let value = if linear {
                (0.35 * bg.powf(2.2) + 0.65 * fg.powf(2.2)).powf(1. / 2.2)
            } else {
                0.35 * bg + 0.65 * fg
            };
            (255. * value).round() as u8
        };
        for linear in [false, true] {
            let frames: Vec<_> = (0..64).map(|t| {
                let bg = [53, 89, 127].map(|k| (24 + t * k % 208) as u8);
                let logo = std::array::from_fn(|c| blend(bg[c], [225, 218, 210][c], linear));
                let scenery = [17, 23, 31].map(|k| (110 + t * k % 67) as u8);
                let rgb = (0..160 * 96).flat_map(|p| match (p % 160, p / 160) {
                    (30..=45, 22..=73) => logo,
                    (106..=121, 22..=73) => scenery,
                    _ => bg,
                }).collect();
                Frame::new(160, 96, rgb).unwrap()
            }).collect();
            let maps = detect(&frames, [0, 0, 160, 96], 32);
            for y in 22..74 {
                for x in 30..46 {
                    assert!(maps.confidence[y * 160 + x] >= 0.25, "logo pixel {x},{y}, linear={linear}");
                    assert_eq!(maps.confidence[y * 160 + x + 76], 0., "scenery pixel {x},{y}, linear={linear}");
                }
            }
        }
    }

    #[test]
    fn finds_static_strokes_over_unregistered_backgrounds() {
        let mut state = 17u32;
        let frames: Vec<_> = (0..32)
            .map(|_| {
                let rgb = (0..80 * 64)
                    .flat_map(|p| {
                        let alpha = if (34..42).contains(&(p % 80)) && (12..52).contains(&(p / 80))
                        {
                            0.7
                        } else {
                            0.
                        };
                        std::array::from_fn::<_, 3, _>(|_| {
                            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                            (((state >> 24) as f32) * (1. - alpha) + 220. * alpha).round() as u8
                        })
                    })
                    .collect();
                Frame::new(80, 64, rgb).unwrap()
            })
            .collect();
        let m = detect(&frames, [20, 6, 40, 52], 16);
        let center = 26 * 40 + 18;
        assert!(m.confidence[center] > 0.5);
        assert!((m.opacity[center] - 0.7).abs() < 0.15);
        let false_positives = m
            .confidence
            .iter()
            .enumerate()
            .filter(|(p, c)| **c > 0.5 && !(14..22).contains(&(p % 40)))
            .count();
        assert!(false_positives < 20, "{false_positives} false positives");
    }
    #[test]
    fn recovers_broad_colored_interior_and_rejects_isolated_speckles() {
        let frames: Vec<_> = (0..24)
            .map(|t| {
                let bg = [
                    40 + (t * 71 % 180) as u8,
                    30 + (t * 43 % 190) as u8,
                    20 + (t * 97 % 200) as u8,
                ];
                let mut rgb = Vec::new();
                for y in 0..64 {
                    for x in 0..72 {
                        let emblem = (20..52).contains(&x) && (12..44).contains(&y);
                        let hole = (34..38).contains(&x) && (25..29).contains(&y);
                        let speck = (7..9).contains(&x) && (7..9).contains(&y);
                        rgb.extend_from_slice(if (emblem && !hole) || speck {
                            &[210, 12, 8]
                        } else {
                            &bg
                        });
                    }
                }
                Frame::new(72, 64, rgb).unwrap()
            })
            .collect();
        let maps = detect(&frames, [0, 0, 72, 64], 8);
        // This interior has no changing pixels within the original radius.
        assert!(maps.opacity[28 * 72 + 30] > 0.95);
        assert!(maps.confidence[28 * 72 + 30] > 0.7);
        // Actual background visible through the emblem is not filled geometrically.
        assert_eq!(maps.opacity[26 * 72 + 35], 0.);
        for y in 7..9 {
            for x in 7..9 {
                assert_eq!(maps.opacity[y * 72 + x], 0.);
            }
        }
    }

    #[test]
    fn gray_strokes_survive_contrast_reversals_without_selecting_background() {
        let frames: Vec<_> = (0..16).map(|t| {
            let bg = if t % 2 == 0 { 32. } else { 224. };
            let mut rgb = Vec::new();
            for y in 0..48 {
                for x in 0..64 {
                    let stroke = (22..26).contains(&x) && (8..40).contains(&y);
                    let value = if stroke { bg * 0.3 + 128. * 0.7 } else { bg };
                    rgb.extend_from_slice(&[value as u8; 3]);
                }
            }
            Frame::new(64, 48, rgb).unwrap()
        }).collect();
        let maps = detect(&frames, [0, 0, 64, 48], 12);
        for y in 0..48 {
            for x in 0..64 {
                if (22..26).contains(&x) && (8..40).contains(&y) {
                    assert!(maps.confidence[y*64+x] >= 0.5, "missed stroke at {x},{y}");
                } else {
                    assert_eq!(maps.confidence[y*64+x], 0., "background at {x},{y}");
                }
            }
        }
    }

    #[test]
    fn entirely_static_scenery_is_unknown() {
        let f = Frame::new(32, 32, vec![120; 32 * 32 * 3]).unwrap();
        let maps = detect(&vec![f; 16], [4, 4, 24, 24], 8);
        assert!(maps.confidence.iter().all(|&v| v == 0.));
    }

    fn noisy(width: usize, height: usize, count: usize, fixed: impl Fn(usize, usize) -> Option<u8>) -> Vec<Frame> {
        let mut state = 91u32;
        (0..count)
            .map(|_| {
                let mut rgb = Vec::with_capacity(width * height * 3);
                for y in 0..height {
                    for x in 0..width {
                        for _ in 0..3 {
                            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                            rgb.push(fixed(x, y).unwrap_or((state >> 24) as u8));
                        }
                    }
                }
                Frame::new(width, height, rgb).unwrap()
            })
            .collect()
    }

    #[test]
    fn a_full_stop_is_kept_beside_a_letter_and_dropped_on_its_own() {
        let letter = |x: usize, y: usize| (40..46).contains(&x) && (30..58).contains(&y);
        let stop = |x: usize, y: usize| (51..55).contains(&x) && (54..58).contains(&y);
        let alone = |x: usize, y: usize| (100..104).contains(&x) && (20..24).contains(&y);
        let frames = noisy(144, 96, 24, |x, y| (letter(x, y) || stop(x, y) || alone(x, y)).then_some(235));
        let maps = detect(&frames, [0, 0, 144, 96], 32);
        for y in 0..96 {
            for x in 0..144 {
                let c = maps.confidence[y * 144 + x];
                if stop(x, y) || letter(x, y) {
                    assert!(c >= 0.25, "missed {x},{y}");
                } else if alone(x, y) {
                    assert_eq!(c, 0., "lone speck kept at {x},{y}");
                }
            }
        }
    }

    #[test]
    fn letterbox_bars_are_not_proposed_but_a_logo_beside_them_is() {
        let logo = |x: usize, y: usize| (60..70).contains(&x) && (40..62).contains(&y);
        let frames = noisy(96, 80, 24, |x, y| {
            if !(12..68).contains(&y) { Some(0) } else if logo(x, y) { Some(235) } else { None }
        });
        let maps = detect(&frames, [0, 0, 96, 80], 16);
        let mut stray = 0;
        for y in 0..80 {
            for x in 0..96 {
                let c = maps.confidence[y * 96 + x];
                if !(12..68).contains(&y) {
                    assert_eq!(c, 0., "bar proposed at {x},{y}");
                } else if !logo(x, y) && c > 0. {
                    stray += 1;
                }
            }
        }
        assert!(stray < 20, "{stray} stray pixels");
        assert!(maps.confidence[50 * 96 + 65] > 0.5);
    }

    #[test]
    fn stationary_scenery_beside_motion_is_unknown() {
        // Left half never changes; only the right half is moving footage.
        let frames = noisy(96, 64, 24, |x, y| {
            (x < 48).then(|| if (x / 6 + y / 6) % 2 == 0 { 40 } else { 200 })
        });
        let maps = detect(&frames, [0, 0, 96, 64], 16);
        let proposed = maps.confidence.iter().filter(|&&c| c > 0.).count();
        assert!(proposed < 20, "{proposed} pixels proposed");
    }
}
