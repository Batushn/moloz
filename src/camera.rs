//! A first-person style camera described by position, yaw and pitch.

use glam::{Mat4, Vec2, Vec3};

#[derive(Clone, Debug)]
pub struct Camera {
    pub pos: Vec3,
    /// Degrees around the up axis. 0 looks down -Z, 90 looks down -X.
    pub yaw: f32,
    /// Degrees up (+) or down (-), clamped to ±89 when building matrices.
    pub pitch: f32,
    /// Degrees of tilt around the view direction (positive leans right). Head bob and leaning.
    pub roll: f32,
    /// Vertical field of view in degrees.
    pub fov: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self { pos: Vec3::new(0.0, 2.0, 8.0), yaw: 0.0, pitch: 0.0, roll: 0.0, fov: 70.0, near: 0.05, far: 1000.0 }
    }
}

impl Camera {
    pub fn forward(&self) -> Vec3 {
        let (yaw, pitch) = (self.yaw.to_radians(), self.pitch.clamp(-89.0, 89.0).to_radians());
        Vec3::new(-yaw.sin() * pitch.cos(), pitch.sin(), -yaw.cos() * pitch.cos())
    }

    pub fn right(&self) -> Vec3 {
        self.forward().cross(Vec3::Y).normalize()
    }

    /// Points the camera at a world position.
    pub fn look_at(&mut self, target: Vec3) {
        let d = (target - self.pos).normalize_or(Vec3::NEG_Z);
        self.yaw = (-d.x).atan2(-d.z).to_degrees();
        self.pitch = d.y.asin().to_degrees();
    }

    /// The world-space ray under a screen position: `(origin, direction)`.
    /// `cursor` and `screen` are in real pixels.
    pub fn ray(&self, cursor: Vec2, screen: Vec2) -> (Vec3, Vec3) {
        let ndc = Vec2::new(cursor.x / screen.x * 2.0 - 1.0, 1.0 - cursor.y / screen.y * 2.0);
        let far = self.view_proj(screen.x / screen.y).inverse().project_point3(ndc.extend(1.0));
        (self.pos, (far - self.pos).normalize())
    }

    /// Where a world position lands on screen, in real pixels. `None` when it is behind the camera.
    pub fn project(&self, world: Vec3, screen: Vec2) -> Option<Vec2> {
        let clip = self.view_proj(screen.x / screen.y) * world.extend(1.0);
        (clip.w > 0.01).then(|| Vec2::new((clip.x / clip.w * 0.5 + 0.5) * screen.x, (0.5 - clip.y / clip.w * 0.5) * screen.y))
    }

    #[allow(deprecated)] // the replacement glam::camera API is not stable across versions yet
    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        let fwd = self.forward();
        let up = if self.roll != 0.0 { glam::Quat::from_axis_angle(fwd, self.roll.to_radians()) * Vec3::Y } else { Vec3::Y };
        let view = Mat4::look_to_rh(self.pos, fwd, up);
        Mat4::perspective_rh(self.fov.to_radians(), aspect, self.near, self.far) * view
    }
}
