use std::collections::HashSet;

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style};
use ratatui::Frame;

use crate::astro;
use crate::camera::Camera;
use crate::math::Vec3;
use crate::signals;
use crate::world::{aabb_normal, ray_aabb, Building, Road, World};

/// Brightness-to-glyph luminance ramp, darkest to brightest. Same technique
/// independently confirmed by two other prior-art raycasters (see CLAUDE.md);
/// this is the v1-only render mode, no textures, no colour sampling.
const RAMP: &[char] = &[' ', '.', ':', '-', '=', '+', '*', '#', '%', '@'];

/// Roughly how much wider than tall a monospace terminal cell is. Without this
/// correction the raycast picture is squashed vertically.
const CHAR_ASPECT: f64 = 0.5;

const MAX_DIST: f64 = 120.0;
const FOG_COLOR: (u8, u8, u8) = (20, 22, 28);

struct Hit {
    dist: f64,
    color: (u8, u8, u8),
    normal: Vec3,
    /// A lit window: drawn at full brightness regardless of ambient light,
    /// like a real window glowing against a dim exterior. `None` for
    /// everything else (unlit facade, ground). See `window_glow`.
    emissive: Option<(u8, u8, u8)>,
}

/// A lit-window pattern on a vertical wall, purely a function of world
/// position (and which axis the wall faces) — no per-building identity
/// needed, since two different buildings essentially never share the exact
/// same wall-aligned world coordinates, so the pattern naturally varies
/// building to building anyway. Only vertical faces qualify (roof/ground
/// normals are skipped). `night_amt` (0 day .. 1 night) gates both whether a
/// window can be lit at all and how bright it reads once it is — real lit
/// windows are a night phenomenon, not a full-daylight one.
fn window_glow(pos: Vec3, normal: Vec3, night_amt: f64) -> Option<(u8, u8, u8)> {
    if night_amt <= 0.02 || normal.y.abs() > 0.5 {
        return None;
    }
    const FLOOR_H: f64 = 3.2;
    const WINDOW_SPACING: f64 = 2.5;

    let floor_frac = (pos.y / FLOOR_H).rem_euclid(1.0);
    if !(0.25..0.75).contains(&floor_frac) {
        return None; // between window bands (spandrel/floor slab)
    }
    let floor_idx = (pos.y / FLOOR_H).floor() as i64;

    let along = if normal.x.abs() > normal.z.abs() { pos.z } else { pos.x };
    let window_frac = (along / WINDOW_SPACING).rem_euclid(1.0);
    if !(0.15..0.85).contains(&window_frac) {
        return None; // between windows (wall/mullion)
    }
    let window_idx = (along / WINDOW_SPACING).floor() as i64;

    let h = (floor_idx as u64).wrapping_mul(0x9E3779B97F4A7C15) ^ (window_idx as u64).wrapping_mul(0xC2B2AE3D27D4EB4F);
    if h % 3 != 0 {
        return None; // most windows are dark at any given moment
    }

    let warm = (255.0, 205.0, 130.0);
    Some((
        (warm.0 * night_amt) as u8,
        (warm.1 * night_amt) as u8,
        (warm.2 * night_amt) as u8,
    ))
}

fn cast(
    origin: Vec3,
    dir: Vec3,
    buildings: &[&Building],
    roads: &[&Road],
    world: &World,
    night_amt: f64,
) -> Option<Hit> {
    let mut best: Option<Hit> = None;

    for b in buildings {
        if let Some(t) = ray_aabb(origin, dir, b.min, b.max) {
            if t < MAX_DIST && best.as_ref().is_none_or(|h| t < h.dist) {
                let hit_pos = origin + dir * t;
                let normal = aabb_normal(hit_pos, b.min, b.max);
                best = Some(Hit {
                    dist: t,
                    color: b.color,
                    normal,
                    emissive: window_glow(hit_pos, normal, night_amt),
                });
            }
        }
    }

    // Ground plane at y = 0, only relevant looking downward from above it.
    if dir.y < -1e-6 && origin.y > 0.0 {
        let t = -origin.y / dir.y;
        if t > 0.001 && t < MAX_DIST && best.as_ref().is_none_or(|h| t < h.dist) {
            let hit = origin + dir * t;
            let color = ground_color(hit, world, roads);
            best = Some(Hit {
                dist: t,
                color,
                normal: Vec3::new(0.0, 1.0, 0.0),
                emissive: None,
            });
        }
    }

    best
}

