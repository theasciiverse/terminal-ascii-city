use crate::math::Vec3;

/// Minimum clearance to keep between the camera and any building footprint.
/// Not just a "don't clip through walls" check — a zero-radius point check
/// let the camera walk flush against a wall (confirmed at 0.28m during Phase
/// 2 testing, 2026-09-17), which fills the whole FOV with one nearby surface
/// at a near-identical shallow angle and reads on screen as a flat,
/// featureless field. Shared by `App::try_move` and `osm::find_open_spawn` so
/// neither can place the camera closer than the other keeps it.
pub const PLAYER_RADIUS: f64 = 0.5;

/// Axis-aligned building block. Placeholder geometry only — this is the stand-in
/// for real OSM building footprints (see CLAUDE.md "Open questions"), just enough
/// box geometry to prove the raycast-to-ASCII-ramp render pass end to end before
/// wiring up Overpass.
pub struct Building {
    pub min: Vec3,
    pub max: Vec3,
    pub color: (u8, u8, u8),
    /// OSM `name` tag, when the building has one (most don't — only named
    /// buildings like landmarks, businesses, some residential buildings).
    pub name: Option<String>,
}

/// A real OSM way tagged `highway=*`, ground-projected. Used both to paint
/// road/sidewalk surfaces (see `renderer::ground_color`) and to build the
/// `roadgraph::RoadGraph` for signal junctions.
pub struct Road {
    pub pts: Vec<(f64, f64)>,
    pub node_ids: Vec<Option<u64>>,
    pub width: f64,
    /// False for footway/path/pedestrian/cycleway/steps/etc — used both to
    /// keep these out of the vehicle road graph and to pick a sidewalk-like
    /// ground colour instead of asphalt.
    pub drivable: bool,
    pub oneway: i8,
    /// OSM `name` tag — real streets in a surveyed area almost always have
    /// one, unlike buildings.
    pub name: Option<String>,
    /// Raw OSM `highway` tag value (e.g. "primary", "footway") — kept for
    /// per-class colouring on the map overview (`mapview::road_color`),
    /// matching MapSCII's own convention of colouring streets by class.
    pub class: String,
}

/// A street lamp, placed along a road's edge. Not from OSM data (the demo
/// query doesn't fetch street furniture) — spaced procedurally along real
/// road geometry instead, see `osm::place_lamps`.
pub struct StreetLamp {
    pub x: f64,
    pub z: f64,
}

/// What kind of ground cover a `GreenArea` is — drives its ground colour.
/// Added in response to real user feedback (2026-09-17): a sparse suburban
/// area with no vegetation data at all rendered as one huge, featureless
/// pavement expanse, both ugly and genuinely disorienting (nothing to use as
/// a landmark).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GreenKind {
    Park,
    Forest,
    Water,
}

/// A park/forest/water area, real footprint collapsed to its axis-aligned
/// bounding box — same deliberate simplification as `Building` (see
/// `osm::load_city`'s doc comment), not the true polygon shape.
pub struct GreenArea {
    pub min_x: f64,
    pub max_x: f64,
    pub min_z: f64,
    pub max_z: f64,
    pub kind: GreenKind,
}

/// A real OSM `natural=tree` node. Rendered as a simple vertical prop, not
/// real canopy geometry.
pub struct Tree {
    pub x: f64,
    pub z: f64,
}

/// A real OSM `place` node (suburb/town/village/neighbourhood name). Added
/// after user feedback (2026-09-17, showing a real MapSCII screenshot): a
/// place name printed on the map — like MapSCII's own "Häggvik" — is the
/// actual thing that makes a map overview recognizable, not the street
/// pattern alone. Shown at every zoom level in the map overview, unlike
/// street names (which are gated to avoid clutter at whole-city scale).
pub struct PlaceName {
    pub x: f64,
    pub z: f64,
    pub name: String,
    /// Lower = more important (city < town < suburb < neighbourhood < ...) —
    /// not used to filter yet, kept for when zoom-dependent thinning is worth
    /// adding (real MapSCII screenshots the user shared show only major city
    /// names at whole-region zoom, more names appearing as you zoom in).
    #[allow(dead_code)]
    pub rank: u8,
}

