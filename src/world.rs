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

impl World {
    /// Generate a small deterministic grid of city blocks around the origin.
    /// `radius_blocks` blocks in each direction from (0,0).
    pub fn generate(seed: u64, radius_blocks: i64) -> Self {
        let block_size = 20.0;
        let street_width = 6.0;
        let footprint = block_size - street_width;

        let mut buildings = Vec::new();
        for bx in -radius_blocks..=radius_blocks {
            for bz in -radius_blocks..=radius_blocks {
                // The spawn block always stays open ground — the camera starts
                // at the world origin and must not spawn embedded in a wall.
                if bx == 0 && bz == 0 {
                    continue;
                }
                let h = hash2(seed, bx, bz);
                // Leave roughly one block in six as open ground (park/plaza).
                if h % 6 == 0 {
                    continue;
                }
                let height = 4.0 + (h % 40) as f64;
                let (r, g, b) = palette(h);

                let cx = bx as f64 * block_size;
                let cz = bz as f64 * block_size;
                let half = footprint * 0.5;
                buildings.push(Building {
                    min: Vec3::new(cx - half, 0.0, cz - half),
                    max: Vec3::new(cx + half, height, cz + half),
                    color: (r, g, b),
                });
            }
        }

        World {
            buildings,
            block_size,
            street_width,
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
