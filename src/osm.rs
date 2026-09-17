use std::collections::HashMap;
use std::time::Duration;

use log::{debug, warn};
use serde::Deserialize;

use crate::math::Vec3;
use crate::world::Building;

/// Same fallback list `overpass.js` ships (see CLAUDE.md "Key source files"),
/// minus its localStorage-backed health tracking — a one-shot startup fetch
/// doesn't need to remember which mirror was slow across a reload.
const ENDPOINTS: &[&str] = &[
    "https://overpass-api.de/api/interpreter",
    "https://overpass.private.coffee/api/interpreter",
    "https://overpass.kumi.systems/api/interpreter",
];

const USER_AGENT: &str = "terminal-ascii-city/0.1 (+https://github.com/katalystnord/asciiverse)";

/// [south, west, north, east] — same as upstream's `bbox` convention.
pub type Bbox = [f64; 4];

/// "Demo City (offline)" from `overpass.js` PRESETS — Midtown South
/// Manhattan, NYC: spans roughly the Flatiron District (SW corner, E 21st
/// St) up through NoMad and Koreatown to Murray Hill and Tudor City (NE
/// corner, E 43rd St). Confirmed against Nominatim reverse geocoding
/// (2026-09-17), not assumed from the bbox's rough numbers. Kept identical to
/// upstream's own demo box rather than picking a new one, so this is a
/// known-good, previously-exercised query shape.
pub const DEMO_BBOX: Bbox = [40.7400, -73.9900, 40.7520, -73.9750];

#[derive(Deserialize)]
struct OverpassResponse {
    #[serde(default)]
    elements: Vec<OverpassElement>,
}

#[derive(Deserialize)]
struct LatLon {
    lat: f64,
    lon: f64,
}

#[derive(Deserialize)]
struct OverpassElement {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    tags: HashMap<String, String>,
    #[serde(default)]
    geometry: Vec<LatLon>,
}

/// Same query shape as `overpass.js::buildQuery(bbox, 'core', ...)`: buildings,
/// streets, and traffic-signal nodes in one request. Streets/signals are
/// fetched now but not yet consumed — that's Phase 3 (the road graph), see
/// CLAUDE.md. `out geom` inlines coordinates so there's no separate node
/// lookup pass, same reasoning upstream documents for it.
fn build_query(bbox: Bbox, timeout_sec: u32) -> String {
    let [s, w, n, e] = bbox;
    format!(
        "[out:json][timeout:{timeout_sec}];\n\
         (\n\
         \u{20}\u{20}nwr[\"building\"]({s},{w},{n},{e});\n\
         \u{20}\u{20}way[\"highway\"]({s},{w},{n},{e});\n\
         \u{20}\u{20}node[\"highway\"=\"traffic_signals\"]({s},{w},{n},{e});\n\
         );\n\
         out geom;"
    )
}

/// Fetch raw OSM elements for `bbox`, trying each mirror in turn. Blocking —
/// this only ever runs once at startup, before the render loop begins, never
/// per-frame (see CLAUDE.md's "async network strategy" open question, which
/// this deliberately doesn't need to answer yet).
fn fetch_elements(bbox: Bbox) -> Result<Vec<OverpassElement>, String> {
    // Confirmed against the real mirrors (2026-09-17): overpass-api.de answers
    // in ~5-8s when healthy, including a 504. The other two mirrors in
    // ENDPOINTS didn't respond at all within 8s from this network — a dead
    // TCP/TLS handshake, not a slow query — so a short connect_timeout matters
    // more than the overall request timeout for falling back quickly rather
    // than hanging the whole startup on a mirror that was never going to answer.
    let query = build_query(bbox, 25);
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;

    let mut last_err = String::from("no endpoints tried");
    for &endpoint in ENDPOINTS {
        debug!("overpass: querying {endpoint}");
        let resp = client
            .post(endpoint)
            .header("User-Agent", USER_AGENT)
            .header("Accept", "*/*")
            .form(&[("data", query.as_str())])
            .send();

        match resp {
            Ok(r) if r.status().is_success() => match r.json::<OverpassResponse>() {
                Ok(parsed) => return Ok(parsed.elements),
                Err(e) => {
                    last_err = format!("{endpoint}: bad response ({e})");
                    warn!("overpass: {last_err}");
                }
            },
            Ok(r) => {
                last_err = format!("{endpoint}: HTTP {}", r.status());
                warn!("overpass: {last_err}");
            }
            Err(e) => {
                last_err = format!("{endpoint}: {e}");
                warn!("overpass: {last_err}");
            }
        }
    }
    Err(last_err)
}

