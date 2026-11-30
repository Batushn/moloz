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

    /// Slides the camera (keeping its direction) just enough that `p` sits inside the
    /// frame's safe area — a guarantee for follow cameras that the player never leaves the
    /// picture, whatever the framing asked for. `safe` is the share of the half-width and
    /// half-height `p` may use (0.6 = the middle 60%). `aspect` is the screen's width/height;
    /// `letterbox` the cinema bars' ratio (0 = none). Returns the shift.
    pub fn keep_in_view(&mut self, p: Vec3, aspect: f32, letterbox: f32, safe: Vec2) -> Vec3 {
        let f = self.forward();
        let r = self.right();
        let u = r.cross(f);
        let d = p - self.pos;
        let depth = d.dot(f);
        if depth < 0.1 {
            return Vec3::ZERO;
        }
        let visible = if letterbox > 0.0 { (aspect / letterbox).min(1.0) } else { 1.0 };
        let half_y = depth * (self.fov.to_radians() * 0.5).tan() * visible;
        let half_x = depth * (self.fov.to_radians() * 0.5).tan() * aspect;
        let (x, y) = (d.dot(r), d.dot(u));
        let (lx, ly) = (half_x * safe.x, half_y * safe.y);
        let shift = r * (x - x.clamp(-lx, lx)) + u * (y - y.clamp(-ly, ly));
        self.pos += shift;
        shift
    }

    #[allow(deprecated)] // the replacement glam::camera API is not stable across versions yet
    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        let fwd = self.forward();
        let up = if self.roll != 0.0 { glam::Quat::from_axis_angle(fwd, self.roll.to_radians()) * Vec3::Y } else { Vec3::Y };
        let view = Mat4::look_to_rh(self.pos, fwd, up);
        Mat4::perspective_rh(self.fov.to_radians(), aspect, self.near, self.far) * view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_in_view_brings_a_point_into_the_safe_area() {
        let mut c = Camera { pos: Vec3::new(0.0, 2.0, 10.0), fov: 30.0, ..Camera::default() };
        let p = Vec3::new(9.0, -3.0, 0.0); // far right and low, off screen
        c.keep_in_view(p, 16.0 / 9.0, 2.39, Vec2::splat(0.6));
        let s = c.project(p, Vec2::new(1600.0, 900.0)).expect("in front");
        let band = 900.0 * (16.0 / 9.0) / 2.39;
        assert!(s.x > 1600.0 * 0.2 - 1.0 && s.x < 1600.0 * 0.8 + 1.0, "{s}");
        assert!((s.y - 450.0).abs() <= band * 0.5 * 0.6 + 1.0, "{s}");
        // A point already inside does not move the camera.
        let before = c.pos;
        c.keep_in_view(Vec3::new(c.pos.x, c.pos.y, 0.0), 16.0 / 9.0, 2.39, Vec2::splat(0.6));
        assert!((c.pos - before).length() < 1e-5);
    }
}