/// Point on the segment (ax, az)-(bx, bz) closest to (px, pz).
fn closest_point_on_segment(px: f64, pz: f64, ax: f64, az: f64, bx: f64, bz: f64) -> (f64, f64) {
    let dx = bx - ax;
    let dz = bz - az;
    let len2 = dx * dx + dz * dz;
    if len2 < 1e-9 {
        return (ax, az);
    }
    let t = (((px - ax) * dx + (pz - az) * dz) / len2).clamp(0.0, 1.0);
    (ax + dx * t, az + dz * t)
}

/// Shortest distance from (px, pz) to the segment (ax, az)-(bx, bz).
fn dist_point_to_segment(px: f64, pz: f64, ax: f64, az: f64, bx: f64, bz: f64) -> f64 {
    let (cx, cz) = closest_point_on_segment(px, pz, ax, az, bx, bz);
    ((px - cx).powi(2) + (pz - cz).powi(2)).sqrt()
}

/// The point along `road`'s whole polyline nearest to (px, pz) — used to
/// anchor a street label where the camera actually is, not at the way's
/// geometric midpoint, which can be well past label range for a long way even
/// when the camera is right next to one end of it (a real bug: this is
/// exactly what silently suppressed every street label during Phase 3.5
/// testing, 2026-09-17 — `roads_within`'s cull is deliberately generous, so a
/// road could be a candidate while its midpoint was still 100+m away).
fn nearest_point_on_road(road: &Road, px: f64, pz: f64) -> (f64, f64) {
    let mut best: Option<(f64, (f64, f64))> = None;
    for seg in road.pts.windows(2) {
        let p = closest_point_on_segment(px, pz, seg[0].0, seg[0].1, seg[1].0, seg[1].1);
        let d2 = (px - p.0).powi(2) + (pz - p.1).powi(2);
        if best.map(|(bd, _)| d2 < bd).unwrap_or(true) {
            best = Some((d2, p));
        }
    }
    best.map(|(_, p)| p).unwrap_or(road.pts[0])
}

fn ground_color(hit: Vec3, world: &World, roads: &[&Road]) -> (u8, u8, u8) {
    if !world.procedural {
        // Real street geometry (Phase 3): find the nearest road within its
        // own width and colour by whether it carries vehicles or not, rather
        // than the single flat placeholder tone Phase 2 used.
        let mut nearest: Option<(f64, bool)> = None;
        for r in roads {
            for seg in r.pts.windows(2) {
                let d = dist_point_to_segment(hit.x, hit.z, seg[0].0, seg[0].1, seg[1].0, seg[1].1);
                if d <= r.width * 0.5 && nearest.map(|(nd, _)| d < nd).unwrap_or(true) {
                    nearest = Some((d, r.drivable));
                }
            }
        }
        return match nearest {
            // Lightened from (42,42,45) — user feedback, 2026-09-17: roads
            // read as basically solid black, especially once night ambient
            // dims things further. Still visibly darker than the sidewalk.
            Some((_, true)) => (78, 78, 85),   // asphalt carriageway
            Some((_, false)) => (95, 90, 78),  // sidewalk / footway pavement
            // Off-street: real park/forest/water colour when the point falls
            // inside a fetched green area (added in response to real user
            // feedback, 2026-09-17, that a sparse suburban area with no
            // vegetation data rendered as one huge featureless pavement
            // expanse), otherwise the generic off-street tone.
            None => match world.green_area_at(hit.x, hit.z).map(|g| g.kind) {
                Some(crate::world::GreenKind::Park) => (60, 110, 55),
                Some(crate::world::GreenKind::Forest) => (35, 75, 40),
                Some(crate::world::GreenKind::Water) => (45, 95, 150),
                None => (58, 64, 54),
            },
        };
    }
    let half_street = world.street_width * 0.5;
    let fx = (hit.x.rem_euclid(world.block_size) - world.block_size / 2.0).abs();
    let fz = (hit.z.rem_euclid(world.block_size) - world.block_size / 2.0).abs();
    let on_street = fx < half_street || fz < half_street;
    if on_street {
        (78, 78, 85) // asphalt — same lightened tone as the real-data path
    } else {
        (70, 68, 60) // sidewalk / open ground
    }
}

