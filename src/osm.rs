use std::collections::HashMap;
use std::time::Duration;

use log::{debug, warn};
use serde::Deserialize;

use crate::math::Vec3;
use crate::roadgraph::{self, RoadGraph};
use crate::world::{Building, Road, StreetLamp};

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

/// Named presets — same bboxes `overpass.js::PRESETS` ships (its own `demo`
/// entry is `DEMO_BBOX` above). ~1.2km a side, small enough for Overpass to
/// answer in a few seconds, big enough to walk around in.
const PRESETS: &[(&str, Bbox)] = &[
    ("manhattan", [40.7466, -73.9900, 40.7576, -73.9750]),
    ("tokyo", [35.6870, 139.6970, 35.6980, 139.7120]),
    ("london", [51.5100, -0.0920, 51.5210, -0.0760]),
    ("paris", [48.8580, 2.3300, 48.8690, 2.3460]),
    ("demo", DEMO_BBOX),
];

/// What to load, resolved from a CLI argument. `Procedural` is an explicit
/// choice (skip Overpass entirely, matching upstream's "Procedural City"
/// picker option) — distinct from a fetch that was attempted and fell back.
pub enum CitySelection {
    Procedural,
    Bbox(Bbox, String),
}

/// Same span logic as `overpass.js::boxAround`/`DEFAULT_SPAN_DEG`: a box
/// built around a point, kept roughly square on the ground (not in degrees)
/// by widening the longitude half-span as latitude approaches the poles.
fn box_around(lat: f64, lon: f64) -> Bbox {
    const SPAN_DEG: f64 = 0.011;
    let half = SPAN_DEG / 2.0;
    let lon_half = half / (lat.to_radians().cos()).max(0.2);
    [lat - half, lon - lon_half, lat + half, lon + lon_half]
}

fn valid_bbox([s, w, n, e]: Bbox) -> bool {
    s.abs() <= 90.0 && n.abs() <= 90.0 && w.abs() <= 180.0 && e.abs() <= 180.0 && n > s && e > w
}

/// Resolve a `--city` CLI argument (a preset name, "lat,lon", or an explicit
/// "s,w,n,e" bbox) into what to load. `None` (no argument given) resolves to
/// `DEMO_BBOX`, the existing default — running with no arguments keeps
/// behaving exactly as before this feature existed.
pub fn resolve_city(arg: Option<&str>) -> CitySelection {
    let Some(arg) = arg else {
        return CitySelection::Bbox(DEMO_BBOX, "Midtown South Manhattan (default)".to_string());
    };
    let trimmed = arg.trim();

    if trimmed.eq_ignore_ascii_case("procedural") {
        return CitySelection::Procedural;
    }
    for &(name, bbox) in PRESETS {
        if trimmed.eq_ignore_ascii_case(name) {
            return CitySelection::Bbox(bbox, name.to_string());
        }
    }

    let nums: Vec<f64> = trimmed.split(',').filter_map(|s| s.trim().parse().ok()).collect();
    if nums.len() == 4 {
        let bbox = [nums[0], nums[1], nums[2], nums[3]];
        if valid_bbox(bbox) {
            return CitySelection::Bbox(bbox, trimmed.to_string());
        }
    } else if nums.len() == 2 {
        let bbox = box_around(nums[0], nums[1]);
        if valid_bbox(bbox) {
            return CitySelection::Bbox(bbox, format!("{},{}", nums[0], nums[1]));
        }
    }

    warn!("osm: could not parse city argument {trimmed:?} (want a preset name, \"lat,lon\", or \"s,w,n,e\"), using the default");
    CitySelection::Bbox(DEMO_BBOX, "Midtown South Manhattan (default)".to_string())
}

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
    id: u64,
    #[serde(default)]
    tags: HashMap<String, String>,
    #[serde(default)]
    geometry: Vec<LatLon>,
    /// OSM node ids along a way, parallel to `geometry` — the road graph's
    /// junction identity depends on these (see `roadgraph`'s module doc).
    #[serde(default)]
    nodes: Vec<u64>,
    /// Present on standalone nodes (e.g. a `traffic_signals` node), absent on
    /// ways (which carry `geometry` instead).
    lat: Option<f64>,
    lon: Option<f64>,
}

