# terminal-ascii-city

A Rust TUI port of ASCII City 2, a browser-based first-person ASCII city walker/flyer by
tweakyourpc. Rust + Ratatui + Drawille.

## What this is

The source is [tweakyourpc/ascii-city-2](https://github.com/tweakyourpc/ascii-city-2) (MIT), a
static JS/canvas app: walk or fly a real OpenStreetMap city or a deterministic procedural skyline,
with a directed street graph (cars keep lanes, obey signal phasing), real-timezone day/night, and
live data layers (ADS-B aircraft, USGS earthquakes, DeFlock ALPR cameras, Radio Browser stations,
weather). This project replaces the canvas/CORS-bound browser stack with a native terminal
renderer and direct HTTP clients, a native app has no CORS restriction at all, so the Cloudflare
Worker proxy the original needs for aircraft/ALPR just disappears; those calls go straight out.

**Why:** it's a genuinely good fit for a terminal, an ASCII rendering style stuck inside a browser
canvas tag, when the actual hard part (first-person 3D-in-a-terminal) is already proven out
elsewhere in this catalog. See "Prior art" below, nobody has actually built this combination yet.

## Relationship to terminal-vertex-city

`ascii-city-2` was superseded upstream by `vertex-city` (same author), which adds a WebGL surface
renderer with four view modes (Cityscape solid, Wireframe, ASCII, Pixel half-block), a generated
horizon substrate past the OSM survey edge, and walkable/enterable building interiors with lifts.
That's a much bigger scope, most of it genuinely new engineering (interior/collision simulation,
multi-mode rendering), not just a bigger version of this project.

Sequencing deliberately: **this project ports the ASCII-only, no-interiors slice first** (proves
the OSM ingestion, live-data clients, traffic graph, and real-timezone plumbing), then
`terminal-vertex-city` reuses all of that wholesale and tackles what's actually new on top of it.
Same "validate small, then generalize" order this codebase already uses for `drawprobe` and the
iroh-over-`av-net` decision.

## How it draws (reworked 2026-12-07)

Moved to `demos/` on 2026-12-07 (David: with XaoS and Calm there, these
interactive pieces are demos, not programs) and rebuilt with XaoS's and
Calm's rendering techniques. `../terminal-vertex-city` is built on this
engine; fixes go to both.

- **Geometry** (`world.rs`, `osm.rs`): real OSM footprint polygons, way rings
  and multipolygon relations (rings stitched), extruded and tested even-odd,
  so courtyards are holes. Height from `height`/`building:levels`
  (`floor_h` clamped 2.8 to 5 m), material and colour from tags. Tunnels and
  negative layers skipped. Trees mapped, or planted along streets when fewer
  than 40 are mapped.
- **Ray tracing** (`trace.rs`): a uniform 8 m grid walked by a 2D DDA
  (Amanatides and Woo); each cell keeps its wall edges, roofs, trees and its
  tallest top, so a ray passing above a cell skips it, and one climbing above
  the city's `max_top` stops. Trees are a sphere on a cylinder.
- **Ground** (`ground.rs`): a 0.5 m raster baked once: material (plaza,
  sidewalk, curb, road, centre dashes, zebra crossings at signalled
  junctions, parks, forest, water, paths), lamp light pools, contact AO under
  buildings, and an albedo mip pyramid so distant ground does not shimmer.
- **Shading** (`shade.rs`), in linear light: the real sun for the place and
  hour (`astro::sun_direction_at`) with shadow rays, hemisphere sky light,
  walls darkening toward the ground, window grids per material reflecting
  the sky (Schlick) and lit at random after dark, haze that thins with
  height, a sky with sun disc, glow, sunset and stars. Detail fades by pixel
  footprint (facades and ground). Narkowicz ACES then sRGB, exposure raised
  at night.
- **Passes** (`renderer.rs`), as Calm: while moving one sample a pixel at a
  resolution divisor (1 to 4) that holds about 30 ms; when the camera stops,
  the full resolution, then up to 8 R2-jittered samples added in. Rows are
  shared out to every core (`std::thread::scope`).