/// Sky colour, day/night-blended, full elevation gradient. Deliberately *not*
/// run through `shade()`'s luminance-ramp glyph selection — a sky pixel is
/// drawn as a solid full block instead (see the call site), because a smooth
/// gradient has no texture for a sparse density-ramp character to represent.
/// At real midday (confirmed: this was written at 11:34am NYC time,
/// 2026-09-17, with day_amt effectively 1.0) the old ramp-shaded sky still
/// came out mostly dark, sparse dots — indistinguishable from night — which
/// is what actually prompted "it feels like night," not a day/night calc bug.
fn sky_color(dir: Vec3, day_amt: f64) -> (u8, u8, u8) {
    let t = (dir.y.max(0.0)).powf(0.6);
    let lerp3 = |a: (f64, f64, f64), b: (f64, f64, f64), t: f64| {
        (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t)
    };
    let horizon = lerp3((25.0, 28.0, 45.0), (185.0, 205.0, 225.0), day_amt);
    let zenith = lerp3((4.0, 6.0, 16.0), (60.0, 120.0, 200.0), day_amt);
    let lerp = |a: f64, b: f64| a + (b - a) * t;
    (
        lerp(horizon.0, zenith.0) as u8,
        lerp(horizon.1, zenith.1) as u8,
        lerp(horizon.2, zenith.2) as u8,
    )
}

fn shade(base: (u8, u8, u8), brightness: f64, dist: f64) -> ((u8, u8, u8), char) {
    // Gamma-brighten the lighting term itself (not just the ambient floor,
    // see the call site) before it drives either the colour or the glyph:
    // without this, most facades not directly facing the fixed sun landed in
    // the low-mid brightness range, which the density ramp renders as sparse
    // '.'/':' on a near-black background — visually near-indistinguishable
    // from unlit, even though the underlying colour wasn't actually dark.
    // Confirmed as a real legibility problem from an actual screenshot
    // (2026-09-17), not a style call.
    let brightness = brightness.clamp(0.0, 1.0).powf(0.55);
    let (r, g, b) = base;
    let lit = (
        (r as f64 * brightness) as u8,
        (g as f64 * brightness) as u8,
        (b as f64 * brightness) as u8,
    );
    let fog_t = (dist / MAX_DIST).clamp(0.0, 1.0).powf(1.5);
    let blend = |a: u8, fog: u8| (a as f64 * (1.0 - fog_t) + fog as f64 * fog_t) as u8;
    let color = (
        blend(lit.0, FOG_COLOR.0),
        blend(lit.1, FOG_COLOR.1),
        blend(lit.2, FOG_COLOR.2),
    );
    // The glyph should track how bright the lit *material* actually reads, not
    // just the diffuse term in isolation — otherwise dark asphalt and pale
    // sidewalk pick the same character and only the colour tells them apart.
    let luma = (0.299 * lit.0 as f64 + 0.587 * lit.1 as f64 + 0.114 * lit.2 as f64) / 255.0;
    let ramp_brightness = luma * (1.0 - fog_t);
    let idx = ((ramp_brightness * (RAMP.len() - 1) as f64).round() as usize).min(RAMP.len() - 1);
    (color, RAMP[idx])
}

