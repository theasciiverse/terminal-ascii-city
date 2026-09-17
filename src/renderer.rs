use ratatui::layout::{Position, Rect};
use ratatui::style::Color;
use ratatui::Frame;

use crate::camera::Camera;
use crate::math::Vec3;
use crate::world::{aabb_normal, ray_aabb, Building, World};

/// Brightness-to-glyph luminance ramp, darkest to brightest. Same technique
/// independently confirmed by two other prior-art raycasters (see CLAUDE.md);
/// this is the v1-only render mode, no textures, no colour sampling.
const RAMP: &[char] = &[' ', '.', ':', '-', '=', '+', '*', '#', '%', '@'];

/// Roughly how much wider than tall a monospace terminal cell is. Without this
/// correction the raycast picture is squashed vertically.
const CHAR_ASPECT: f64 = 0.5;

const MAX_DIST: f64 = 120.0;
const FOG_COLOR: (u8, u8, u8) = (20, 22, 28);

fn sun_dir() -> Vec3 {
    Vec3::new(0.4, 0.8, 0.3).normalize()
}

struct Hit {
    dist: f64,
    color: (u8, u8, u8),
    normal: Vec3,
}

fn cast(origin: Vec3, dir: Vec3, buildings: &[&Building], world: &World) -> Option<Hit> {
    let mut best: Option<Hit> = None;

    for b in buildings {
        if let Some(t) = ray_aabb(origin, dir, b.min, b.max) {
            if t < MAX_DIST && best.as_ref().is_none_or(|h| t < h.dist) {
                let hit_pos = origin + dir * t;
                best = Some(Hit {
                    dist: t,
                    color: b.color,
                    normal: aabb_normal(hit_pos, b.min, b.max),
                });
            }
        }
    }

    // Ground plane at y = 0, only relevant looking downward from above it.
    if dir.y < -1e-6 && origin.y > 0.0 {
        let t = -origin.y / dir.y;
        if t > 0.001 && t < MAX_DIST && best.as_ref().is_none_or(|h| t < h.dist) {
            let hit = origin + dir * t;
            let color = ground_color(hit, world);
            best = Some(Hit {
                dist: t,
                color,
                normal: Vec3::new(0.0, 1.0, 0.0),
            });
        }
    }

    best
}

fn ground_color(hit: Vec3, world: &World) -> (u8, u8, u8) {
    if !world.procedural {
        // A real OSM extract has no procedural block grid to derive a
        // street/sidewalk pattern from — real street polygons are Phase 3
        // (see CLAUDE.md's road-graph work). Flat pavement stands in for now.
        return (55, 54, 50);
    }
    let half_street = world.street_width * 0.5;
    let fx = (hit.x.rem_euclid(world.block_size) - world.block_size / 2.0).abs();
    let fz = (hit.z.rem_euclid(world.block_size) - world.block_size / 2.0).abs();
    let on_street = fx < half_street || fz < half_street;
    if on_street {
        (35, 35, 38) // asphalt
    } else {
        (70, 68, 60) // sidewalk / open ground
    }
}

fn sky_color(dir: Vec3) -> (u8, u8, u8) {
    // Simple elevation gradient: pale near the horizon, deeper overhead.
    let t = (dir.y.max(0.0)).powf(0.6);
    let horizon = (150.0, 170.0, 190.0);
    let zenith = (30.0, 50.0, 90.0);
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

pub fn render_scene(frame: &mut Frame, area: Rect, camera: &Camera, world: &World) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let w = area.width as f64;
    let h = area.height as f64;
    let aspect = (w * CHAR_ASPECT) / h;
    let sun = sun_dir();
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

    for cy in 0..area.height {
        for cx in 0..area.width {
            let ndc_x = ((cx as f64 + 0.5) / w) * 2.0 - 1.0;
            let ndc_y = 1.0 - ((cy as f64 + 0.5) / h) * 2.0;
            let dir = cam_local.ray_dir(ndc_x, ndc_y);

            let (color, glyph) = match cast(camera.pos, dir, &candidates, world) {
                Some(hit) => {
                    let diffuse = hit.normal.dot(sun).max(0.0);
                    // Raised from 0.35: at that floor, any face not roughly
                    // facing the fixed sun (most of them, in a real street
                    // grid) read as near-black on screen. 0.55 keeps facing
                    // variation visible while not losing unlit faces entirely.
                    let brightness = 0.55 + diffuse * 0.45;
                    shade(hit.color, brightness, hit.dist)
                }
                None => {
                    let sky = sky_color(dir);
                    shade(sky, 1.0, 0.0)
                }
            };

            let screen_x = area.x + cx;
            let screen_y = area.y + cy;
            if let Some(cell) = buf.cell_mut(Position {
                x: screen_x,
                y: screen_y,
            }) {
                cell.set_char(glyph);
                cell.set_fg(Color::Rgb(color.0, color.1, color.2));
                cell.set_bg(Color::Rgb(FOG_COLOR.0, FOG_COLOR.1, FOG_COLOR.2));
            }
        }
    }
}