- **Overlays drawn into the picture**: cars as flat-shaded boxes with a depth
  test (`fill_tri`, perspective-correct), lamps every 26 m on 6 m poles,
  signals on 4.6 m poles with their live phase, glows at night. Poles are
  clipped to a near plane. Nearby signal nodes (under 18 m apart) are merged
  into one junction (`roadgraph::merge_junctions`), so a crossing gets one
  set of poles running one cycle.
- **Blitters** (`blit.rs`, `n` cycles): octant, sextant, quadrant (two-colour
  fit per cell: exhaustive up to 4 pixels, luminance-sorted split for 6 and
  8), half blocks, braille (the fit, or Bayer dots for flat cells), and ASCII,
  AAlib-style: each 2x4 cell matched against glyph coverage measured from
  DejaVu Sans Mono (`glyphs.rs`), from a curated art set, the target weighted
  by the font's vertical ink profile. Sky cells are a plain gradient (stars
  kept as `.` and `+`), flat cells get sparser, quieter glyphs. The blit runs
  on every core. ASCII is the default; `-r best` picks blocks for the
  terminal.
- **Traffic** (`traffic.rs`): a directed graph of drivable roads keyed by
  node id; 90 cars kept within 260 m of the camera, driving on the right
  (lane offset from the road width, none on one-way roads), mostly straight
  on at nodes, keeping headway, stopping at red and at amber when they can.
- **Movement** (`app.rs`): velocity with inertia; real key releases where the
  terminal reports them (kitty keyboard protocol), otherwise a press counts
  as held for 0.32 s plus 0.12 s per repeat; walls slide; mouse drag looks
  round, the wheel pushes forward.
- **Overpass** (`osm.rs`): five mirrors tried in turn, a reply accepted only
  if it is JSON with `"elements"` (some mirrors answer 200 with an HTML
  error page); extracts cached in `~/.cache/terminal-ascii-city/`
  (`%LOCALAPPDATA%` on Windows), `--refresh` fetches again.

Measured at 250x70 in octants (24 threads): about 10 ms a frame moving, 4 ms
still.

## Key source files (original JS, actually read, see terminal-orbit's own CLAUDE.md for precedent)

Cloned to `/tmp/ascii-city-2-src` and read for the pieces Phase 2/3 actually need, not just the
README. Numbers below are load-bearing constants and formulas confirmed from the source itself.

