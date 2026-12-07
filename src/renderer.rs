//! The first-person view. Every frame is ray traced into a picture at the
//! blitter's sub-cell resolution on every core, then turned into cells
//! (`blit`). As in Calm, it draws in passes: while the camera moves, one
//! sample a pixel at whatever resolution keeps the frame rate up; once it
//! stops, the full resolution, then more samples jittered over each pixel
//! (Martin Roberts' R2 sequence) added in until the picture settles.

use std::collections::HashSet;
use std::sync::Mutex;

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style};

use crate::blit::{self, Blitter};
use crate::camera::Camera;
use crate::math::Vec3;
use crate::shade::{self, Light, Rgb};
use crate::signals;
use crate::trace;
use crate::world::World;

/// How much taller a terminal cell is than wide.
pub const CELL_ASPECT: f64 = 2.0;
/// Samples a still picture settles into.
const MAX_SAMPLES: u32 = 8;
/// Frame time to aim for while moving, in milliseconds.
const TARGET_MS: f64 = 30.0;

#[derive(Clone, Copy, PartialEq)]
struct Key {
    pos: [u64; 3],
    yaw: u64,
    pitch: u64,
    pw: usize,
    ph: usize,
    generation: u64,
    minute: i64,
    blitter: Blitter,
}

pub struct Renderer {
    pub blitter: Blitter,
    accum: Vec<Rgb>,
    depth: Vec<f32>,
    samples: u32,
    key: Option<Key>,
    /// Resolution divisor for moving frames (1 = full).
    div: usize,
    /// Divisor the accumulated picture was drawn at.
    acc_div: usize,
    pub last_ms: f64,
    pub threads: usize,
}

pub struct Overlay<'a> {
    pub labels: bool,
    pub minimap: bool,
    pub now_secs: f64,
    pub light: &'a Light,
}

