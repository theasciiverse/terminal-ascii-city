use std::collections::HashMap;

use drawille::Canvas;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Color;

use crate::camera::Camera;
use crate::signals;
use crate::world::{GreenKind, World};

/// A full-screen, north-up overview of the *entire* loaded city at once (not
/// just a local radius like the minimap) — toggled with `M`. User request,
/// 2026-09-17: "a switch over to a full map overview a la mapscii... at a
/// high resolution."
///
/// Braille dot resolution (2x4 sub-cell dots per terminal character) for real
/// map detail, matching MapSCII's own technique and reusing the exact
/// `drawille` dependency `terminal-orbit` already proved out for wireframe
/// rendering — this is the moment CLAUDE.md's open item ("add drawille when
/// street/edge wireframe overlays are actually needed") arrives.
///
/// `drawille::Canvas` only tracks on/off dots, no colour, so a parallel
/// per-character-cell colour map is kept alongside it (last write per cell
/// wins — acceptable for an overview, not meant to be pixel-perfect).
pub fn render_map_view(buf: &mut Buffer, area: Rect, camera: &Camera, world: &World, now_secs: f64) {
    if area.width < 4 || area.height < 4 {
        return;
    }
    let w_dots = area.width as u32 * 2;
    let h_dots = area.height as u32 * 4;
    let mut canvas = Canvas::new(w_dots, h_dots);
    let mut colors: HashMap<(u16, u16), (u8, u8, u8)> = HashMap::new();

    // Fit the *whole* loaded extent on screen for a real overview, not just a
    // bigger-radius minimap. The procedural world has no finite extent, so it
    // falls back to a fixed local scale around the camera instead.
    let extent = if world.procedural { None } else { world_extent(world) };
    let (center_x, center_z, metres_per_dot) = match extent {
        Some((min_x, max_x, min_z, max_z)) => {
            let cx = (min_x + max_x) * 0.5;
            let cz = (min_z + max_z) * 0.5;
            let span_x = (max_x - min_x).max(20.0);
            let span_z = (max_z - min_z).max(20.0);
            // Braille dots are square (2 wide x 4 tall dots inside a cell
            // that's ~1 wide x 2 tall) so one scale serves both axes, taking
            // whichever axis needs more zoom-out to fit its full span.
            let mpd = (span_x / (w_dots as f64 * 0.92)).max(span_z / (h_dots as f64 * 0.92));
            (cx, cz, mpd.max(0.05))
        }
        None => (camera.pos.x, camera.pos.z, 0.7),
    };

    let to_dot = |wx: f64, wz: f64| -> (i64, i64) {
        let dx = (wx - center_x) / metres_per_dot;
        let dz = (wz - center_z) / metres_per_dot;
        (
            (w_dots as f64 / 2.0 + dx).round() as i64,
            (h_dots as f64 / 2.0 - dz).round() as i64, // north (+z) is up
        )
    };

    // Green areas first (background layer): filled, every-other-dot so they
    // read as a filled patch without the cost of setting every single dot.
    for g in &world.green_areas {
        let color = match g.kind {
            GreenKind::Park => (60, 110, 55),
            GreenKind::Forest => (35, 75, 40),
            GreenKind::Water => (45, 95, 150),
        };
        let (x0, y0) = to_dot(g.min_x, g.min_z);
        let (x1, y1) = to_dot(g.max_x, g.max_z);
        let (xlo, xhi) = (x0.min(x1), x0.max(x1));
        let (ylo, yhi) = (y0.min(y1), y0.max(y1));
        let mut yy = ylo;
        while yy <= yhi {
            let mut xx = xlo;
            while xx <= xhi {
                set_dot(&mut canvas, &mut colors, w_dots, h_dots, xx, yy, color);
                xx += 2;
            }
            yy += 2;
        }
    }

    // Roads as connected lines along the real polyline, not just points —
    // this and the building outlines below are what makes it read as an
    // actual map rather than a scatter plot.
    for r in &world.roads {
        let color = if r.drivable { (150, 150, 155) } else { (110, 105, 95) };
        for seg in r.pts.windows(2) {
            let (x1, y1) = to_dot(seg[0].0, seg[0].1);
            let (x2, y2) = to_dot(seg[1].0, seg[1].1);
            plot_line(&mut canvas, &mut colors, w_dots, h_dots, x1, y1, x2, y2, color);
        }
    }

    // Buildings as real footprint-bbox outlines, not single dots — matches
    // the same box simplification used everywhere else in this project.
    for b in &world.buildings {
        let (x0, y0) = to_dot(b.min.x, b.min.z);
        let (x1, y1) = to_dot(b.max.x, b.max.z);
        let color = (150, 145, 135);
        plot_line(&mut canvas, &mut colors, w_dots, h_dots, x0, y0, x1, y0, color);
        plot_line(&mut canvas, &mut colors, w_dots, h_dots, x1, y0, x1, y1, color);
        plot_line(&mut canvas, &mut colors, w_dots, h_dots, x1, y1, x0, y1, color);
        plot_line(&mut canvas, &mut colors, w_dots, h_dots, x0, y1, x0, y0, color);
    }

    // Signal junctions, coloured by their real live phase.
    for jn in &world.road_graph.signal_junctions {
        let (x, y) = to_dot(jn.x, jn.z);
        if let Some(a) = jn.approaches.first() {
            let phase = signals::signal_state(now_secs, a.group, jn.offset);
            set_dot(&mut canvas, &mut colors, w_dots, h_dots, x, y, phase.color());
        }
    }

    // Player marker plus a short heading tick, since the map is north-up
    // (not heading-up) — same reasoning as the minimap's own arrow.
    let (px, py) = to_dot(camera.pos.x, camera.pos.z);
    let hx = px + (camera.yaw.cos() * 6.0).round() as i64;
    let hy = py - (camera.yaw.sin() * 6.0).round() as i64;
    plot_line(&mut canvas, &mut colors, w_dots, h_dots, px, py, hx, hy, (255, 220, 120));
    set_dot(&mut canvas, &mut colors, w_dots, h_dots, px, py, (255, 255, 255));

    for (cy, row) in canvas.rows().into_iter().enumerate() {
        if cy as u16 >= area.height {
            break;
        }
        for (cx, ch) in row.chars().enumerate() {
            if cx as u16 >= area.width {
                break;
            }
            if ch == '\u{2800}' {
                continue; // blank braille pattern — nothing set in this cell
            }
            let color = colors.get(&(cx as u16, cy as u16)).copied().unwrap_or((140, 140, 140));
            if let Some(cell) = buf.cell_mut(Position { x: area.x + cx as u16, y: area.y + cy as u16 }) {
                cell.set_char(ch);
                cell.set_fg(Color::Rgb(color.0, color.1, color.2));
                cell.set_bg(Color::Rgb(8, 9, 12));
            }
        }
    }

    if let Some(cell) = buf.cell_mut(Position { x: area.x + area.width / 2, y: area.y }) {
        cell.set_char('N');
        cell.set_fg(Color::Rgb(230, 230, 200));
    }
}