/// 0 (full night) .. 1 (sun comfortably up), smoothed across the
/// sunrise/sunset transition rather than a hard cutoff at the horizon.
fn day_amount(sun_altitude_y: f64) -> f64 {
    let t = ((sun_altitude_y + 0.15) / 0.30).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub fn render_scene(
    frame: &mut Frame,
    area: Rect,
    camera: &Camera,
    world: &World,
    now_secs: f64,
    show_labels: bool,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let w = area.width as f64;
    let h = area.height as f64;
    let aspect = (w * CHAR_ASPECT) / h;
    // Real sun position (Phase 3) replaces the fixed angle Phase 0-2 used —
    // confirmed from user feedback that the fixed angle read as permanent
    // dusk/night lighting. `day_amt` scales both the ambient floor and the
    // sky brightness so real local night is actually dark and real daytime
    // is actually bright, rather than the same fixed middling exposure
    // regardless of when the sun really is.
    let sun = astro::sun_direction_now(world.lat0, world.lon0);
    let day_amt = day_amount(sun.y);
    // Night floor raised from 0.20: confirmed real dusk (7pm in Stockholm in
    // September, near sunset at that latitude) still needs to stay legible —
    // "realistic" pitch darkness isn't the goal, a game needs to read even at
    // night. User feedback, 2026-09-17: dusk looked "too dark."
    let ambient = 0.30 + 0.25 * day_amt;
    let diffuse_weight = 0.15 + 0.30 * day_amt;
    let buf = frame.buffer_mut();

    let cam_local = Camera {
        pos: camera.pos,
        yaw: camera.yaw,
        pitch: camera.pitch,
        view: camera.view,
        right: camera.right,
        up: camera.up,
        fov_scale: camera.fov_scale,
        aspect,
    };

    // Broad-phase distance cull, computed once per frame rather than once per
    // ray: a real OSM extract can hold thousands of buildings (see CLAUDE.md
    // Phase 2), and testing every one of them against every one of the few
    // thousand rays in a frame doesn't fit a 30fps budget. `buildings_within`
    // measures to each building's nearest surface point (not its centre), so
    // MAX_DIST is the exact radius that can't miss anything a ray could hit.
    let candidates = world.buildings_within(camera.pos, MAX_DIST);
    let road_candidates = world.roads_within(camera.pos, MAX_DIST);

    for cy in 0..area.height {
        for cx in 0..area.width {
            let ndc_x = ((cx as f64 + 0.5) / w) * 2.0 - 1.0;
            let ndc_y = 1.0 - ((cy as f64 + 0.5) / h) * 2.0;
            let dir = cam_local.ray_dir(ndc_x, ndc_y);

            let (color, glyph) = match cast(camera.pos, dir, &candidates, &road_candidates, world, 1.0 - day_amt) {
                Some(hit) => {
                    if let Some(emissive) = hit.emissive {
                        // A lit window: full brightness regardless of ambient
                        // (a real window glows on its own), only distance
                        // fog still applies.
                        shade(emissive, 1.0, hit.dist)
                    } else {
                        let diffuse = hit.normal.dot(sun).max(0.0);
                        let brightness = ambient + diffuse * diffuse_weight;
                        shade(hit.color, brightness, hit.dist)
                    }
                }
                None => (sky_color(dir, day_amt), '█'),
            };

            let screen_x = area.x + cx;
            let screen_y = area.y + cy;
            if let Some(cell) = buf.cell_mut(Position {
                x: screen_x,
                y: screen_y,
            }) {
                // Background tinted toward the same colour as the glyph,
                // rather than a fixed near-black — a sparse ramp glyph (e.g.
                // '-' or ':') on a flat unrelated dark background reads as a
                // dashed pattern on black rather than a dim filled surface,
                // which is exactly what made dusk/night buildings look like
                // thin red dashes instead of solid dim facades (user
                // feedback, 2026-09-17, with a real screenshot at real dusk).
                let bg = (
                    (FOG_COLOR.0 as f64 * 0.65 + color.0 as f64 * 0.35) as u8,
                    (FOG_COLOR.1 as f64 * 0.65 + color.1 as f64 * 0.35) as u8,
                    (FOG_COLOR.2 as f64 * 0.65 + color.2 as f64 * 0.35) as u8,
                );
                cell.set_char(glyph);
                cell.set_fg(Color::Rgb(color.0, color.1, color.2));
                cell.set_bg(Color::Rgb(bg.0, bg.1, bg.2));
            }
        }
    }

    // Traffic signal lamps, drawn from the real signal-junction graph (Phase
    // 3) — one point per approach, coloured by that approach's real phase.
    const SIGNAL_HEIGHT: f64 = 4.0;
    const SIGNAL_REACH: f64 = 3.0;
    for jn in &world.road_graph.signal_junctions {
        let base = Vec3::new(jn.x, SIGNAL_HEIGHT, jn.z);
        if (base - camera.pos).mag() > MAX_DIST {
            continue;
        }
        for approach in &jn.approaches {
            let pos = Vec3::new(
                jn.x + approach.dx * SIGNAL_REACH,
                SIGNAL_HEIGHT,
                jn.z + approach.dz * SIGNAL_REACH,
            );
            let phase = signals::signal_state(now_secs, approach.group, jn.offset);
            // Full block, not a ramp glyph — `trafficlights.js` draws its
            // signal lamps with '█' specifically "so they read as solid
            // lights in every render mode." '@' is also the top of our own
            // luminance ramp (a sunlit wall can render as '@' too), so a
            // colored signal light was easy to lose among ordinary bright
            // surfaces (confirmed from a user screenshot, 2026-09-17).
            draw_point(buf, area, &cam_local, camera.pos, pos, &candidates, phase.color(), '█');
        }
    }

    // Street lamps (Phase 3) — not real OSM furniture, spaced along real
    // street geometry (see `osm::place_lamps`). Brighter once it's actually
    // dark out, same `day_amt` driving the sky/ambient above, so they read as
    // *lit* lamps rather than a fixed decoration.
    // Raised the daytime floor and the night ceiling, and switched to a solid
    // block glyph like the signal lights, same reasoning: a ramp/point glyph
    // reads as a dim speck rather than an actual light source.
    let lamp_color = {
        let t = 1.0 - day_amt;
        let base = (170.0, 145.0, 90.0);
        let lit = (255.0, 220.0, 160.0);
        (
            (base.0 + (lit.0 - base.0) * t) as u8,
            (base.1 + (lit.1 - base.1) * t) as u8,
            (base.2 + (lit.2 - base.2) * t) as u8,
        )
    };
    for lamp in &world.lamps {
        let pos = Vec3::new(lamp.x, 3.0, lamp.z);
        if (pos - camera.pos).mag() > MAX_DIST {
            continue;
        }
        draw_point(buf, area, &cam_local, camera.pos, pos, &candidates, lamp_color, '█');
    }

    // Trees (real OSM `natural=tree` nodes) — added in response to real user
    // feedback (2026-09-17) that a sparse suburban area had nothing to serve
    // as a landmark. A canopy-height marker, not real canopy geometry.
    const TREE_COLOR: (u8, u8, u8) = (55, 120, 50);
    for tree in world.trees_within(camera.pos, MAX_DIST) {
        let pos = Vec3::new(tree.x, 2.0, tree.z);
        draw_point(buf, area, &cam_local, camera.pos, pos, &candidates, TREE_COLOR, '#');
    }

    // Street/building name labels — off by default (`N` toggles), and capped
    // to a much shorter distance than MAX_DIST: legible text needs to be much
    // closer than a lit silhouette does. Real OSM data almost always names
    // streets but rarely names ordinary buildings, so building labels are
    // naturally sparse; street ways are frequently split into many short
    // segments between cross streets, so the same name is deduped per frame
    // rather than repeated at every segment.
    if show_labels {
        const LABEL_MAX_DIST: f64 = 50.0;
        const LABEL_COLOR: (u8, u8, u8) = (230, 230, 200);

        let mut seen_street_names: HashSet<&str> = HashSet::new();
        for road in &road_candidates {
            let Some(name) = &road.name else { continue };
            if seen_street_names.contains(name.as_str()) {
                continue;
            }
            let nearest = nearest_point_on_road(road, camera.pos.x, camera.pos.z);
            let pos = Vec3::new(nearest.0, 1.0, nearest.1);
            if (pos - camera.pos).mag() > LABEL_MAX_DIST {
                continue;
            }
            // Only claim the name once we're actually attempting to draw it
            // near the camera — claiming it on a first, out-of-range sighting
            // would silently block a real, in-range chance later.
            seen_street_names.insert(name.as_str());
            draw_label(buf, area, &cam_local, camera.pos, pos, &candidates, name, LABEL_COLOR);
        }

        for b in &candidates {
            let Some(name) = &b.name else { continue };
            let cx = (b.min.x + b.max.x) * 0.5;
            let cz = (b.min.z + b.max.z) * 0.5;
            let pos = Vec3::new(cx, 2.5, cz);
            if (pos - camera.pos).mag() > LABEL_MAX_DIST {
                continue;
            }
            draw_label(buf, area, &cam_local, camera.pos, pos, &candidates, name, LABEL_COLOR);
        }
    }

    draw_minimap(buf, area, camera, world, now_secs);
}

/// A small north-up radar in the top-right corner — the raycast view alone
/// gives no overhead sense of the street grid, which direction is actually
/// north, or what's nearby (user request, 2026-09-17: "a small circular
/// cutout map that shows your direction with an indication for north").
/// Fixed-north rather than heading-up: simpler, and matches the plain map
/// convention the request described. Reuses `buildings_within`/
/// `roads_within` — cheap, since these are already computed for the main
/// raycast pass's own culling, just at a much shorter radius.
fn draw_minimap(buf: &mut Buffer, area: Rect, camera: &Camera, world: &World, now_secs: f64) {
    const RADIUS_CELLS: f64 = 8.0;
    const RADIUS_METERS: f64 = 70.0;
    // Character cells are roughly twice as tall as wide (see CHAR_ASPECT) —
    // scale rows differently from columns so the circle actually looks round
    // on screen instead of a tall oval.
    const ROW_ASPECT: f64 = 0.55;

    let diameter_cols = (RADIUS_CELLS * 2.0) as i32 + 1;
    let diameter_rows = (RADIUS_CELLS * 2.0 * ROW_ASPECT) as i32 + 1;
    const MARGIN: i32 = 2;
    // Bottom-right corner, per user request — sitting just above the status
    // bar's own row rather than overlapping it.
    const STATUS_BAR_ROWS: i32 = 1;
    let origin_col = area.width as i32 - diameter_cols - MARGIN;
    let origin_row = area.height as i32 - diameter_rows - MARGIN - STATUS_BAR_ROWS;
    if origin_col < 0 || origin_row < 0 {
        return; // terminal too small for the overlay
    }
    let center_col = origin_col + diameter_cols / 2;
    let center_row = origin_row + diameter_rows / 2;

    let put = |buf: &mut Buffer, col: i32, row: i32, ch: char, fg: (u8, u8, u8)| {
        if col < 0 || row < 0 {
            return;
        }
        let (col, row) = (col as u16, row as u16);
        if col >= area.width || row >= area.height {
            return;
        }
        if let Some(cell) = buf.cell_mut(Position { x: area.x + col, y: area.y + row }) {
            cell.set_char(ch);
            cell.set_fg(Color::Rgb(fg.0, fg.1, fg.2));
            cell.set_bg(Color::Rgb(10, 10, 16));
        }
    };
    let in_circle = |col: i32, row: i32| -> bool {
        let dx = (col - center_col) as f64;
        let dy = (row - center_row) as f64 / ROW_ASPECT;
        (dx * dx + dy * dy).sqrt() <= RADIUS_CELLS
    };
    // World (x east, z north) -> minimap cell. North is "up" (smaller row).
    let world_to_cell = |wx: f64, wz: f64| -> (i32, i32) {
        let dx = wx - camera.pos.x;
        let dz = wz - camera.pos.z;
        let col = center_col + (dx / RADIUS_METERS * RADIUS_CELLS).round() as i32;
        let row = center_row - (dz / RADIUS_METERS * RADIUS_CELLS * ROW_ASPECT).round() as i32;
        (col, row)
    };

    // Background: a dim dotted fill inside the circle so it reads as a
    // distinct cutout against the 3D scene behind it, not a stray overlay.
    for row in origin_row..origin_row + diameter_rows {
        for col in origin_col..origin_col + diameter_cols {
            if in_circle(col, row) {
                put(buf, col, row, '.', (40, 42, 46));
            }
        }
    }

    // Green areas as a filled patch — parks/forests/water make good, memorable
    // landmarks on a minimap (that's the whole point of showing them here).
    for row in origin_row..origin_row + diameter_rows {
        for col in origin_col..origin_col + diameter_cols {
            if !in_circle(col, row) {
                continue;
            }
            // Inverse of world_to_cell, cell centre -> world position.
            let wx = camera.pos.x + (col - center_col) as f64 / RADIUS_CELLS * RADIUS_METERS;
            let wz = camera.pos.z - (row - center_row) as f64 / (RADIUS_CELLS * ROW_ASPECT) * RADIUS_METERS;
            if let Some(g) = world.green_area_at(wx, wz) {
                let color = match g.kind {
                    crate::world::GreenKind::Park => (60, 110, 55),
                    crate::world::GreenKind::Forest => (35, 75, 40),
                    crate::world::GreenKind::Water => (45, 95, 150),
                };
                put(buf, col, row, ':', color);
            }
        }
    }

    for road in world.roads_within(camera.pos, RADIUS_METERS) {
        let color = if road.drivable { (95, 95, 100) } else { (75, 72, 62) };
        for &(x, z) in &road.pts {
            let (col, row) = world_to_cell(x, z);
            if in_circle(col, row) {
                put(buf, col, row, '.', color);
            }
        }
    }

    for b in world.buildings_within(camera.pos, RADIUS_METERS) {
        let (col, row) = world_to_cell((b.min.x + b.max.x) * 0.5, (b.min.z + b.max.z) * 0.5);
        if in_circle(col, row) {
            put(buf, col, row, '#', (120, 115, 105));
        }
    }

    for jn in &world.road_graph.signal_junctions {
        let (col, row) = world_to_cell(jn.x, jn.z);
        if in_circle(col, row) {
            if let Some(a) = jn.approaches.first() {
                let phase = signals::signal_state(now_secs, a.group, jn.offset);
                put(buf, col, row, '+', phase.color());
            }
        }
    }

    put(buf, center_col, origin_row, 'N', (230, 230, 200));

    // Player: a fixed centre marker, plus an 8-way arrow one cell toward the
    // real heading — fixed-north means the map doesn't rotate, so facing has
    // to be shown as a direction indicator instead.
    put(buf, center_col, center_row, 'o', (255, 255, 255));
    const ARROWS: [char; 8] = ['→', '↘', '↓', '↙', '←', '↖', '↑', '↗'];
    const OFFSETS: [(i32, i32); 8] =
        [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)];
    // Forward direction is (cos(yaw), sin(yaw)) in (x east, z north); on
    // screen that's (d_col, d_row) = (cos(yaw), -sin(yaw)) since north is up.
    // atan2(d_row, d_col) then equals -yaw exactly. `idx` picks both the
    // glyph and its offset from the same bucket so they can't disagree at
    // exact cardinal headings (a plain per-axis signum() did, at yaw=0 —
    // signum(-0.0) is -1.0, not 0, which shifted the arrow diagonally even
    // though the glyph correctly showed pure east).
    let screen_angle = (-camera.yaw).to_degrees().rem_euclid(360.0);
    let idx = (screen_angle / 45.0).round() as usize % 8;
    let (ax, ay) = OFFSETS[idx];
    put(buf, center_col + ax, center_row + ay, ARROWS[idx], (255, 220, 120));
}

