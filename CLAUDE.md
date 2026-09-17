# terminal-ascii-city

A Rust TUI port of ASCII City 2, a browser-based first-person ASCII city walker/flyer by
tweakyourpc. Rust + Ratatui + Drawille.

## What this is

The source is [tweakyourpc/ascii-city-2](https://github.com/tweakyourpc/ascii-city-2) (MIT), a
static JS/canvas app: walk or fly a real OpenStreetMap city or a deterministic procedural skyline,
with a directed street graph (cars keep lanes, obey signal phasing), real-timezone day/night, and
live data layers (ADS-B aircraft, USGS earthquakes, DeFlock ALPR cameras, Radio Browser stations,
weather). This project replaces the canvas/CORS-bound browser stack with a native terminal
renderer and direct HTTP clients — a native app has no CORS restriction at all, so the Cloudflare
Worker proxy the original needs for aircraft/ALPR just disappears; those calls go straight out.

**Why:** it's a genuinely good fit for a terminal, an ASCII rendering style stuck inside a browser
canvas tag, when the actual hard part (first-person 3D-in-a-terminal) is already proven out
elsewhere in this catalog. See "Prior art" below — nobody has actually built this combination yet.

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

## Rendering architecture (reused from terminal-orbit, not invented fresh)

`games/terminal-orbit/src/renderer/` already proves the exact split this needs:

- **`drawille` braille canvas** (`canvas.rs`) for wireframe/edge line art at 2×4 sub-cell dot
  resolution — used there for ship models and planet LOD wireframes; here for street/building edge
  outlines and (later, in vertex-city) the dedicated Wireframe mode.
- **Per-terminal-cell raycasting** (`hud/panels.rs::render_planets_textured`) for solid surfaces:
  one ray per character cell against world geometry, Lambert diffuse shading from a real sun
  direction, colored block glyph written straight into the ratatui `Buffer`. There, the geometry is
  spheres; here it's extruded building footprints, ground plane, and sky.
- **One shared `Camera`** (`projection.rs`): pinhole projection, FOV/aspect, near-plane clipping,
  first-person and third-person variants, direction-only projection for parallax-free elements
  (stars there, distant skyline haze here).
- **ASCII mode specifically** (this project's only render mode for v1) is a small variant of the
  same raycast pass: map the per-cell brightness value to a luminance ramp (` .:-=+*#%@`-style)
  instead of RGB, skip the texture sample. Confirmed cheap and proven twice independently by
  prior-art research (Inkapa's Go raycaster, KGBos/astra's Python one) before writing any of this.

## Key source files (original JS, actually read — see terminal-orbit's own CLAUDE.md for precedent)

Cloned to `/tmp/ascii-city-2-src` and read for the pieces Phase 2/3 actually need, not just the
README. Numbers below are load-bearing constants and formulas confirmed from the source itself.

| File | Role |
|---|---|
| `src/world/overpass.js` | Overpass client. Query text at `buildQuery()`: `nwr["building"]`, `way["highway"]`, `node["highway"="traffic_signals"]` for the core layer; water/parks and named POIs as separate best-effort layers. `MAX_BBOX_DEG2 = 0.0006` (~2km side) hard cap. `PRESETS` gives ready bboxes (Manhattan Midtown, Tokyo Shinjuku, London City, Paris Louvre, a "Demo City" offline fixture) — worth reusing directly for v1's hardcoded demo city. Endpoint list has real fallback/health-tracking logic (sticky-good via localStorage, cooldown on 429/503/504) — not needed verbatim (no CORS/browser quota pressure natively) but the endpoint list and bbox-too-large error message are worth keeping. |
| `src/world/osm.js` | `makeProjection()`: equirectangular about the bbox centre, `M_PER_DEG_LAT = 110540`, `M_PER_DEG_LON = 111320 * cos(lat0)`. `heightOfCells()`: `height`/`building:height` tag wins, else `building:levels` (+ `roof:levels`) × `FLOOR_H` (1.35 cells/storey), else a 3-level default. `materialOf()`: regex over `building`/`material`/`building:colour` tags into a 6-way material enum (stone/glass/brick/concrete/metal/wood) — direct replacement for my current `world.rs::palette()` random-hash tones. `OsmWorld` class itself (the actual rasterization loop, ~700 lines) not yet read in full — that's the real Phase 2 work. |
| `src/world/roadgraph.js` | `buildRoadGraph()` — directed graph keyed on OSM shared node ids (not geometric crossings, so bridges/tunnels correctly don't connect), one-way handling, junction/signal-junction extraction with alternating approach groups. Pure functions, no DOM — this is a near-direct Rust port, not a rewrite. |
| `src/traffic-signals.js` | The actual signal timing formula: 32s cycle, 12s green / 3s amber / 1s all-red per direction, offset by junction id so the city doesn't blink in unison. Trivial and exact — port verbatim (`signalState()`). |
| `src/astro.js` | Real solar position: `julianDay()`, `sunPos()` (apparent RA/dec, low-precision-almanac accuracy), `lst()` (local sidereal time), `altAz()` (equatorial → horizontal given lat/lon). This is what "real astronomically correct sun position" in this project's own scope actually means — port these four functions rather than reaching for a generic solar-position crate, to stay behaviourally identical to upstream. |
| `src/planets.js` | Moon/naked-eye-planet positions (Schlyter low-precision orbital elements) — out of scope for this project's v1 (no sky-object rendering planned yet), noted for `terminal-vertex-city` or a later pass. |

Not yet read: `src/world/streets.js`/`procedural.js` (the non-OSM procedural-city path, parallel to
my placeholder generator), `src/agents.js` (pedestrian/vehicle AI), `src/render/raycaster.js` (their
renderer — architecturally different from the terminal-orbit-derived one here, read for ideas only,
not for porting). Read these before implementing whichever phase needs them, same discipline as
above, not from memory of the README.

## Live data (all direct HTTP, no proxy needed)

- **OSM streets/buildings**: Overpass API query by bounding box; consider depending on or at least
  studying `psmux/TerminalMap` (Rust, MIT, crates.io) for the vector-tile parsing/caching pipeline
  rather than writing OSM ingestion from scratch — it already solves "real OSM data as
  braille/ASCII in a terminal," just as a flat 2D pannable map rather than a walkable 3D scene.
- **ADS-B aircraft**: adsb.lol / adsb.fi / OpenSky, tried in order (mirrors the original's Worker
  fallback logic, just without needing a Worker).
- **Earthquakes**: USGS feed. **ALPR cameras**: DeFlock. **Radio**: Radio Browser, position-queried,
  150 km locality boundary, matching the original's UX.
- **Day/night**: `chrono-tz` for the real IANA timezone + DST of whatever city is loaded.

## Design notes

- `reqwest` (blocking or async off the render thread — don't stall the frame loop on network),
  `serde` for API payloads, `chrono-tz` for solar/timezone math.
- Traffic-signal phasing and the directed street graph are pure logic ported from the original's
  approach (shared node IDs, one-way/access restrictions preserved) — genuinely portable regardless
  of renderer.
- Session logging via `log` + `env_logger` per the catalog convention: raw input at receipt, every
  state transition (render-mode changes, layer toggles, city load), periodic position/heading
  snapshot.
- Naming: kept `terminal-` prefixed rather than bare `ascii-city`/`asciicity` — that name space is
  surprisingly crowded (the original's own now-superseded repo, `Inkapa/terminal-ascii-city`,
  a published `asciicity` crate on crates.io, `Alchemy86/AsciiWorldEngine`'s installed binary name).
  See "Prior art" for the full picture.

## Prior art (checked before writing any of this)

Surveyed everyone who has built "walkable ASCII city in a terminal": Inkapa (Go/bubbletea),
chimenkamp (Python/curses), KGBos/astra (Python), vonglurt/ascitty (Rust, MIT), Alchemy86's
AsciiWorldEngine (Rust, **PolyForm Noncommercial — do not build on this one commercially without
Aaron Gibson's permission**), drax-xard/anyplace (Rust, migrated *off* the terminal to a GPU
window). Every single one is a seeded procedural/fictional city with no live data. Checked forks of
`ascii-city`, `ascii-city-2`, and `vertex-city` directly too — none go terminal. The actual
combination (real OSM geometry + live data layers + true terminal rendering) is confirmed open.
`psmux/TerminalMap` is the closest relative technically (real OSM in braille/ASCII, MIT) but is a
2D map viewer, not a first-person walker.

## Controls (current)

| Key | Action |
|-----|--------|
| W/A/S/D | Move forward/back, strafe left/right |
| J/L | Turn left/right (yaw) |
| I/K | Look up/down (pitch) |
| Q / Esc | Quit |

## Implementation phases

### Phase 0 — Math kernel ✓ DONE
`math.rs`: `Vec3`, `rotate_about` (Rodrigues), dot/cross/normalize — same shape as terminal-orbit's
`util.c` port, no reason to diverge for the same underlying vector math.

### Phase 1 — Terminal window, camera, placeholder raycast ✓ DONE
`camera.rs` (yaw/pitch pinhole projection, per-cell ray direction), `world.rs` (placeholder
procedural city — a deterministic grid of box buildings standing in for real OSM footprints, ground
plane with a street/sidewalk band pattern), `renderer.rs` (per-cell ray-AABB/ray-plane cast, Lambert
diffuse from a fixed sun direction, luminance-ramp glyph selection using the *lit material's*
perceptual luma so different surfaces actually read as different characters, not just different
colours), `app.rs` + `main.rs` (crossterm raw-mode loop, ~30fps, WASD/turn input, session logging
per the catalog convention — raw key events, quit transition, a position/heading snapshot every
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
  one-time fixed-origin grid — the city is now unbounded, matching how every other "walkable ASCII
  city" prior-art project already works (Inkapa's Go raycaster, AsciiWorldEngine). The block the
  camera currently stands on is always kept open as a side effect, which also subsumes the original
  spawn-block fix and stands in for real collision detection until real OSM footprints replace this
  placeholder generator.

### Phase 2 — Real OSM ingestion ✓ DONE (buildings only)
`src/osm.rs`: same core Overpass query as `overpass.js` (buildings/streets/signal nodes in one
request), same demo-city bbox, same endpoint fallback list, real header requirements confirmed by
hand with `curl` first (`Content-Type`/`User-Agent`/`Accept` all required — a bare `curl
--data-urlencode` alone gets a 406). `osm::load_demo_city()` fetches, keeps only `building`-tagged
ways (relations/multipolygons not yet handled — logged, skipped), and collapses each real footprint
polygon to its axis-aligned bounding box using `osm.js`'s exact projection constants and
height/material tag logic (see "Key source files"). `App::new` tries this first, falls back to the
Phase 0/1 procedural world on any fetch/parse failure or empty result — same resilience stance
`overpass.js` documents.

Verified against the real service, not just compiled: 1915 buildings fetched for the demo bbox in
~5-8s. That surfaced two real problems only running it caught:

- **Performance**: brute-force per-ray iteration over 1915 buildings would have blown the frame
  budget. `World::buildings_within()` culls to a camera-local candidate list once per frame before
  the per-cell raycast loop — confirmed by measurement (added a `render={ms}` readout to the status
  bar) at ~2.2-2.7ms/frame at 130×40, comfortably inside the 33ms budget.
- **Resilience**: hit a live 504 from the primary mirror mid-testing, then the client hung against a
  secondary mirror that a plain `curl` probe had already shown doesn't respond at all from this
  network — the original 50s per-endpoint timeout meant a ~150s worst case before falling back.
  Cut to an 8s `connect_timeout` / 20s overall timeout per attempt.
- **Collision**: walking into a real building with no collision check traps the camera inside its
  AABB, same failure shape as the original procedural spawn-block bug, just not sidestepped by any
  "current block stays open" trick this time. Added `World::point_in_building()` (used both for
  movement and for `find_open_spawn`). Its first version used a zero-radius point check and still let
  the camera walk flush against a wall (confirmed at 0.28m, which fills the whole FOV with one
  nearby flat, untextured surface — reads on screen as a flat field, easy to mistake for a rendering
  bug rather than "standing 28cm from a wall"). Fixed with `PLAYER_RADIUS` (0.5m) clearance.

Not done from `osm.js` yet: the street/highway ways and signal nodes are fetched but not consumed
(no road graph, no street polygons — ground is still a flat placeholder color in OSM mode), and
multipolygon (relation) buildings are skipped rather than assembled from their member rings. Real
footprint shapes (vs. bounding boxes) also not attempted — see the file-level doc comment on
`osm::load_demo_city` for why that's a deliberate simplification, not an oversight.

### Phase 3 — Traffic graph, signals, real day/night (not started)
Port the directed street graph and signal phasing logic; swap the fixed sun direction for
`chrono-tz`-driven real solar position for the loaded city.

### Phase 4 — Live data layers (not started)
ADS-B, USGS earthquakes, DeFlock, Radio Browser — background-fetched (see open question below on
async strategy), HUD overlay adapted from terminal-orbit's `hud/panels.rs` compositor pattern.

## Open questions / next steps

- [x] Overpass query scope for v1 — hardcoded demo city bbox, done; city-picker still later
- [ ] Async network strategy: Phase 2 blocks at startup only (before the render loop begins), which
      sidesteps rather than answers the original concern — a real city-picker (switching bbox at
      runtime) will need actual background fetch + cache, not a bigger blocking call
- [ ] Traffic-signal phase math and directed graph: port vs. rewrite decision once the source is
      read in full (mirrors terminal-orbit's util.c "port vs rewrite" table) — `overpass.js` already
      fetches the highway ways and signal nodes needed for this, just not consumed yet
- [ ] Real footprint polygons (and multipolygon/relation buildings) instead of bounding boxes —
      `osm::load_demo_city`'s doc comment has the reasoning for deferring this
- [ ] Real street polygons for the ground (currently a flat placeholder color in OSM mode, unlike
      procedural mode's street/sidewalk pattern)
- [ ] `chrono-tz` for real day/night (Phase 3) — not needed yet, sun direction is still fixed
- [ ] `drawille` isn't a dependency yet either — v1 is ASCII-ramp-only per scope; add it when
      street/edge wireframe overlays are actually needed

## Status

Phase 2 implemented and verified against the live Overpass API (2026-09-17): real building
geometry for the demo-city bbox renders, walks, and collides correctly, with graceful fallback to
the Phase 0/1 procedural world if the fetch fails. Three real bugs (frame-budget risk, a resilience
gap against a genuinely dead mirror, and a collision gap) were caught by actually running it against
live data rather than by reading the code, consistent with how Phase 0/1's bugs were found too. Came
up in conversation with Claude, 2026-09-17, after research confirming nobody has actually built the
OSM-plus-live-data combination in a terminal.
