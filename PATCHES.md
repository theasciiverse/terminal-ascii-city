# Changes from upstream

This is the Asciiverse port of Christopher Davis's ASCII City 2
(github.com/tweakyourpc/ascii-city-2), a first-person ASCII walk through a
real OpenStreetMap city in a browser canvas. Nothing of the JavaScript is
shipped: `terminal-ascii-city` is a new program in Rust (Ratatui,
crossterm) that follows the original's design and keeps its data and
numbers where they matter. MIT License (`LICENSE`), like the original.

## Kept from the original

- The Overpass query (buildings, highways, signal nodes, water, parks,
  trees, place names), the city presets (Manhattan, Tokyo, London, Paris,
  demo) and the equirectangular projection with its constants
  (`osm.js`).
- Height from `height`, `building:height` and `building:levels`; the
  material classes from the building tags (`osm.js`).
- The directed road graph keyed by shared OSM node ids, one-way handling,
  and the signal approach groups (`roadgraph.js`).
- The signal timing: a 32 s cycle, 12 s green, 3 s amber, 1 s all red per
  direction, offset per junction (`traffic-signals.js`).
- The sun's position from the low-precision almanac (`astro.js`).

## Different in the terminal

- Drawn by ray tracing building footprints (rings and multipolygons) through
  a grid, with the ground baked into a raster, shaded in linear light under
  the real sun with shadows, and turned into ASCII by matching each 2x4 cell
  against glyph shapes (AAlib style). Block characters and braille are a key
  away.
- While the camera moves it draws one sample a pixel at whatever resolution
  keeps up; when it stops, the full resolution and then up to eight
  jittered samples, on every core (as Calm and XaoS do).
- Signal nodes under 18 m apart are one junction, so a crossing mapped as
  several nodes runs one cycle and gets one set of poles.
- Street lamps are placed every 26 m along drivable streets, and street
  trees planted where the map has few: neither is fetched.
- Cars drive the road graph on the right, keep their distance and stop at
  red; there are no pedestrians.
- No live data layers (aircraft, earthquakes, cameras, radio, weather), no
  proxy: the map is fetched straight from Overpass and cached on disk.
- A full-screen braille map (`m`) with zoom and click to travel, a minimap,
  street and building names (`t`), and a sun that can be moved an hour at a
  time.