/// Place `text` centred on `world_pos`'s projected screen position, subject
/// to the same in-front/in-FOV/not-occluded rules as `draw_point`. Used for
/// street and building name labels.
#[allow(clippy::too_many_arguments)]
fn draw_label(
    buf: &mut Buffer,
    area: Rect,
    cam: &Camera,
    origin: Vec3,
    world_pos: Vec3,
    buildings: &[&Building],
    text: &str,
    color: (u8, u8, u8),
) {
    let Some((ndc_x, ndc_y)) = cam.project_point(world_pos) else {
        return;
    };
    let dist = (world_pos - origin).mag();
    let dir = (world_pos - origin) / dist;
    for b in buildings {
        if let Some(t) = ray_aabb(origin, dir, b.min, b.max) {
            if t < dist - 0.5 {
                return;
            }
        }
    }

    let w = area.width as f64;
    let h = area.height as f64;
    let cx = ((ndc_x + 1.0) * 0.5 * w) as i64;
    let cy = ((1.0 - (ndc_y + 1.0) * 0.5) * h) as i64;
    if cy < 0 || cy >= area.height as i64 {
        return;
    }
    let start_x = (cx - text.chars().count() as i64 / 2).max(0);
    if start_x >= area.width as i64 {
        return;
    }
    let screen_x = area.x + start_x as u16;
    let screen_y = area.y + cy as u16;
    buf.set_string(
        screen_x,
        screen_y,
        text,
        Style::default().fg(Color::Rgb(color.0, color.1, color.2)),
    );
}