/// Equirectangular projection about the bbox centre, in metres. Same formula
/// and constants as `osm.js::makeProjection` (M_PER_DEG_LAT / M_PER_DEG_LON),
/// minus its `METERS_PER_CELL` division — this world already uses metres
/// directly as its unit, there's no separate "cell" grid to convert into.
struct Projection {
    lat0: f64,
    lon0: f64,
    m_per_lon: f64,
}

const M_PER_DEG_LAT: f64 = 110_540.0;
const M_PER_DEG_LON: f64 = 111_320.0;

impl Projection {
    fn for_bbox(bbox: Bbox) -> Self {
        let [s, w, n, e] = bbox;
        let lat0 = (s + n) / 2.0;
        let lon0 = (w + e) / 2.0;
        Projection {
            lat0,
            lon0,
            m_per_lon: M_PER_DEG_LON * lat0.to_radians().cos(),
        }
    }

    /// Returns (x, z) metres — x east, z north, both relative to the bbox
    /// centre, matching this project's ground-plane axis convention.
    fn project(&self, lat: f64, lon: f64) -> (f64, f64) {
        let x = (lon - self.lon0) * self.m_per_lon;
        let z = (lat - self.lat0) * M_PER_DEG_LAT;
        (x, z)
    }
}

/// Average metres per storey. Upstream's `FLOOR_H` (1.35) is a cells-per-storey
/// figure tuned to its facade texture's window pitch — this renderer has no
/// texture to align to, so a plain real-world storey height is used instead.
const METRES_PER_STOREY: f64 = 3.2;
const DEFAULT_STOREYS: f64 = 3.0;

/// Port of `osm.js::heightOfCells`, in metres instead of cells: explicit
/// `height`/`building:height` wins, then `building:levels` (+ `roof:levels`),
/// then a 3-storey default.
fn height_of_metres(tags: &HashMap<String, String>) -> f64 {
    if let Some(v) = tags.get("height").or_else(|| tags.get("building:height")) {
        if let Some(m) = parse_metres(v) {
            if m > 0.0 {
                return m;
            }
        }
    }
    if let Some(levels) = tags.get("building:levels").and_then(|v| v.parse::<f64>().ok()) {
        if levels > 0.0 {
            let roof = tags
                .get("roof:levels")
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0);
            return (levels + roof) * METRES_PER_STOREY;
        }
    }
    DEFAULT_STOREYS * METRES_PER_STOREY
}

/// Parse an OSM distance tag: "25", "25 m", "82'", "82 ft" — same shape as
/// `osm.js::parseMetres`.
fn parse_metres(v: &str) -> Option<f64> {
    let s = v.trim();
    let split_at = s.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split_at);
    let n: f64 = num.parse().ok()?;
    let unit = unit.trim().to_lowercase();
    if unit.starts_with('\'') || unit.starts_with("ft") || unit.starts_with("feet") {
        Some(n * 0.3048)
    } else {
        Some(n)
    }
}

/// Port of `osm.js::materialOf`'s regex classification, collapsed to
/// substring checks and mapped straight to a representative RGB tone rather
/// than upstream's separate material-enum + palette-lookup indirection (this
/// renderer doesn't have per-material glyph/texture behaviour to key off of
/// yet, so there's no second table for the enum to select into).
fn material_color(tags: &HashMap<String, String>) -> (u8, u8, u8) {
    let b = tags.get("building").map(|s| s.to_lowercase()).unwrap_or_default();
    let mat = tags
        .get("building:material")
        .or_else(|| tags.get("material"))
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    let wall = tags
        .get("building:colour")
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    let combined = format!("{mat}{b}");

    const GLASS: (u8, u8, u8) = (140, 150, 190);
    const BRICK: (u8, u8, u8) = (160, 90, 70);
    const CONCRETE: (u8, u8, u8) = (130, 130, 135);
    const METAL: (u8, u8, u8) = (150, 150, 155);
    const WOOD: (u8, u8, u8) = (150, 120, 80);
    const STONE: (u8, u8, u8) = (180, 170, 150);

    let has = |needles: &[&str]| needles.iter().any(|n| combined.contains(n));

    if has(&["glass", "glaz", "curtain", "steel", "aluminium", "aluminum"]) {
        return GLASS;
    }
    if has(&["brick", "terracotta", "brownstone"]) {
        return BRICK;
    }
    if has(&["concrete", "cement", "precast", "brutalist"]) {
        return CONCRETE;
    }
    if has(&["metal", "tin", "corrugat"]) {
        return METAL;
    }
    if has(&["wood", "timber", "log", "clapboard"]) {
        return WOOD;
    }
    if has(&["tower", "office", "skyscraper", "commercial"]) {
        return GLASS;
    }
    if has(&["warehouse", "industrial", "factory", "shed", "garage"]) {
        return METAL;
    }
    if has(&["house", "terrace", "residential", "detached", "semi"]) {
        return BRICK;
    }
    if has(&["parking", "carriage"]) {
        return CONCRETE;
    }
    if ["blue", "teal", "cyan", "silver", "grey", "gray"]
        .iter()
        .any(|c| wall.contains(c))
    {
        return GLASS;
    }
    STONE
}