impl Renderer {
    pub fn new(blitter: Blitter) -> Self {
        Renderer {
            blitter,
            accum: Vec::new(),
            depth: Vec::new(),
            samples: 0,
            key: None,
            div: 1,
            acc_div: 1,
            last_ms: 0.0,
            threads: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4),
        }
    }

    /// True while the picture is still settling, so the caller keeps
    /// drawing even when nothing moves.
    pub fn settling(&self) -> bool {
        self.samples < MAX_SAMPLES || self.acc_div != 1
    }

    pub fn samples(&self) -> u32 {
        self.samples
    }

    pub fn reset(&mut self) {
        self.key = None;
    }

    pub fn draw(&mut self, buf: &mut Buffer, area: Rect, camera: &Camera, world: &World, ov: &Overlay) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let start = std::time::Instant::now();
        let (bw, bh) = self.blitter.geometry();
        let pw = area.width as usize * bw;
        let ph = area.height as usize * bh;
        let mut cam = Camera { ..*camera };
        cam.set_aspect(area.width as f64 / (area.height as f64 * CELL_ASPECT));

        let key = Key {
            pos: [cam.pos.x.to_bits(), cam.pos.y.to_bits(), cam.pos.z.to_bits()],
            yaw: cam.yaw.to_bits(),
            pitch: cam.pitch.to_bits(),
            pw,
            ph,
            generation: world.generation,
            minute: (ov.now_secs / 60.0).floor() as i64,
            blitter: self.blitter,
        };
        let moved = self.key != Some(key);
        let only_camera = self.key.is_some_and(|k| k.pw == pw && k.ph == ph && k.blitter == key.blitter && k.generation == key.generation);
        self.key = Some(key);

        if moved {
            // A moving frame: one sample, at a resolution that keeps up.
            if !only_camera {
                self.div = 1;
            }
            let div = self.div;
            let (rw, rh) = (pw.div_ceil(div), ph.div_ceil(div));
            let (img, depth) = self.render_pass(&cam, world, ov.light, rw, rh, None);
            self.accum = vec![[0.0; 3]; pw * ph];
            self.depth = vec![f32::INFINITY; pw * ph];
            for y in 0..ph {
                for x in 0..pw {
                    let s = (y / div) * rw + x / div;
                    self.accum[y * pw + x] = img[s];
                    self.depth[y * pw + x] = depth[s];
                }
            }
            self.samples = 1;
            self.acc_div = div;
        } else if self.acc_div != 1 {
            // Stopped: the full resolution at once.
            let (img, depth) = self.render_pass(&cam, world, ov.light, pw, ph, None);
            self.accum = img;
            self.depth = depth;
            self.samples = 1;
            self.acc_div = 1;
        } else if self.samples < MAX_SAMPLES {
            let k = self.samples as f64;
            let jx = (0.5 + 0.754_877_666_2 * k).fract() - 0.5;
            let jy = (0.5 + 0.569_840_291_0 * k).fract() - 0.5;
            let (img, _) = self.render_pass(&cam, world, ov.light, pw, ph, Some((jx, jy)));
            for (a, c) in self.accum.iter_mut().zip(img.iter()) {
                a[0] += c[0];
                a[1] += c[1];
                a[2] += c[2];
            }
            self.samples += 1;
        }

        // Resolve, add the lights, tone map, blit.
        let inv = 1.0 / self.samples.max(1) as f32;
        let mut lin: Vec<Rgb> = self.accum.iter().map(|c| [c[0] * inv, c[1] * inv, c[2] * inv]).collect();
        let mut depth = self.depth.clone();
        let car_lights = draw_cars(&mut lin, &mut depth, pw, ph, &cam, world, ov.light);
        draw_lights(&mut lin, &depth, pw, ph, &cam, world, ov, &car_lights);
        let exposure = ov.light.exposure;
        let img: Vec<[u8; 3]> = lin.iter().map(|&c| shade::tonemap(c, exposure)).collect();
        let sky: Option<Vec<bool>> = (self.blitter == Blitter::Ascii).then(|| depth.iter().map(|d| d.is_infinite()).collect());
        blit::blit(&img, pw, ph, self.blitter, sky.as_deref(), buf, area);

        if ov.labels {
            draw_labels(buf, area, &cam, world);
        }
        if ov.minimap {
            draw_minimap(buf, area, &cam, world, ov.now_secs);
        }

        let ms = start.elapsed().as_secs_f64() * 1000.0;
        if moved {
            if ms > TARGET_MS && self.div < 4 {
                self.div += 1;
            } else if ms < TARGET_MS * 0.35 && self.div > 1 {
                self.div -= 1;
            }
        }
        self.last_ms = ms;
    }

    /// Trace a `w` x `h` picture on every core; returns colour and depth.
    fn render_pass(&self, cam: &Camera, world: &World, light: &Light, w: usize, h: usize, jitter: Option<(f64, f64)>) -> (Vec<Rgb>, Vec<f32>) {
        let mut img = vec![[0f32; 3]; w * h];
        let mut depth = vec![f32::INFINITY; w * h];
        let rows_per_job = 2;
        let jobs: Vec<(usize, &mut [Rgb], &mut [f32])> = img
            .chunks_mut(w * rows_per_job)
            .zip(depth.chunks_mut(w * rows_per_job))
            .enumerate()
            .map(|(i, (a, b))| (i * rows_per_job, a, b))
            .collect();
        let queue = Mutex::new(jobs);
        let (jx, jy) = jitter.unwrap_or((0.0, 0.0));
        let pix = 2.0 / (h as f64 * cam.fov_scale);
        std::thread::scope(|s| {
            for _ in 0..self.threads {
                s.spawn(|| loop {
                    let job = queue.lock().unwrap().pop();
                    let Some((y0, cols, deps)) = job else { break };
                    let rows = cols.len() / w;
                    for r in 0..rows {
                        let y = y0 + r;
                        let ndc_y = 1.0 - ((y as f64 + 0.5 + jy) / h as f64) * 2.0;
                        for x in 0..w {
                            let ndc_x = ((x as f64 + 0.5 + jx) / w as f64) * 2.0 - 1.0;
                            let d = cam.ray_dir(ndc_x, ndc_y);
                            let smp = shade::shade_ray(world, light, cam.pos, d, pix);
                            cols[r * w + x] = smp.color;
                            deps[r * w + x] = smp.depth * d.dot(cam.view) as f32;
                        }
                    }
                });
            }
        });
        (img, depth)
    }
}

