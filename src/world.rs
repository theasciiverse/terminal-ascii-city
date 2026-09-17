use crate::math::Vec3;

/// Axis-aligned building block. Placeholder geometry only — this is the stand-in
/// for real OSM building footprints (see CLAUDE.md "Open questions"), just enough
/// box geometry to prove the raycast-to-ASCII-ramp render pass end to end before
/// wiring up Overpass.
pub struct Building {
    pub min: Vec3,
    pub max: Vec3,
    pub color: (u8, u8, u8),
}

pub struct World {
    pub buildings: Vec<Building>,
    pub block_size: f64,
    pub street_width: f64,
    seed: u64,
    /// Block coordinates the current `buildings` list was generated around —
    /// used to skip regenerating when the camera hasn't left that block yet.
    centered_on: (i64, i64),
}

/// Cheap deterministic integer hash (splitmix64-style finalizer) — good enough
/// for "pick a building height from its block coordinates", not a general RNG.
fn hash2(seed: u64, x: i64, z: i64) -> u64 {
    let mut h = seed
        ^ (x as u64).wrapping_mul(0x9E3779B97F4A7C15)
        ^ (z as u64).wrapping_mul(0xC2B2AE3D27D4EB4F);
    h ^= h >> 33;
    h = h.wrapping_mul(0xFF51AFD7ED558CCD);
    h ^= h >> 33;
    h = h.wrapping_mul(0xC4CEB9FE1A85EC53);
    h ^= h >> 33;
    h
}

/// How many blocks out to generate around the camera each time it crosses
/// into a new block. Must cover the renderer's MAX_DIST (120 units / 20 per
/// block = 6 blocks) with margin so nothing pops in at the view horizon.
const GEN_RADIUS_BLOCKS: i64 = 8;

impl World {
    /// An "infinite" deterministic city: no fixed extent, blocks are hashed
    /// from their absolute coordinates so revisiting the same block always
    /// reproduces the same building, however far from the origin it is.
    /// Placeholder generation only — see CLAUDE.md "Open questions" for the
    /// real-OSM-data replacement plan.
    pub fn new(seed: u64) -> Self {
        let mut world = World {
            buildings: Vec::new(),
            block_size: 20.0,
            street_width: 6.0,
            seed,
            centered_on: (i64::MIN, i64::MIN), // force the first regenerate to run
        };
        world.regenerate_near(Vec3::new(0.0, 0.0, 0.0));
        world
    }

    /// Regenerate `buildings` for the `GEN_RADIUS_BLOCKS` neighbourhood around
    /// whichever block `pos` falls in. Cheap no-op if the camera is still in
    /// the block the last regeneration was centered on. Always keeps the
    /// camera's current block open ground, so walking never traps the camera
    /// inside a wall — a placeholder stand-in for real collision detection
    /// against building footprints.
    pub fn regenerate_near(&mut self, pos: Vec3) {
        let cbx = (pos.x / self.block_size).round() as i64;
        let cbz = (pos.z / self.block_size).round() as i64;
        if (cbx, cbz) == self.centered_on {
            return;
        }
        self.centered_on = (cbx, cbz);

        let footprint = self.block_size - self.street_width;
        let half = footprint * 0.5;

        self.buildings.clear();
        for dx in -GEN_RADIUS_BLOCKS..=GEN_RADIUS_BLOCKS {
            for dz in -GEN_RADIUS_BLOCKS..=GEN_RADIUS_BLOCKS {
                let bx = cbx + dx;
                let bz = cbz + dz;
                if bx == cbx && bz == cbz {
                    continue;
                }
                let h = hash2(self.seed, bx, bz);
                // Leave roughly one block in six as open ground (park/plaza).
                if h % 6 == 0 {
                    continue;
                }
                let height = 4.0 + (h % 40) as f64;
                let (r, g, b) = palette(h);

                let cx = bx as f64 * self.block_size;
                let cz = bz as f64 * self.block_size;
                self.buildings.push(Building {
                    min: Vec3::new(cx - half, 0.0, cz - half),
                    max: Vec3::new(cx + half, height, cz + half),
                    color: (r, g, b),
                });
            }
        }
    }
}

fn palette(h: u64) -> (u8, u8, u8) {
    // A handful of plausible facade tones rather than one flat colour per city.
    const TONES: &[(u8, u8, u8)] = &[
        (180, 170, 150), // sandstone
        (140, 150, 160), // glass/steel
        (160, 100, 80),  // brick
        (120, 120, 130), // concrete
        (170, 160, 190), // dusk glass
    ];
    TONES[(h as usize) % TONES.len()]
}

/// Ray vs. axis-aligned box (slab method). Returns the near-hit distance if
/// the ray starts outside the box and hits it in front of the origin.
pub fn ray_aabb(origin: Vec3, dir: Vec3, min: Vec3, max: Vec3) -> Option<f64> {
    let mut t_min = f64::NEG_INFINITY;
    let mut t_max = f64::INFINITY;

    for axis in 0..3 {
        let (o, d, lo, hi) = match axis {
            0 => (origin.x, dir.x, min.x, max.x),
            1 => (origin.y, dir.y, min.y, max.y),
            _ => (origin.z, dir.z, min.z, max.z),
        };
        if d.abs() < 1e-12 {
            if o < lo || o > hi {
                return None;
            }
            continue;
        }
        let inv_d = 1.0 / d;
        let mut t1 = (lo - o) * inv_d;
        let mut t2 = (hi - o) * inv_d;
        if t1 > t2 {
            std::mem::swap(&mut t1, &mut t2);
        }
        t_min = t_min.max(t1);
        t_max = t_max.min(t2);
        if t_min > t_max {
            return None;
        }
    }

    if t_max < 0.001 {
        return None;
    }
    Some(if t_min > 0.001 { t_min } else { t_max })
}

/// Outward normal at `hit` on the box, used for Lambert shading. Picks the
/// axis the hit point sits closest to a face on.
pub fn aabb_normal(hit: Vec3, min: Vec3, max: Vec3) -> Vec3 {
    const EPS: f64 = 1e-3;
    if (hit.x - min.x).abs() < EPS {
        Vec3::new(-1.0, 0.0, 0.0)
    } else if (hit.x - max.x).abs() < EPS {
        Vec3::new(1.0, 0.0, 0.0)
    } else if (hit.z - min.z).abs() < EPS {
        Vec3::new(0.0, 0.0, -1.0)
    } else if (hit.z - max.z).abs() < EPS {
        Vec3::new(0.0, 0.0, 1.0)
    } else if hit.y >= max.y - EPS {
        Vec3::new(0.0, 1.0, 0.0)
    } else {
        Vec3::new(0.0, -1.0, 0.0)
    }
}
