use crate::math::Vec3;

/// First-person pinhole camera. Same projection shape as terminal-orbit's
/// `renderer/projection.rs`: yaw/pitch derived basis, FOV scale, per-cell ray
/// direction generation for a raycast render pass (no projecting points here,
/// v1 only ever casts rays outward per screen cell).
pub struct Camera {
    pub pos: Vec3,
    pub yaw: f64,
    pub pitch: f64,
    pub view: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    /// 1 / tan(half-fov) — maps the vertical half-FOV to NDC +-1.
    pub fov_scale: f64,
    pub aspect: f64,
}

/// Eye height above the ground plane, in world units (loosely metres).
pub const EYE_HEIGHT: f64 = 1.7;

impl Camera {
    pub fn new(pos: Vec3, yaw: f64, pitch: f64, fov_deg: f64, aspect: f64) -> Self {
        let mut cam = Camera {
            pos,
            yaw,
            pitch,
            view: Vec3::new(1.0, 0.0, 0.0),
            right: Vec3::new(0.0, 0.0, 1.0),
            up: Vec3::new(0.0, 1.0, 0.0),
            fov_scale: 1.0 / (fov_deg.to_radians() * 0.5).tan(),
            aspect,
        };
        cam.rebuild_basis();
        cam
    }

    /// Recompute view/right/up from yaw (about world +Y) and pitch (about the
    /// resulting right axis). Call after changing yaw/pitch.
    pub fn rebuild_basis(&mut self) {
        let world_up = Vec3::new(0.0, 1.0, 0.0);
        let flat_view = Vec3::new(self.yaw.cos(), 0.0, self.yaw.sin());
        let right = flat_view.cross(world_up).normalize();
        let view = flat_view.rotate_about(right, self.pitch).normalize();
        let up = right.cross(view).normalize();
        self.view = view;
        self.right = right;
        self.up = up;
    }

    /// World-space ray direction for a screen cell at normalized device
    /// coordinates in [-1, 1] (x right, y up). Mirrors the per-cell raycast
    /// ray-direction formula terminal-orbit uses in `render_planets_textured`.
    pub fn ray_dir(&self, ndc_x: f64, ndc_y: f64) -> Vec3 {
        (self.view
            + self.right * (ndc_x * self.aspect / self.fov_scale)
            + self.up * (ndc_y / self.fov_scale))
            .normalize()
    }

    /// Inverse of `ray_dir`: project a world point to normalized device
    /// coordinates, for placing a sprite (a traffic light, a street lamp) at
    /// its real 3D position rather than raycasting outward. `None` if the
    /// point is behind the camera or outside the FOV. Same shape as
    /// terminal-orbit's `Camera::project_dp`.
    pub fn project_point(&self, world_pos: Vec3) -> Option<(f64, f64)> {
        let dp = world_pos - self.pos;
        let z = dp.dot(self.view);
        if z <= 0.05 {
            return None;
        }
        let x_ndc = dp.dot(self.right) / z * self.fov_scale / self.aspect;
        let y_ndc = dp.dot(self.up) / z * self.fov_scale;
        if !(-1.0..=1.0).contains(&x_ndc) || !(-1.0..=1.0).contains(&y_ndc) {
            return None;
        }
        Some((x_ndc, y_ndc))
    }
}