| File | Role |
|---|---|
| `src/world/overpass.js` | Overpass client. Query text at `buildQuery()`: `nwr["building"]`, `way["highway"]`, `node["highway"="traffic_signals"]` for the core layer; water/parks and named POIs as separate best-effort layers. `MAX_BBOX_DEG2 = 0.0006` (~2km side) hard cap. `PRESETS` gives ready bboxes (Manhattan Midtown, Tokyo Shinjuku, London City, Paris Louvre, a "Demo City" offline fixture), worth reusing directly for v1's hardcoded demo city. Endpoint list has real fallback/health-tracking logic (sticky-good via localStorage, cooldown on 429/503/504), not needed verbatim (no CORS/browser quota pressure natively) but the endpoint list and bbox-too-large error message are worth keeping. |
| `src/world/osm.js` | `makeProjection()`: equirectangular about the bbox centre, `M_PER_DEG_LAT = 110540`, `M_PER_DEG_LON = 111320 * cos(lat0)`. `heightOfCells()`: `height`/`building:height` tag wins, else `building:levels` (+ `roof:levels`) × `FLOOR_H` (1.35 cells/storey), else a 3-level default. `materialOf()`: regex over `building`/`material`/`building:colour` tags into a 6-way material enum (stone/glass/brick/concrete/metal/wood), direct replacement for my current `world.rs::palette()` random-hash tones. `OsmWorld` class itself (the actual rasterization loop, ~700 lines) not yet read in full, that's the real Phase 2 work. |
| `src/world/roadgraph.js` | `buildRoadGraph()`, directed graph keyed on OSM shared node ids (not geometric crossings, so bridges/tunnels correctly don't connect), one-way handling, junction/signal-junction extraction with alternating approach groups. Pure functions, no DOM, this is a near-direct Rust port, not a rewrite. |
| `src/traffic-signals.js` | The actual signal timing formula: 32s cycle, 12s green / 3s amber / 1s all-red per direction, offset by junction id so the city doesn't blink in unison. Trivial and exact, port verbatim (`signalState()`). |
| `src/astro.js` | Real solar position: `julianDay()`, `sunPos()` (apparent RA/dec, low-precision-almanac accuracy), `lst()` (local sidereal time), `altAz()` (equatorial → horizontal given lat/lon). This is what "real astronomically correct sun position" in this project's own scope actually means, port these four functions rather than reaching for a generic solar-position crate, to stay behaviourally identical to upstream. |
| `src/planets.js` | Moon/naked-eye-planet positions (Schlyter low-precision orbital elements), out of scope for this project's v1 (no sky-object rendering planned yet), noted for `terminal-vertex-city` or a later pass. |

Not yet read: `src/world/streets.js`/`procedural.js` (the non-OSM procedural-city path, parallel to
my placeholder generator), `src/agents.js` (pedestrian/vehicle AI), `src/render/raycaster.js` (their
renderer, architecturally different from the terminal-orbit-derived one here, read for ideas only,
not for porting). Read these before implementing whichever phase needs them, same discipline as
above, not from memory of the README.

## Live data (all direct HTTP, no proxy needed)

- **OSM streets/buildings**: Overpass API query by bounding box; consider depending on or at least
  studying `psmux/TerminalMap` (Rust, MIT, crates.io) for the vector-tile parsing/caching pipeline
  rather than writing OSM ingestion from scratch, it already solves "real OSM data as
  braille/ASCII in a terminal," just as a flat 2D pannable map rather than a walkable 3D scene.
- **ADS-B aircraft**: adsb.lol / adsb.fi / OpenSky, tried in order (mirrors the original's Worker
  fallback logic, just without needing a Worker).
- **Earthquakes**: USGS feed. **ALPR cameras**: DeFlock. **Radio**: Radio Browser, position-queried,
  150 km locality boundary, matching the original's UX.
- **Day/night**: `chrono-tz` for the real IANA timezone + DST of whatever city is loaded.

## Design notes

- `reqwest` (blocking or async off the render thread, don't stall the frame loop on network),
  `serde` for API payloads, `chrono-tz` for solar/timezone math.
- Traffic-signal phasing and the directed street graph are pure logic ported from the original's
  approach (shared node IDs, one-way/access restrictions preserved), genuinely portable regardless
  of renderer.
- Session logging via `log` + `env_logger` per the catalog convention: raw input at receipt, every
  state transition (render-mode changes, layer toggles, city load), periodic position/heading
  snapshot.
- Naming: kept `terminal-` prefixed rather than bare `ascii-city`/`asciicity`, that name space is
  surprisingly crowded (the original's own now-superseded repo, `Inkapa/terminal-ascii-city`,
  a published `asciicity` crate on crates.io, `Alchemy86/AsciiWorldEngine`'s installed binary name).
  See "Prior art" for the full picture.

## Prior art (checked before writing any of this)

Surveyed everyone who has built "walkable ASCII city in a terminal": Inkapa (Go/bubbletea),
chimenkamp (Python/curses), KGBos/astra (Python), vonglurt/ascitty (Rust, MIT), Alchemy86's
AsciiWorldEngine (Rust, **PolyForm Noncommercial, do not build on this one commercially without
Aaron Gibson's permission**), drax-xard/anyplace (Rust, migrated *off* the terminal to a GPU
window). Every single one is a seeded procedural/fictional city with no live data. Checked forks of
`ascii-city`, `ascii-city-2`, and `vertex-city` directly too, none go terminal. The actual
combination (real OSM geometry + live data layers + true terminal rendering) is confirmed open.
`psmux/TerminalMap` is the closest relative technically (real OSM in braille/ASCII, MIT) but is a
2D map viewer, not a first-person walker.

## Running with a different city

```bash
./terminal-ascii-city                  # default: Midtown South Manhattan (DEMO_BBOX)
./terminal-ascii-city manhattan        # or tokyo / london / paris / demo, see osm::PRESETS
./terminal-ascii-city procedural       # explicit choice, skips Overpass entirely, instant launch
./terminal-ascii-city 48.8566,2.3522   # lat,lon, builds a ~1.2km box around the point
./terminal-ascii-city 40.74,-73.99,40.75,-73.97   # explicit s,w,n,e bbox
```

Invalid input warns and falls back to the default rather than failing. See `osm::resolve_city`.

## Controls

| Key | Action |
|-----|--------|
| W A S D, arrows | walk (Shift runs) |
| J L | turn; I K, Home End: look up and down |
| drag, wheel | look round; push forward |
| Space | stop |
| f | fly or walk; E C, PgUp PgDn rise and sink |
| n | next renderer (ascii, octant, sextant, quadrant, half, braille) |
| t | street and building names |
| x | traffic on or off |
| o | minimap |
| m | map; `[` `]` zoom, click to go there |
| `,` `.` / 0 | sun an hour back or forward / sun now |
| h, ?, F1 | help |
| q, Esc, Ctrl+C | quit |

Options: `-r/--renderer NAME|best`, `--time HOURS`, `--refresh`,
`--camera X,Y,Z,YAW,PITCH` (degrees; above eye height starts flying), `-h`,
`-V`. Screenshots: see "Checking it" in `../terminal-vertex-city/CLAUDE.md`.

## History: implementation phases (2026-09; the renderer parts are superseded by the rework above)

### Phase 0, Math kernel ✓ DONE
`math.rs`: `Vec3`, `rotate_about` (Rodrigues), dot/cross/normalize, same shape as terminal-orbit's
`util.c` port, no reason to diverge for the same underlying vector math.

### Phase 1, Terminal window, camera, placeholder raycast ✓ DONE
`camera.rs` (yaw/pitch pinhole projection, per-cell ray direction), `world.rs` (placeholder
procedural city, a deterministic grid of box buildings standing in for real OSM footprints, ground
plane with a street/sidewalk band pattern), `renderer.rs` (per-cell ray-AABB/ray-plane cast, Lambert
diffuse from a fixed sun direction, luminance-ramp glyph selection using the *lit material's*
perceptual luma so different surfaces actually read as different characters, not just different
colours), `app.rs` + `main.rs` (crossterm raw-mode loop, ~30fps, WASD/turn input, session logging
per the catalog convention, raw key events, quit transition, a position/heading snapshot every
500ms). Verified running in a real terminal (tmux capture), not just compiling: produces a
recognizable skyline silhouette against sky, buildings shaded by facing, no crashes over a
multi-second run with movement.

Two real bugs caught and fixed during that verification, both from actually running it rather than
just reading the code:

- The world generator could place a building on the spawn block, embedding the camera in solid
  geometry at (0, EYE_HEIGHT, 0). Fixed by forcing the origin block permanently open.
- The placeholder world was a fixed ±160-unit bounded grid. Walking past it (confirmed via a real
  screenshot from the user, `pos.z=241`) left you staring at near-empty fog with no city left to
  render, since the render distance is 120 units but nothing existed past the grid edge. Fixed by
  regenerating the local block neighbourhood around the camera's current position instead of a
  one-time fixed-origin grid, the city is now unbounded, matching how every other "walkable ASCII
  city" prior-art project already works (Inkapa's Go raycaster, AsciiWorldEngine). The block the
  camera currently stands on is always kept open as a side effect, which also subsumes the original
  spawn-block fix and stands in for real collision detection until real OSM footprints replace this
  placeholder generator.

### Phase 2, Real OSM ingestion ✓ DONE (buildings only)
`src/osm.rs`: same core Overpass query as `overpass.js` (buildings/streets/signal nodes in one
request), same demo-city bbox, same endpoint fallback list, real header requirements confirmed by
hand with `curl` first (`Content-Type`/`User-Agent`/`Accept` all required, a bare `curl
--data-urlencode` alone gets a 406). `osm::load_city()` fetches, keeps only `building`-tagged
ways (relations/multipolygons not yet handled, logged, skipped), and collapses each real footprint
polygon to its axis-aligned bounding box using `osm.js`'s exact projection constants and
height/material tag logic (see "Key source files"). `App::new` tries this first, falls back to the
Phase 0/1 procedural world on any fetch/parse failure or empty result, same resilience stance
`overpass.js` documents.

Verified against the real service, not just compiled: 1915 buildings fetched for the demo bbox in
~5-8s. That surfaced two real problems only running it caught:

- **Performance**: brute-force per-ray iteration over 1915 buildings would have blown the frame
  budget. `World::buildings_within()` culls to a camera-local candidate list once per frame before
  the per-cell raycast loop, confirmed by measurement (added a `render={ms}` readout to the status
  bar) at ~2.2-2.7ms/frame at 130×40, comfortably inside the 33ms budget.
- **Resilience**: hit a live 504 from the primary mirror mid-testing, then the client hung against a
  secondary mirror that a plain `curl` probe had already shown doesn't respond at all from this
  network, the original 50s per-endpoint timeout meant a ~150s worst case before falling back.
  Cut to an 8s `connect_timeout` / 20s overall timeout per attempt.
- **Collision**: walking into a real building with no collision check traps the camera inside its
  AABB, same failure shape as the original procedural spawn-block bug, just not sidestepped by any
  "current block stays open" trick this time. Added `World::point_in_building()` (used both for
  movement and for `find_open_spawn`). Its first version used a zero-radius point check and still let
  the camera walk flush against a wall (confirmed at 0.28m, which fills the whole FOV with one
  nearby flat, untextured surface, reads on screen as a flat field, easy to mistake for a rendering
  bug rather than "standing 28cm from a wall"). Fixed with `PLAYER_RADIUS` (0.5m) clearance.

Not done from `osm.js` yet: the street/highway ways and signal nodes are fetched but not consumed
(no road graph, no street polygons, ground is still a flat placeholder color in OSM mode), and
multipolygon (relation) buildings are skipped rather than assembled from their member rings. Real
footprint shapes (vs. bounding boxes) also not attempted, see the file-level doc comment on
`osm::load_city` for why that's a deliberate simplification, not an oversight.

### Phase 3, Traffic graph, signals, real day/night ✓ DONE
`src/astro.rs`: direct port of `astro.js`'s `julianDay`/`sunPos`/`lst`/`altAz`, real sun altitude
and azimuth from the system clock and the loaded city's lat/lon, no `chrono-tz` needed after all
(that was only ever needed for timezone *display* features, not the sun-position physics itself,
which only needs UTC). Replaces the fixed sun direction Phases 0-2 used. Both the ambient lighting
floor and the sky brightness now scale with a smoothed day/night amount (`renderer::day_amount`)
derived from real sun altitude, rather than the same fixed exposure regardless of when the sun
actually is, directly fixes user-reported "feels like walking at night" once the real local time
is actually daytime.

`src/roadgraph.rs`: port of `roadgraph.js::buildRoadGraph`, junction identity from shared OSM node
ids (not geometric coincidence, so bridges/tunnels correctly don't connect), one-way handling,
alternating signal-approach groups by bearing. Scoped down from upstream: no `positionOnEdge`
(nothing routes along edges yet, no moving vehicles this phase, `src/agents.js` still unread) and
junction arms dedup by target node only, not by street name (nothing renders labels yet either).

`src/signals.rs`: `traffic-signals.js`'s exact timing ported verbatim, 32s cycle, 12s green / 3s
amber / 1s all-red, per-junction offset so a whole city doesn't blink in unison.

Rendering: `Camera::project_point` (new, inverse of `ray_dir`, for placing a sprite at a real 3D
position instead of raycasting outward) plus an occlusion-tested point-sprite pass draws one light
per signal approach, coloured by that approach's real live phase, and one street lamp per drivable
road segment (`osm::place_lamps`, not real OSM furniture, spaced from real street geometry, since
the demo query doesn't fetch street-furniture nodes), warmer once it's actually dark per the same
day/night amount.

Ground surfaces also stopped being a single flat placeholder tone: `renderer::ground_color` now
finds the nearest real road within its OSM-tag-derived width (`osm::road_width`, the same `ROAD_W`
table `osm.js` uses) and colours asphalt vs. sidewalk/footway vs. off-street ground distinctly.

Verified against the live service, not just compiled: a real fetch produced 2104 roads, 231 signal
nodes, 230 resolved signal junctions (nearly 1:1, the node-id matching works), and 1435 lamps for
the demo bbox; a captured frame showed real red and green signal colours simultaneously (one
direction green, the cross street red), confirming the timing and per-approach grouping are both
actually correct, not just present. Render cost with the added road-cull and light passes measured
at 5.8-7.5ms/frame in the same dense area, still well inside the 33ms budget.

### Phase 4, Live data layers (not started)
ADS-B, USGS earthquakes, DeFlock, Radio Browser, background-fetched (see open question below on
async strategy), HUD overlay adapted from terminal-orbit's `hud/panels.rs` compositor pattern.

### Post-Phase-3 UX fixes (not a phase, small user-reported fixes)
- Startup showed a blank alternate screen for the whole blocking Overpass fetch (up to ~50s worst
  case), easy to mistake for a hang or a compile step (a user asked exactly that). Fixed with an
  immediate "Loading city data..." message before the blocking call.
- Traffic signal lights used `'@'`, which is also the top of the ASCII luminance ramp, a sunlit
  wall could render as `'@'` too, so a colored signal light was easy to lose among ordinary bright
  surfaces (visible in a user screenshot). Switched to a full block `'█'`, matching
  `trafficlights.js`'s own reasoning for the same choice.
- Added street/building name labels (`N` toggle, off by default), real OSM `name` tags were
  already fetched and unused. Caught a real bug while verifying: anchoring a street's label at its
  way's geometric midpoint could put it 100+m from the camera even when the camera was right next
  to one end of a long way; fixed by anchoring at the nearest point along the road instead.
- Added a north-up minimap (small circular radar, top-right corner, later moved to bottom-right per
  user request) for something to orient by, nearby streets/buildings/signal-junction phases, an
  `N` marker, an 8-way heading arrow. Always on (no toggle yet).
- Added a city picker (CLI argument: preset name, "lat,lon", explicit bbox, or `procedural`) per
  user request, see "Running with a different city" above.
- Sky switched from the sparse ASCII ramp to solid full blocks with a properly day/night-blended
  gradient, the ramp-shaded sky read as dark/empty even at real midday, which is what was actually
  causing "it feels like night," not a day/night calculation bug.
- Richer/more saturated material palette with per-building variation, lit windows at night
  (`renderer::window_glow`, emissive, full brightness regardless of ambient), and brighter
  full-block lamps/signals, all per user request for "more light color."
- Fetched and rendered parks/forests/water/trees (`world::GreenArea`, `world::Tree`), a
  vegetation-free area rendered as one featureless pavement expanse, both ugly and genuinely
  disorienting. Verified live at a real sparse suburb: 161 green areas, 103 trees.
- Added a full-screen braille map overview (`M` key, `src/mapview.rs`) per user request ("a full
  map overview a la mapscii... at a high resolution"), fits the whole loaded city extent at once,
  `drawille` sub-cell dot resolution, real roads/building outlines/green areas/signal phases/player
  heading, all colour-verified live against real Manhattan data. This is what finally pulled in
  `drawille` (see the open item below, now done).
- Added zoom (`[`/`]`) to the map view, per-class road colours, real per-building material colours,
  and on-map street/place labels, user feedback (with an actual MapSCII screenshot as the target)
  that the whole-extent overview alone wasn't "recognizable on a house orientation basis": at
  whole-city scale a house is a dot or two, not a shape you can match to real life. Verified live:
  real street labels ("Park Avenue", "East 32nd Street") rendered at the correct position at a 31m
  zoom radius, and real colour variety confirmed in the output, not just that it compiled.
- Corrected course after more MapSCII reference screenshots: real per-building material colours in
  the map view turned into a distracting multicoloured blob (buildings now use one flat muted tone,
  colour reserved for roads/water/parks/labels); added real OSM `place` nodes (world::PlaceName,
  previously not fetched at all) shown at *every* zoom level, not just street names, a real place
  name ("Häggvik") is what the user confirmed they could actually orientate by, not the pattern
  alone; added mouse click-to-travel in the map view (click a spot, drop into first-person there).
  True world-scale pan/zoom (matching MapSCII's own dynamic tile-fetching) is explicitly out of
  scope, this project loads one city/bbox at startup and stays within it.

## Open questions / next steps

- [x] Overpass query scope for v1, hardcoded demo city bbox, done
- [x] Traffic-signal phase math and directed graph, done, see Phase 3
- [x] Real day/night, done without `chrono-tz`, see Phase 3
- [x] City picker, done (2026-09-17), see "Running with a different city" above. Startup-time only
      (a CLI argument), not a runtime switch while playing, see the async item right below, still open
- [ ] Async network strategy: still blocks at startup only (before the render loop begins). The city
      picker answers "pick a different city" but not "switch cities without restarting", that would
      need actual background fetch + cache, not a bigger blocking call
- [x] Real footprint polygons (and multipolygon/relation buildings), done in the 2026-12-07 rework
- [ ] Real street *polygons* (actual road surface shape) rather than a distance-to-centreline-plus-
      width approximation, good enough for now, but doesn't handle real intersections' actual paved
      area or curves precisely
- [x] Moving vehicles along the road graph (2026-12-07); pedestrians still open
- [x] `drawille`, added (2026-09-17) for the full-screen map overview, see above. The main
      first-person view now has six blitters (2026-12-07); the wireframe view lives in terminal-vertex-city
- [x] Visual polish, building-shape fidelity, and movement/camera feel: the 2026-12-07 rework

## Status

2026-12-07: moved to `demos/` and reworked as described in "How it draws":
real footprints and multipolygons, the grid ray tracer, the baked ground,
linear shading with real sun and shadows, Calm's passes on every core, six
blitters with AAlib-style ASCII as the default, moving traffic, inertia
movement, cached and validated Overpass loading. Live data layers (Phase 4)
are still not started; `../terminal-vertex-city` builds on this engine.

## Release and catalog

In the catalog as `terminal-ascii-city` (kind `art`, `hub/catalog/terminal-ascii-city.toml` and
`.md`, preview in `hub/site/casts/`). `.github/workflows/release.yml`
builds six targets on a `*-av.*` tag (static musl Linux in Alpine, macOS,
Windows MSVC) into a GitHub release with SHA256SUMS; first tag v0.2.0-av.1.
Local static build as the workflow does it:
`docker run --rm -v "$PWD":/src -w /src -e CARGO_TARGET_DIR=/src/target-musl rust:1-alpine sh -c 'apk add musl-dev && cargo build --release --locked'`.
Preview: `asciiverse/record-preview.sh target-musl/release/terminal-ascii-city asciiverse/terminal-ascii-city.cast`
(100x30, 28 s, 20 fps; uses the cached Manhattan extract), then copy the cast
to `hub/site/casts/`.