/// Same core tag set as `overpass.js::buildQuery(bbox, 'core', ...)`
/// (buildings, streets, traffic-signal nodes), plus its separate "detail"
/// layer's tags (parks/forest/water, `natural=tree`) folded into this same
/// single request rather than a second best-effort one — added in response
/// to real user feedback (2026-09-17) that a vegetation-free area rendered as
/// one featureless pavement expanse. `out geom` inlines coordinates so
/// there's no separate node lookup pass, same reasoning upstream documents.
/// `place` nodes (suburb/town/village/neighbourhood names) were added after
/// user feedback that a real place name printed on the map — a la MapSCII's
/// "Häggvik" — is the actual thing that makes a map overview recognizable;
/// a street/building pattern alone isn't, if you don't already know the
/// area's shape from memory.
fn build_query(bbox: Bbox, timeout_sec: u32) -> String {
    let [s, w, n, e] = bbox;
    format!(
        "[out:json][timeout:{timeout_sec}];\n\
         (\n\
         \u{20}\u{20}nwr[\"building\"]({s},{w},{n},{e});\n\
         \u{20}\u{20}way[\"highway\"]({s},{w},{n},{e});\n\
         \u{20}\u{20}node[\"highway\"=\"traffic_signals\"]({s},{w},{n},{e});\n\
         \u{20}\u{20}nwr[\"leisure\"~\"^(park|garden|pitch)$\"]({s},{w},{n},{e});\n\
         \u{20}\u{20}nwr[\"landuse\"~\"^(grass|forest|meadow|farmland|cemetery)$\"]({s},{w},{n},{e});\n\
         \u{20}\u{20}nwr[\"natural\"~\"^(wood|water)$\"]({s},{w},{n},{e});\n\
         \u{20}\u{20}node[\"natural\"=\"tree\"]({s},{w},{n},{e});\n\
         \u{20}\u{20}node[\"place\"][\"name\"]({s},{w},{n},{e});\n\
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

    // Richer/more saturated than the original tones — user feedback
    // (2026-09-17) was that the whole scene read as too muted/monochrome.
    const GLASS: (u8, u8, u8) = (110, 155, 220);
    const BRICK: (u8, u8, u8) = (185, 78, 55);
    const CONCRETE: (u8, u8, u8) = (140, 138, 130);
    const METAL: (u8, u8, u8) = (165, 172, 185);
    const WOOD: (u8, u8, u8) = (170, 120, 60);
    const STONE: (u8, u8, u8) = (205, 180, 135);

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

/// Per-building brightness variation (+-12%) so buildings sharing a material
/// class aren't perfectly identical — seeded from the building's own
/// footprint position, so it's stable across frames without storing anything.
fn tint(color: (u8, u8, u8), seed_x: f64, seed_z: f64) -> (u8, u8, u8) {
    let xi = (seed_x * 10.0) as i64;
    let zi = (seed_z * 10.0) as i64;
    let mut h = (xi as u64).wrapping_mul(0x9E3779B97F4A7C15) ^ (zi as u64).wrapping_mul(0xC2B2AE3D27D4EB4F);
    h ^= h >> 33;
    h = h.wrapping_mul(0xFF51AFD7ED558CCD);
    h ^= h >> 33;
    let factor = 0.88 + (h % 1000) as f64 / 1000.0 * 0.24; // 0.88 .. 1.12
    (
        (color.0 as f64 * factor).min(255.0) as u8,
        (color.1 as f64 * factor).min(255.0) as u8,
        (color.2 as f64 * factor).min(255.0) as u8,
    )
}

/// Classify a green-area element by its tags, matching the tag set
/// `overpass.js`'s "detail" layer fetches (`leisure`/`landuse`/`natural`).
/// Added in response to real user feedback (2026-09-17): a sparse suburban
/// area with no vegetation data at all rendered as one huge, featureless
/// pavement expanse.
fn green_kind_of(tags: &HashMap<String, String>) -> Option<crate::world::GreenKind> {
    use crate::world::GreenKind;
    if let Some(leisure) = tags.get("leisure") {
        if matches!(leisure.as_str(), "park" | "garden" | "pitch") {
            return Some(GreenKind::Park);
        }
    }
    if let Some(landuse) = tags.get("landuse") {
        match landuse.as_str() {
            "forest" => return Some(GreenKind::Forest),
            "grass" | "meadow" | "farmland" | "cemetery" => return Some(GreenKind::Park),
            _ => {}
        }
    }
    if let Some(natural) = tags.get("natural") {
        match natural.as_str() {
            "wood" => return Some(GreenKind::Forest),
            "water" => return Some(GreenKind::Water),
            _ => {}
        }
    }
    None
}

/// Lower = more important, for a real OSM `place` tag value. Not used to
/// filter yet (kept for when zoom-dependent thinning is worth adding) — see
/// `world::PlaceName`.
fn place_rank(place: &str) -> u8 {
    match place {
        "city" => 0,
        "town" => 1,
        "borough" | "suburb" => 2,
        "village" => 3,
        "neighbourhood" | "quarter" => 4,
        "hamlet" | "isolated_dwelling" | "locality" => 5,
        _ => 6,
    }
}

/// Road width in metres by highway class — same `ROAD_W` table `osm.js` uses.
fn road_width(class: &str) -> f64 {
    match class {
        "motorway" => 20.0,
        "trunk" => 18.0,
        "primary" => 16.0,
        "secondary" => 13.0,
        "tertiary" => 11.0,
        "residential" | "unclassified" => 9.0,
        "living_street" => 8.0,
        "service" => 5.0,
        "pedestrian" => 6.0,
        "footway" | "path" | "cycleway" | "steps" => 3.0,
        "track" => 4.0,
        _ => 6.0,
    }
}

/// Place a street lamp at the midpoint of each drivable road segment, offset
/// to one side of the carriageway. Not from OSM data (the demo query doesn't
/// fetch street furniture nodes) — spaced from real street geometry instead.
/// One lamp per fetched way segment, which for real OSM ways (usually broken
/// at intersections) lands roughly one per block face rather than an even
/// real-world spacing; good enough for "there are lights on the street," not
/// a claim of surveyed lamp positions.
fn place_lamps(roads: &[Road]) -> Vec<StreetLamp> {
    let mut lamps = Vec::new();
    for road in roads {
        if !road.drivable {
            continue;
        }
        for w in road.pts.windows(2) {
            let (ax, az) = w[0];
            let (bx, bz) = w[1];
            let dx = bx - ax;
            let dz = bz - az;
            let len = (dx * dx + dz * dz).sqrt();
            if len < 5.0 {
                continue;
            }
            let (ux, uz) = (dx / len, dz / len);
            let (right_x, right_z) = (-uz, ux); // perpendicular, one side only
            let offset = road.width * 0.5 + 1.5;
            let mx = (ax + bx) * 0.5 + right_x * offset;
            let mz = (az + bz) * 0.5 + right_z * offset;
            lamps.push(StreetLamp { x: mx, z: mz });
        }
    }
    lamps
}

pub struct DemoCity {
    pub buildings: Vec<Building>,
    pub roads: Vec<Road>,
    pub lamps: Vec<StreetLamp>,
    pub green_areas: Vec<crate::world::GreenArea>,
    pub trees: Vec<crate::world::Tree>,
    pub places: Vec<crate::world::PlaceName>,
    pub road_graph: RoadGraph,
    pub lat0: f64,
    pub lon0: f64,
}

/// Fetch a city bbox and turn it into renderable geometry: building boxes,
/// road/sidewalk surfaces, street lamps, and a signal-junction graph. `bbox`
/// comes from `resolve_city` — was hardcoded to `DEMO_BBOX` until the city-
/// picker (user request, 2026-09-17: "can I select another map to go to?").
///
/// Each building's real footprint polygon is collapsed to its axis-aligned
/// bounding box — real position, real height, real material, but a box
/// instead of the true footprint shape. That's a deliberate simplification
/// (matches this renderer's existing ray-AABB intersection, see CLAUDE.md),
/// not a port of upstream's actual per-cell rasterization — `OsmWorld`'s
/// rasterization loop in `osm.js` (~700 lines, not yet read in full) is the
/// real thing to port when true footprint shapes are worth the render cost.
pub fn load_city(bbox: Bbox) -> Result<DemoCity, String> {
    let elements = fetch_elements(bbox)?;
    let projection = Projection::for_bbox(bbox);

    let mut buildings = Vec::new();
    let mut skipped_relations = 0;
    let mut roads = Vec::new();
    let mut signal_node_ids = Vec::new();
    let mut signal_points = Vec::new();
    let mut green_areas = Vec::new();
    let mut trees = Vec::new();
    let mut places = Vec::new();

    for el in &elements {
        if el.kind == "node" && el.tags.get("highway").map(|s| s.as_str()) == Some("traffic_signals") {
            if let (Some(lat), Some(lon)) = (el.lat, el.lon) {
                signal_node_ids.push(el.id);
                signal_points.push(projection.project(lat, lon));
            }
            continue;
        }

        if el.kind == "node" && el.tags.get("natural").map(|s| s.as_str()) == Some("tree") {
            if let (Some(lat), Some(lon)) = (el.lat, el.lon) {
                let (x, z) = projection.project(lat, lon);
                trees.push(crate::world::Tree { x, z });
            }
            continue;
        }

        if let Some(place) = el.tags.get("place") {
            if let (Some(name), Some(lat), Some(lon)) = (el.tags.get("name"), el.lat, el.lon) {
                let (x, z) = projection.project(lat, lon);
                places.push(crate::world::PlaceName {
                    x,
                    z,
                    name: name.clone(),
                    rank: place_rank(place),
                });
            }
            continue;
        }

        if let Some(kind) = green_kind_of(&el.tags) {
            if el.kind == "way" && el.geometry.len() >= 3 {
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
                if min_x.is_finite() && max_x > min_x && max_z > min_z {
                    green_areas.push(crate::world::GreenArea { min_x, max_x, min_z, max_z, kind });
                }
            }
            // Relations (multipolygon parks etc.) skipped, same simplification
            // as building relations above.
            continue;
        }

        if el.kind == "way" && el.tags.contains_key("highway") {
            if el.geometry.len() < 2 {
                continue;
            }
            let class = el.tags.get("highway").map(|s| s.as_str()).unwrap_or("");
            let pts: Vec<(f64, f64)> = el
                .geometry
                .iter()
                .map(|p| projection.project(p.lat, p.lon))
                .collect();
            let node_ids: Vec<Option<u64>> = if el.nodes.len() == pts.len() {
                el.nodes.iter().map(|&id| Some(id)).collect()
            } else {
                vec![None; pts.len()]
            };
            roads.push(Road {
                pts,
                node_ids,
                width: road_width(class),
                drivable: roadgraph::is_drivable(class, &el.tags),
                oneway: roadgraph::one_way(&el.tags),
                name: el.tags.get("name").cloned(),
                class: class.to_string(),
            });
            continue;
        }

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
        let color = tint(material_color(&el.tags), min_x, min_z);
        buildings.push(Building {
            min: Vec3::new(min_x, 0.0, min_z),
            max: Vec3::new(max_x, height, max_z),
            color,
            name: el.tags.get("name").cloned(),
        });
    }

    let road_graph = roadgraph::build(&roads, &signal_node_ids, &signal_points);
    let lamps = place_lamps(&roads);

    debug!(
        "osm: {} elements -> {} buildings ({} relations skipped), {} roads, {} signal nodes, \
         {} signal junctions, {} lamps, {} green areas, {} trees, {} places",
        elements.len(),
        buildings.len(),
        skipped_relations,
        roads.len(),
        signal_node_ids.len(),
        road_graph.signal_junctions.len(),
        lamps.len(),
        green_areas.len(),
        trees.len(),
        places.len(),
    );

    let [s, w, n, e] = bbox;
    Ok(DemoCity {
        buildings,
        roads,
        lamps,
        green_areas,
        trees,
        places,
        road_graph,
        lat0: (s + n) / 2.0,
        lon0: (w + e) / 2.0,
    })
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