/// Same reference location as `osm::DEMO_BBOX`'s centre, duplicated here
/// rather than imported to avoid `world` depending on `osm` (which already
/// depends on `world` for `Building`/`PLAYER_RADIUS`). Used for the
/// procedural world's sun position — it isn't a real place, but "somewhere"
/// is needed for the sun math and there's no reason to invent a second one.
const FALLBACK_LAT: f64 = 40.746;
const FALLBACK_LON: f64 = -73.9825;

pub struct World {
    pub buildings: Vec<Building>,
    pub roads: Vec<Road>,
    pub lamps: Vec<StreetLamp>,
    pub green_areas: Vec<GreenArea>,
    pub trees: Vec<Tree>,
    pub places: Vec<PlaceName>,
    pub road_graph: crate::roadgraph::RoadGraph,
    pub lat0: f64,
    pub lon0: f64,
    pub block_size: f64,
    pub street_width: f64,
    /// True for the infinite hashed placeholder city; false for a fixed real
    /// (or fixed-extent) extract, e.g. a loaded OSM bbox, where there is no
    /// "next block" to hash and the ground has no procedural street pattern.
    pub procedural: bool,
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
            roads: Vec::new(),
            lamps: Vec::new(),
            green_areas: Vec::new(),
            trees: Vec::new(),
            places: Vec::new(),
            road_graph: crate::roadgraph::RoadGraph { nodes: Vec::new(), signal_junctions: Vec::new() },
            lat0: FALLBACK_LAT,
            lon0: FALLBACK_LON,
            block_size: 20.0,
            street_width: 6.0,
            procedural: true,
            seed,
            centered_on: (i64::MIN, i64::MIN), // force the first regenerate to run
        };
        world.regenerate_near(Vec3::new(0.0, 0.0, 0.0));
        world
    }

    /// A fixed, finite world loaded from real data (currently: an OSM extract
    /// collapsed to building bounding boxes, real street geometry, and a
    /// signal-junction graph — see `osm::load_city`). No hashing, no
    /// regeneration: everything is exactly what was fetched.
    #[allow(clippy::too_many_arguments)]
    pub fn from_osm(
        buildings: Vec<Building>,
        roads: Vec<Road>,
        lamps: Vec<StreetLamp>,
        green_areas: Vec<GreenArea>,
        trees: Vec<Tree>,
        places: Vec<PlaceName>,
        road_graph: crate::roadgraph::RoadGraph,
        lat0: f64,
        lon0: f64,
    ) -> Self {
        World {
            buildings,
            roads,
            lamps,
            green_areas,
            trees,
            places,
            road_graph,
            lat0,
            lon0,
            block_size: 20.0,
            street_width: 6.0,
            procedural: false,
            seed: 0,
            centered_on: (0, 0),
        }
    }

    /// The nearest green area (if any) whose bounding box contains (x, z),
    /// for ground colouring — see `renderer::ground_color`.
    pub fn green_area_at(&self, x: f64, z: f64) -> Option<&GreenArea> {
        self.green_areas
            .iter()
            .find(|g| x >= g.min_x && x <= g.max_x && z >= g.min_z && z <= g.max_z)
    }

    /// Every tree within `radius` of `pos` — same broad-phase cull reasoning
    /// as `buildings_within`/`roads_within`.
    pub fn trees_within(&self, pos: Vec3, radius: f64) -> Vec<&Tree> {
        let r2 = radius * radius;
        self.trees
            .iter()
            .filter(|t| {
                let dx = t.x - pos.x;
                let dz = t.z - pos.z;
                dx * dx + dz * dz <= r2
            })
            .collect()
    }

    /// Every road whose bounding box could plausibly be within `radius` of
    /// `pos` — same broad-phase cull reasoning as `buildings_within`.
    pub fn roads_within(&self, pos: Vec3, radius: f64) -> Vec<&Road> {
        let r2 = radius * radius;
        self.roads
            .iter()
            .filter(|r| {
                r.pts.iter().any(|&(x, z)| {
                    let dx = x - pos.x;
                    let dz = z - pos.z;
                    dx * dx + dz * dz <= r2 * 4.0 // generous: a long segment's
                                                    // nearest point may be far
                                                    // from any single vertex
                })
            })
            .collect()
    }

    /// True if (x, z) falls within `radius` of any building's footprint. The
    /// procedural world sidesteps needing this by always keeping the camera's
    /// current block open (see `regenerate_near`); a fixed real-data world has
    /// no such escape hatch, so ordinary walking needs an actual collision
    /// check — confirmed necessary by walking straight into a real Manhattan
    /// building during Phase 2 testing (2026-09-17) and getting trapped in its
    /// AABB, the same failure shape as the original procedural spawn-block bug.
    /// See `PLAYER_RADIUS` for why `radius` isn't just zero.
    pub fn point_in_building(&self, x: f64, z: f64, radius: f64) -> bool {
        self.buildings.iter().any(|b| {
            x >= b.min.x - radius
                && x <= b.max.x + radius
                && z >= b.min.z - radius
                && z <= b.max.z + radius
        })
    }

    /// Every building whose footprint could plausibly be within `radius` of
    /// `pos` — a broad-phase distance cull so the renderer's per-cell raycast
    /// only tests nearby geometry instead of the whole (possibly thousands of
    /// buildings) world every frame. Necessary as soon as `buildings` stops
    /// being a small local neighbourhood, which a real OSM extract isn't.
    pub fn buildings_within(&self, pos: Vec3, radius: f64) -> Vec<&Building> {
        let r2 = radius * radius;
        self.buildings
            .iter()
            .filter(|b| {
                let cx = pos.x.clamp(b.min.x, b.max.x);
                let cz = pos.z.clamp(b.min.z, b.max.z);
                let dx = pos.x - cx;
                let dz = pos.z - cz;
                dx * dx + dz * dz <= r2
            })
            .collect()
    }

    /// Regenerate `buildings` for the `GEN_RADIUS_BLOCKS` neighbourhood around
    /// whichever block `pos` falls in. Cheap no-op if the camera is still in
    /// the block the last regeneration was centered on. Always keeps the
    /// camera's current block open ground, so walking never traps the camera
    /// inside a wall — a placeholder stand-in for real collision detection
    /// against building footprints. No-op entirely for a fixed (non-procedural)
    /// world — there's nothing to hash around.
    pub fn regenerate_near(&mut self, pos: Vec3) {
        if !self.procedural {
            return;
        }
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
                    name: None,
                });
            }
        }
    }
}

fn palette(h: u64) -> (u8, u8, u8) {
    // A handful of plausible facade tones rather than one flat colour per
    // city — richer/more saturated than the original set (2026-09-17 feedback
    // that the whole scene read as too muted), matching `osm.rs::material_color`.
    const TONES: &[(u8, u8, u8)] = &[
        (205, 180, 135), // sandstone
        (110, 155, 220), // glass/steel
        (185, 78, 55),   // brick
        (140, 138, 130), // concrete
        (165, 140, 210), // dusk glass
    ];
    let factor = 0.88 + (h % 1000) as f64 / 1000.0 * 0.24; // 0.88 .. 1.12
    let (r, g, b) = TONES[(h as usize) % TONES.len()];
    (
        (r as f64 * factor).min(255.0) as u8,
        (g as f64 * factor).min(255.0) as u8,
        (b as f64 * factor).min(255.0) as u8,
    )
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