/// Street lamps and traffic signals: poles and glowing heads drawn into
/// the linear picture, hidden where the traced scene is nearer.
fn draw_lights(img: &mut [Rgb], depth: &[f32], pw: usize, ph: usize, cam: &Camera, world: &World, ov: &Overlay, extra: &[(Vec3, Rgb, f64)]) {
    let light = ov.light;
    let focal = ph as f64 * 0.5 * cam.fov_scale;
    let to_px = |ndc_x: f64, ndc_y: f64| ((ndc_x + 1.0) * 0.5 * pw as f64, (1.0 - ndc_y) * 0.5 * ph as f64);

    let pole = |img: &mut [Rgb], base: Vec3, top: Vec3, width_m: f64, col: Rgb| {
        // Clip to a near plane first: an end just in front of the eye
        // projects far off the screen and smears a line across it.
        const NEAR: f64 = 0.3;
        let (za, zb) = ((base - cam.pos).dot(cam.view), (top - cam.pos).dot(cam.view));
        if za < NEAR && zb < NEAR {
            return;
        }
        let (mut base, mut top) = (base, top);
        if za < NEAR {
            base = base + (top - base) * ((NEAR - za) / (zb - za));
        } else if zb < NEAR {
            top = top + (base - top) * ((NEAR - zb) / (za - zb));
        }
        let (Some(a), Some(b)) = (cam.project(base), cam.project(top)) else { return };
        let (ax, ay) = to_px(a.0, a.1);
        let (bx, by) = to_px(b.0, b.1);
        let z = a.2.min(b.2);
        let half = (width_m * focal / z * 0.5).max(0.5);
        let steps = ((ay - by).abs().max((ax - bx).abs()).ceil() as usize).clamp(1, 2000);
        for s in 0..=steps {
            let t = s as f64 / steps as f64;
            let x = ax + (bx - ax) * t;
            let y = ay + (by - ay) * t;
            let zz = a.2 + (b.2 - a.2) * t;
            let x0 = (x - half).round() as i64;
            let x1 = (x + half).round() as i64 - 1;
            for xi in x0..=x1.max(x0) {
                let yi = y as i64;
                if xi < 0 || yi < 0 || xi as usize >= pw || yi as usize >= ph {
                    continue;
                }
                let k = yi as usize * pw + xi as usize;
                if (zz as f32) < depth[k] - 0.2 {
                    img[k] = col;
                }
            }
        }
    };

    let lamp = |img: &mut [Rgb], p: Vec3, radius_m: f64, col: Rgb, glow: f32| {
        let Some((nx, ny, z)) = cam.project(p) else { return };
        let (cx, cy) = to_px(nx, ny);
        let r = (radius_m * focal / z).max(0.55);
        let gr = if glow > 0.0 { r * 2.0 + 1.5 } else { r };
        let x0 = (cx - gr).floor() as i64;
        let x1 = (cx + gr).ceil() as i64;
        let y0 = (cy - gr).floor() as i64;
        let y1 = (cy + gr).ceil() as i64;
        for yi in y0..=y1 {
            for xi in x0..=x1 {
                if xi < 0 || yi < 0 || xi as usize >= pw || yi as usize >= ph {
                    continue;
                }
                let k = yi as usize * pw + xi as usize;
                if z as f32 > depth[k] + 0.3 {
                    continue;
                }
                let dx = xi as f64 + 0.5 - cx;
                let dy = yi as f64 + 0.5 - cy;
                let dd = (dx * dx + dy * dy).sqrt();
                if dd <= r {
                    img[k] = col;
                } else if glow > 0.0 && dd < gr {
                    let f = (1.0 - (dd - r) / (gr - r)) as f32;
                    let f = f * f * glow;
                    img[k] = [img[k][0] + col[0] * f * 0.25, img[k][1] + col[1] * f * 0.25, img[k][2] + col[2] * f * 0.25];
                }
            }
        }
    };

    let range = 260.0;
    let night = light.night;
    for &(p, c, r) in extra {
        lamp(img, p, r, c, night * 0.6);
    }
    let pole_col: Rgb = [0.045, 0.047, 0.05];
    let head: Rgb = if night > 0.2 { [6.0, 4.4, 2.6] } else { [0.5, 0.48, 0.42] };
    for l in &world.lamps {
        let p = Vec3::new(l.x, 0.0, l.z);
        if (p - cam.pos).mag() > range {
            continue;
        }
        pole(img, p, Vec3::new(l.x, 6.0, l.z), 0.14, pole_col);
        lamp(img, Vec3::new(l.x, 6.0, l.z), 0.22, head, night);
    }
    for jn in &world.road_graph.signal_junctions {
        let base = Vec3::new(jn.x, 0.0, jn.z);
        if (base - cam.pos).mag() > range {
            continue;
        }
        for a in &jn.approaches {
            let x = jn.x + a.dx * 6.0 - a.dz * 4.0;
            let z = jn.z + a.dz * 6.0 + a.dx * 4.0;
            let phase = signals::signal_state(ov.now_secs, a.group, jn.offset);
            let c = phase.color();
            let col = [c.0 as f32 / 255.0 * 5.0, c.1 as f32 / 255.0 * 5.0, c.2 as f32 / 255.0 * 5.0];
            pole(img, Vec3::new(x, 0.0, z), Vec3::new(x, 4.6, z), 0.16, pole_col);
            lamp(img, Vec3::new(x, 4.8, z), 0.17, col, night);
        }
    }
}

