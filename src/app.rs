use crossterm::event::{KeyCode, KeyEvent};
use log::debug;

use crate::camera::{Camera, EYE_HEIGHT};
use crate::math::Vec3;
use crate::world::World;

const MOVE_STEP: f64 = 1.0;
const TURN_STEP: f64 = 0.08;
const PITCH_LIMIT: f64 = std::f64::consts::FRAC_PI_2 * 0.9;

pub struct App {
    pub camera: Camera,
    pub world: World,
    pub running: bool,
}

impl App {
    pub fn new(seed: u64) -> Self {
        let world = World::new(seed);
        let camera = Camera::new(Vec3::new(0.0, EYE_HEIGHT, 0.0), 0.0, 0.0, 70.0, 1.0);
        debug!("world generated: seed={seed} buildings={}", world.buildings.len());
        App {
            camera,
            world,
            running: true,
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) {
        debug!("key event: {:?}", key.code);
        let flat_view = Vec3::new(self.camera.yaw.cos(), 0.0, self.camera.yaw.sin());
        let right = Vec3::new(self.camera.right.x, 0.0, self.camera.right.z).normalize();

        match key.code {
            KeyCode::Char('w') | KeyCode::Up => self.camera.pos = self.camera.pos + flat_view * MOVE_STEP,
            KeyCode::Char('s') | KeyCode::Down => self.camera.pos = self.camera.pos - flat_view * MOVE_STEP,
            KeyCode::Char('a') => self.camera.pos = self.camera.pos - right * MOVE_STEP,
            KeyCode::Char('d') => self.camera.pos = self.camera.pos + right * MOVE_STEP,
            KeyCode::Char('j') | KeyCode::Left => self.camera.yaw -= TURN_STEP,
            KeyCode::Char('l') | KeyCode::Right => self.camera.yaw += TURN_STEP,
            KeyCode::Char('i') => {
                self.camera.pitch = (self.camera.pitch + TURN_STEP).min(PITCH_LIMIT)
            }
            KeyCode::Char('k') => {
                self.camera.pitch = (self.camera.pitch - TURN_STEP).max(-PITCH_LIMIT)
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
