use crossterm::event::{KeyCode, KeyEvent};
use log::{debug, warn};

use crate::camera::{Camera, EYE_HEIGHT};
use crate::math::Vec3;
use crate::osm;
use crate::world::World;

const MOVE_STEP: f64 = 1.0;
const TURN_STEP: f64 = 0.08;
const PITCH_LIMIT: f64 = std::f64::consts::FRAC_PI_2 * 0.9;

/// Reject a move that would land inside (or within `world::PLAYER_RADIUS` of)
/// a building's footprint. XZ only — eye height is always below any
/// building's base, so Y never needs checking.
fn try_move(world: &World, pos: Vec3, delta: Vec3) -> Vec3 {
    let candidate = pos + delta;
    if world.point_in_building(candidate.x, candidate.z, crate::world::PLAYER_RADIUS) {
        pos
    } else {
        candidate
    }
}

pub struct App {
    pub camera: Camera,
    pub world: World,
    pub running: bool,
    /// Street/building name labels, off by default to avoid cluttering the
    /// view — toggled with `N`, same key `ascii-city-2`'s own controls table
    /// uses for "Toggle street signs".
    pub show_labels: bool,
    /// Full-screen map overview vs. the normal first-person view — toggled
    /// with `M`. User request, 2026-09-17: "a full map overview a la
    /// mapscii... at a high resolution." Movement keys keep working while
    /// it's up (the player marker moves live), same as a real GPS view.
    pub show_map: bool,
    /// Map zoom: `None` fits the whole loaded extent (the original overview);
    /// `Some(radius_metres)` is a local view centred on the camera. Added
    /// after user feedback that the whole-extent view wasn't "recognizable on
    /// a house orientation basis" — at whole-city scale a house is a dot or
    /// two, not a shape you can match to real life. `[`/`]` zoom out/in.
    pub map_zoom_m: Option<f64>,
}

impl App {
    /// `city` comes from `osm::resolve_city` (a CLI argument — preset name,
    /// "lat,lon", or explicit bbox; see CLAUDE.md and the city-picker user
    /// request, 2026-09-17). `CitySelection::Procedural` is an explicit
    /// choice and skips Overpass entirely; a bbox is tried first and falls
    /// back to the infinite procedural placeholder on any fetch/parse
    /// failure, same resilience philosophy `overpass.js` documents ("press P
    /// for the procedural city") rather than a hard failure to launch.
    pub fn new(seed: u64, city: osm::CitySelection) -> Self {
        let (world, spawn) = match city {
            osm::CitySelection::Procedural => {
                debug!("osm: procedural city explicitly selected, skipping Overpass");
                (World::new(seed), Vec3::new(0.0, EYE_HEIGHT, 0.0))
            }
            osm::CitySelection::Bbox(bbox, label) => match osm::load_city(bbox) {
                Ok(city) if !city.buildings.is_empty() => {
                    debug!("osm: loaded {} buildings for {label}", city.buildings.len());
                    let spawn = osm::find_open_spawn(&city.buildings);
                    (
                        World::from_osm(
                            city.buildings,
                            city.roads,
                            city.lamps,
                            city.green_areas,
                            city.trees,
                            city.places,
                            city.road_graph,
                            city.lat0,
                            city.lon0,
                        ),
                        spawn,
                    )
                }
                Ok(_) => {
                    warn!("osm: {label} query returned no buildings, falling back to procedural");
                    (World::new(seed), Vec3::new(0.0, EYE_HEIGHT, 0.0))
                }
                Err(e) => {
                    warn!("osm: could not load {label} ({e}), falling back to procedural");
                    (World::new(seed), Vec3::new(0.0, EYE_HEIGHT, 0.0))
                }
            },
        };
        let camera = Camera::new(spawn, 0.0, 0.0, 70.0, 1.0);
        debug!("world ready: procedural={} buildings={}", world.procedural, world.buildings.len());
        App {
            camera,
            world,
            running: true,
            show_labels: false,
            show_map: false,
            map_zoom_m: None,
        }
    }

    /// Click-to-travel from the map view (user request, 2026-09-17: "click
    /// here with a mouse, and I am dropped in the place"). Declines the
    /// travel rather than dropping the camera inside a wall if the clicked
    /// point falls inside a building's footprint — same clearance
    /// `try_move`/`find_open_spawn` already enforce, just checked once here
    /// instead of incrementally.
    pub fn travel_to(&mut self, world_x: f64, world_z: f64) {
        if self.world.point_in_building(world_x, world_z, crate::world::PLAYER_RADIUS) {
            debug!("travel_to: ({world_x:.1},{world_z:.1}) is inside a building, ignoring click");
            return;
        }
        self.camera.pos.x = world_x;
        self.camera.pos.z = world_z;
        self.show_map = false;
        self.world.regenerate_near(self.camera.pos);
        debug!("travelled to ({world_x:.1},{world_z:.1})");
    }

    pub fn on_key(&mut self, key: KeyEvent) {
        debug!("key event: {:?}", key.code);
        let flat_view = Vec3::new(self.camera.yaw.cos(), 0.0, self.camera.yaw.sin());
        let right = Vec3::new(self.camera.right.x, 0.0, self.camera.right.z).normalize();

        match key.code {
            KeyCode::Char('w') | KeyCode::Up => self.camera.pos = try_move(&self.world, self.camera.pos, flat_view * MOVE_STEP),
            KeyCode::Char('s') | KeyCode::Down => self.camera.pos = try_move(&self.world, self.camera.pos, flat_view * -MOVE_STEP),
            KeyCode::Char('a') => self.camera.pos = try_move(&self.world, self.camera.pos, right * -MOVE_STEP),
            KeyCode::Char('d') => self.camera.pos = try_move(&self.world, self.camera.pos, right * MOVE_STEP),
            KeyCode::Char('j') | KeyCode::Left => self.camera.yaw -= TURN_STEP,
            KeyCode::Char('l') | KeyCode::Right => self.camera.yaw += TURN_STEP,
            KeyCode::Char('i') => {
                self.camera.pitch = (self.camera.pitch + TURN_STEP).min(PITCH_LIMIT)
            }
            KeyCode::Char('k') => {
                self.camera.pitch = (self.camera.pitch - TURN_STEP).max(-PITCH_LIMIT)
            }
            KeyCode::Char('n') => {
                self.show_labels = !self.show_labels;
                debug!("labels toggled: {}", self.show_labels);
            }
            KeyCode::Char('m') => {
                self.show_map = !self.show_map;
                debug!("map overview toggled: {}", self.show_map);
            }
            KeyCode::Char(']') => {
                // First press zooms in from the whole-extent overview to a
                // ~240m local radius (roughly a few blocks); each further
                // press halves it, down to a 15m floor.
                self.map_zoom_m = Some((self.map_zoom_m.unwrap_or(240.0) * 0.6).max(15.0));
                debug!("map zoom in: {:?}", self.map_zoom_m);
            }
            KeyCode::Char('[') => {
                // Past ~3km, "zoomed out" and "whole extent" are the same
                // thing for anything this project loads, so snap back to the
                // overview instead of a pointlessly large local radius.
                self.map_zoom_m = self.map_zoom_m.and_then(|r| {
                    let next = r / 0.6;
                    (next < 3000.0).then_some(next)
                });
                debug!("map zoom out: {:?}", self.map_zoom_m);
            }
            KeyCode::Char('q') | KeyCode::Esc => {
                debug!("quit requested");
                self.running = false;
            }
            _ => {}
        }

        self.camera.rebuild_basis();
        self.world.regenerate_near(self.camera.pos);
    }
}