/// Fill a triangle into the picture, depth tested against (and writing)
/// `depth`, which holds distance along the view axis.
fn fill_tri(img: &mut [Rgb], depth: &mut [f32], pw: usize, ph: usize, cam: &Camera, v: [Vec3; 3], col: Rgb) {
    let mut s = [(0.0f64, 0.0f64, 0.0f64); 3];
    for i in 0..3 {
        let Some((nx, ny, z)) = cam.project(v[i]) else { return };
        s[i] = ((nx + 1.0) * 0.5 * pw as f64, (1.0 - ny) * 0.5 * ph as f64, 1.0 / z);
    }
    let area = (s[1].0 - s[0].0) * (s[2].1 - s[0].1) - (s[2].0 - s[0].0) * (s[1].1 - s[0].1);
    if area.abs() < 1e-9 {
        return;
    }
    let x0 = s.iter().map(|p| p.0).fold(f64::INFINITY, f64::min).floor().max(0.0) as usize;
    let x1 = (s.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max).ceil() as i64).min(pw as i64 - 1);
    let y0 = s.iter().map(|p| p.1).fold(f64::INFINITY, f64::min).floor().max(0.0) as usize;
    let y1 = (s.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max).ceil() as i64).min(ph as i64 - 1);
    if x1 < 0 || y1 < 0 || x1 as usize - x0.min(x1 as usize) > pw || (x1 as usize) < x0 || (y1 as usize) < y0 {
        return;
    }
    for y in y0..=y1 as usize {
        let py = y as f64 + 0.5;
        for x in x0..=x1 as usize {
            let px = x as f64 + 0.5;
            let w0 = ((s[1].0 - px) * (s[2].1 - py) - (s[2].0 - px) * (s[1].1 - py)) / area;
            let w1 = ((s[2].0 - px) * (s[0].1 - py) - (s[0].0 - px) * (s[2].1 - py)) / area;
            let w2 = 1.0 - w0 - w1;
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                continue;
            }
            let z = 1.0 / (w0 * s[0].2 + w1 * s[1].2 + w2 * s[2].2);
            let k = y * pw + x;
            if (z as f32) < depth[k] - 0.02 {
                depth[k] = z as f32;
                img[k] = col;
            }
        }
    }
}