/// Place a single-cell coloured sprite at `world_pos`'s projected screen
/// position, if it's in front of the camera, inside the FOV, and not
/// occluded by anything nearer in `buildings`. Used for traffic-signal lamps
/// and street lamps — point lights rather than raycast surfaces, so they're
/// drawn as a small pass over the already-rendered frame instead of being
/// part of `cast`.
#[allow(clippy::too_many_arguments)]
fn draw_point(
    buf: &mut Buffer,
    area: Rect,
    cam: &Camera,
    origin: Vec3,
    world_pos: Vec3,
    buildings: &[&Building],
    color: (u8, u8, u8),
    glyph: char,
) {
    let Some((ndc_x, ndc_y)) = cam.project_point(world_pos) else {
        return;
    };
    let dist = (world_pos - origin).mag();
    let dir = (world_pos - origin) / dist;
    for b in buildings {
        if let Some(t) = ray_aabb(origin, dir, b.min, b.max) {
            if t < dist - 0.5 {
                return; // something nearer blocks the line of sight
            }
        }
    }

    let w = area.width as f64;
    let h = area.height as f64;
    let cx = ((ndc_x + 1.0) * 0.5 * w) as i64;
    let cy = ((1.0 - (ndc_y + 1.0) * 0.5) * h) as i64;
    if cx < 0 || cy < 0 || cx >= area.width as i64 || cy >= area.height as i64 {
        return;
    }
    let screen_x = area.x + cx as u16;
    let screen_y = area.y + cy as u16;
    if let Some(cell) = buf.cell_mut(Position { x: screen_x, y: screen_y }) {
        cell.set_char(glyph);
        cell.set_fg(Color::Rgb(color.0, color.1, color.2));
    }
}