/// Bounding box of everything real in the world (buildings + road points) —
/// `None` for the procedural world, which has no finite extent.
fn world_extent(world: &World) -> Option<(f64, f64, f64, f64)> {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_z = f64::INFINITY;
    let mut max_z = f64::NEG_INFINITY;
    let mut any = false;

    for b in &world.buildings {
        min_x = min_x.min(b.min.x);
        max_x = max_x.max(b.max.x);
        min_z = min_z.min(b.min.z);
        max_z = max_z.max(b.max.z);
        any = true;
    }
    for r in &world.roads {
        for &(x, z) in &r.pts {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_z = min_z.min(z);
            max_z = max_z.max(z);
            any = true;
        }
    }

    any.then_some((min_x, max_x, min_z, max_z))
}

fn set_dot(
    canvas: &mut Canvas,
    colors: &mut HashMap<(u16, u16), (u8, u8, u8)>,
    w_dots: u32,
    h_dots: u32,
    x: i64,
    y: i64,
    color: (u8, u8, u8),
) {
    if x < 0 || y < 0 || x as u32 >= w_dots || y as u32 >= h_dots {
        return;
    }
    let (xu, yu) = (x as u32, y as u32);
    canvas.set(xu, yu);
    colors.insert(((xu / 2) as u16, (yu / 4) as u16), color);
}

/// Simple stepped-interpolation line (not Bresenham, but dense enough at dot
/// resolution) — needed instead of `drawille::Canvas::line` because that
/// doesn't expose which dots it touched, and colour tracking needs exactly
/// that.
#[allow(clippy::too_many_arguments)]
fn plot_line(
    canvas: &mut Canvas,
    colors: &mut HashMap<(u16, u16), (u8, u8, u8)>,
    w_dots: u32,
    h_dots: u32,
    x1: i64,
    y1: i64,
    x2: i64,
    y2: i64,
    color: (u8, u8, u8),
) {
    let steps = ((x2 - x1).abs()).max((y2 - y1).abs()).max(1);
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        let x = x1 as f64 + (x2 - x1) as f64 * t;
        let y = y1 as f64 + (y2 - y1) as f64 * t;
        set_dot(canvas, colors, w_dots, h_dots, x.round() as i64, y.round() as i64, color);
    }
}