/// The cars: a body and a cabin each, flat shaded by the sun and sky,
/// with their lamps returned for the light pass.
fn draw_cars(img: &mut [Rgb], depth: &mut [f32], pw: usize, ph: usize, cam: &Camera, world: &World, light: &Light) -> Vec<(Vec3, Rgb, f64)> {
    let mut lights = Vec::new();
    let Some(t) = &world.traffic else { return lights };
    for c in &t.cars {
        let (p, h) = t.pose(c);
        let to = p - cam.pos;
        if to.mag() > 220.0 || to.dot(cam.view) < -6.0 {
            continue;
        }
        let r = Vec3::new(h.z, 0.0, -h.x);
        let up = Vec3::new(0.0, 1.0, 0.0);
        let paint = shade::srgb_to_linear(c.color);
        let glass: Rgb = [0.02, 0.025, 0.03];
        let truck = c.length > 6.0;
        let mut boxes = vec![(0.0, c.length * 0.5, 0.9, 0.25, if truck { 2.9 } else { 0.95 }, paint)];
        if !truck {
            boxes.push((-0.25, c.length * 0.27, 0.78, 0.95, 1.45, glass));
        }
        for (off, hl, hw, y0, y1, col) in boxes {
            let ctr = p + h * off;
            let corner = |a: f64, b: f64, y: f64| ctr + h * a + r * b + up * y;
            let faces: [([Vec3; 4], Vec3); 5] = [
                ([corner(hl, -hw, y0), corner(hl, hw, y0), corner(hl, hw, y1), corner(hl, -hw, y1)], h),
                ([corner(-hl, hw, y0), corner(-hl, -hw, y0), corner(-hl, -hw, y1), corner(-hl, hw, y1)], h * -1.0),
                ([corner(-hl, hw, y0), corner(hl, hw, y0), corner(hl, hw, y1), corner(-hl, hw, y1)], r),
                ([corner(hl, -hw, y0), corner(-hl, -hw, y0), corner(-hl, -hw, y1), corner(hl, -hw, y1)], r * -1.0),
                ([corner(-hl, -hw, y1), corner(hl, -hw, y1), corner(hl, hw, y1), corner(-hl, hw, y1)], up),
            ];
            for (q, n) in faces {
                let centre = (q[0] + q[2]) * 0.5;
                if n.dot(centre - cam.pos) >= 0.0 {
                    continue;
                }
                let sun = (n.dot(light.sun).max(0.0) * if light.sun.y > 0.0 { 1.0 } else { 0.0 }) as f32;
                let amb = light.ambient(n);
                let lit = [
                    col[0] * (light.sun_col[0] * sun + amb[0]),
                    col[1] * (light.sun_col[1] * sun + amb[1]),
                    col[2] * (light.sun_col[2] * sun + amb[2]),
                ];
                fill_tri(img, depth, pw, ph, cam, [q[0], q[1], q[2]], lit);
                fill_tri(img, depth, pw, ph, cam, [q[0], q[2], q[3]], lit);
            }
        }
        if light.night > 0.2 {
            let front = p + h * (c.length * 0.5 + 0.05);
            let back = p - h * (c.length * 0.5 + 0.05);
            for side in [-0.65, 0.65] {
                lights.push((front + r * side + up * 0.6, [6.0, 5.6, 4.6], 0.12));
                lights.push((back + r * side + up * 0.7, [4.0, 0.25, 0.15], 0.1));
            }
        }
    }
    lights
}

/// Street and building names, placed at their 3D positions, hidden behind
/// buildings.
fn draw_labels(buf: &mut Buffer, area: Rect, cam: &Camera, world: &World) {
    const LABEL_MAX_DIST: f64 = 60.0;
    let style = Style::default().fg(Color::Rgb(240, 236, 210)).bg(Color::Rgb(20, 22, 30));
    let mut place = |pos: Vec3, text: &str| {
        let Some((nx, ny)) = cam.project_point(pos) else { return };
        let dist = (pos - cam.pos).mag();
        if trace::occluded(world, cam.pos, (pos - cam.pos) / dist, dist - 0.5) {
            return;
        }
        let cx = ((nx + 1.0) * 0.5 * area.width as f64) as i64;
        let cy = ((1.0 - ny) * 0.5 * area.height as f64) as i64;
        if cy < 0 || cy >= area.height as i64 {
            return;
        }
        let sx = (cx - text.chars().count() as i64 / 2).max(0);
        if sx >= area.width as i64 {
            return;
        }
        buf.set_string(area.x + sx as u16, area.y + cy as u16, text, style);
    };
    let mut seen: HashSet<&str> = HashSet::new();
    for road in world.roads_within(cam.pos, LABEL_MAX_DIST) {
        let Some(name) = &road.name else { continue };
        if seen.contains(name.as_str()) {
            continue;
        }
        let mut best: Option<(f64, (f64, f64))> = None;
        for s in road.pts.windows(2) {
            let p = crate::world::closest_point_on_segment(cam.pos.x, cam.pos.z, s[0].0, s[0].1, s[1].0, s[1].1);
            let d = (p.0 - cam.pos.x).powi(2) + (p.1 - cam.pos.z).powi(2);
            if best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, p));
            }
        }
        let Some((_, (x, z))) = best else { continue };
        let pos = Vec3::new(x, 1.0, z);
        if (pos - cam.pos).mag() > LABEL_MAX_DIST {
            continue;
        }
        seen.insert(name.as_str());
        place(pos, name);
    }
    for b in world.buildings_within(cam.pos, LABEL_MAX_DIST * 2.0) {
        let Some(name) = &b.name else { continue };
        let (cx, cz) = b.centre();
        // Just above the roof's edge nearest the camera would be ideal;
        // the middle of the facade height reads well enough.
        place(Vec3::new(cx, (b.max.y * 0.5).min(12.0), cz), name);
    }
}