/// Fetch the demo city and turn it into renderable building boxes.
///
/// Each building's real footprint polygon is collapsed to its axis-aligned
/// bounding box — real position, real height, real material, but a box
/// instead of the true footprint shape. That's a deliberate simplification
/// (matches this renderer's existing ray-AABB intersection, see CLAUDE.md),
/// not a port of upstream's actual per-cell rasterization — `OsmWorld`'s
/// rasterization loop in `osm.js` (~700 lines, not yet read in full) is the
/// real thing to port when true footprint shapes are worth the render cost.
pub fn load_demo_city() -> Result<Vec<Building>, String> {
    let elements = fetch_elements(DEMO_BBOX)?;
    let projection = Projection::for_bbox(DEMO_BBOX);

    let mut buildings = Vec::new();
    let mut skipped_relations = 0;
    for el in &elements {
        if !el.tags.contains_key("building") {
            continue;
        }
        if el.kind != "way" {
            // Multipolygon relations (courtyard buildings, etc.) need member-ring
            // handling upstream's OsmWorld does — not yet ported, see above.
            skipped_relations += 1;
            continue;
        }
        if el.geometry.len() < 3 {
            continue;
        }

        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_z = f64::INFINITY;
        let mut max_z = f64::NEG_INFINITY;
        for p in &el.geometry {
            let (x, z) = projection.project(p.lat, p.lon);
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_z = min_z.min(z);
            max_z = max_z.max(z);
        }
        if !min_x.is_finite() || max_x <= min_x || max_z <= min_z {
            continue;
        }

        let height = height_of_metres(&el.tags);
        let color = material_color(&el.tags);
        buildings.push(Building {
            min: Vec3::new(min_x, 0.0, min_z),
            max: Vec3::new(max_x, height, max_z),
            color,
        });
    }

    debug!(
        "osm: {} elements -> {} buildings ({} relations skipped)",
        elements.len(),
        buildings.len(),
        skipped_relations
    );
    Ok(buildings)
}

/// Find an unobstructed spawn point near the projection origin (the bbox
/// centre) — real OSM data has no guarantee the exact centre point isn't
/// inside a building, unlike the procedural generator's own spawn-block fix.
/// Spirals outward on a fixed step until a point clear of every building's
/// footprint (plus `PLAYER_RADIUS` clearance, same buffer movement respects)
/// is found.
pub fn find_open_spawn(buildings: &[Building]) -> Vec3 {
    let r = crate::world::PLAYER_RADIUS;
    let clear = |x: f64, z: f64| {
        !buildings
            .iter()
            .any(|b| x >= b.min.x - r && x <= b.max.x + r && z >= b.min.z - r && z <= b.max.z + r)
    };

    if clear(0.0, 0.0) {
        return Vec3::new(0.0, crate::camera::EYE_HEIGHT, 0.0);
    }

    const STEP: f64 = 3.0;
    const MAX_RING: i64 = 60; // 60 * 3m = 180m outward, well past the demo bbox radius
    for ring in 1..=MAX_RING {
        let r = ring as f64 * STEP;
        let samples = (ring * 8).max(8);
        for i in 0..samples {
            let theta = (i as f64 / samples as f64) * std::f64::consts::TAU;
            let (x, z) = (r * theta.cos(), r * theta.sin());
            if clear(x, z) {
                return Vec3::new(x, crate::camera::EYE_HEIGHT, z);
            }
        }
    }

    warn!("osm: no open spawn point found within search radius, using bbox centre anyway");
    Vec3::new(0.0, crate::camera::EYE_HEIGHT, 0.0)
}