/// A small north-up radar in the bottom-right corner.
fn draw_minimap(buf: &mut Buffer, area: Rect, camera: &Camera, world: &World, now_secs: f64) {
    const RADIUS_CELLS: f64 = 8.0;
    const RADIUS_METERS: f64 = 70.0;
    const ROW_ASPECT: f64 = 0.55;

    let diameter_cols = (RADIUS_CELLS * 2.0) as i32 + 1;
    let diameter_rows = (RADIUS_CELLS * 2.0 * ROW_ASPECT) as i32 + 1;
    const MARGIN: i32 = 2;
    const STATUS_BAR_ROWS: i32 = 1;
    let origin_col = area.width as i32 - diameter_cols - MARGIN;
    let origin_row = area.height as i32 - diameter_rows - MARGIN - STATUS_BAR_ROWS;
    if origin_col < 0 || origin_row < 0 {
        return;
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
    let world_to_cell = |wx: f64, wz: f64| -> (i32, i32) {
        let dx = wx - camera.pos.x;
        let dz = wz - camera.pos.z;
        (center_col + (dx / RADIUS_METERS * RADIUS_CELLS).round() as i32, center_row - (dz / RADIUS_METERS * RADIUS_CELLS * ROW_ASPECT).round() as i32)
    };

    for row in origin_row..origin_row + diameter_rows {
        for col in origin_col..origin_col + diameter_cols {
            if !in_circle(col, row) {
                continue;
            }
            let wx = camera.pos.x + (col - center_col) as f64 / RADIUS_CELLS * RADIUS_METERS;
            let wz = camera.pos.z - (row - center_row) as f64 / (RADIUS_CELLS * ROW_ASPECT) * RADIUS_METERS;
            if world.point_in_building(wx, wz, 0.0) {
                put(buf, col, row, '#', (120, 115, 105));
            } else if let Some(g) = world.green_area_at(wx, wz) {
                let color = match g.kind {
                    crate::world::GreenKind::Park => (60, 110, 55),
                    crate::world::GreenKind::Forest => (35, 75, 40),
                    crate::world::GreenKind::Water => (45, 95, 150),
                };
                put(buf, col, row, ':', color);
            } else {
                put(buf, col, row, '.', (40, 42, 46));
            }
        }
    }
    for road in world.roads_within(camera.pos, RADIUS_METERS) {
        let color = if road.drivable { (110, 110, 118) } else { (85, 80, 66) };
        for s in road.pts.windows(2) {
            let steps = 12;
            for k in 0..=steps {
                let t = k as f64 / steps as f64;
                let (col, row) = world_to_cell(s[0].0 + (s[1].0 - s[0].0) * t, s[0].1 + (s[1].1 - s[0].1) * t);
                if in_circle(col, row) {
                    put(buf, col, row, '.', color);
                }
            }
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
    put(buf, center_col, center_row, 'o', (255, 255, 255));
    const ARROWS: [char; 8] = ['→', '↘', '↓', '↙', '←', '↖', '↑', '↗'];
    const OFFSETS: [(i32, i32); 8] = [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)];
    // Forward is (cos yaw, sin yaw) in (east, north); on screen north is
    // up, so the screen angle is -yaw.
    let screen_angle = (-camera.yaw).to_degrees().rem_euclid(360.0);
    let idx = (screen_angle / 45.0).round() as usize % 8;
    let (ax, ay) = OFFSETS[idx];
    put(buf, center_col + ax, center_row + ay, ARROWS[idx], (255, 220, 120));
}
