//! Orbit-Kamera: kreist um einen Zielpunkt, Abstand über Zoom, Ziel über Pan.

use std::sync::atomic::{AtomicU32, Ordering};

use glam::{Mat4, Vec3};

use crate::scene::Aabb;

/// Öffnungswinkel neuer Kameras in Grad (Bits eines `f32`, 0 = Standard 45°). Prozessweit,
/// damit auch ein Tab, dessen Import gerade fertig wird, mit der eingestellten Optik
/// framt — der Import weiß nichts von den Einstellungen.
static DEFAULT_FOV_DEGREES: AtomicU32 = AtomicU32::new(0);

/// Öffnungswinkel für alle künftig erzeugten Kameras (Einstellung „Sichtfeld").
pub fn set_default_fov(degrees: f32) {
    DEFAULT_FOV_DEGREES.store(degrees.to_bits(), Ordering::Relaxed);
}

fn default_fov_radians() -> f32 {
    match DEFAULT_FOV_DEGREES.load(Ordering::Relaxed) {
        0 => 45f32.to_radians(),
        bits => f32::from_bits(bits).to_radians(),
    }
}

#[derive(Clone, Copy, Debug)]
pub struct OrbitCamera {
    pub target: Vec3,
    /// Drehung um die Y-Achse, Radiant.
    pub yaw: f32,
    /// Neigung, Radiant. Wird knapp unter ±90° begrenzt, damit look_at nie degeneriert.
    pub pitch: f32,
    pub distance: f32,
    pub fov_y: f32,
    /// Multiplikator für die Zoom-Schrittweite, vom Nutzer per Ctrl+Scroll einstellbar.
    pub zoom_speed: f32,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self {
            target: Vec3::ZERO,
            yaw: -0.6,
            pitch: 0.35,
            distance: 4.0,
            fov_y: default_fov_radians(),
            zoom_speed: 1.0,
        }
    }
}

impl OrbitCamera {
    const PITCH_LIMIT: f32 = 1.55;
    const MIN_DISTANCE: f32 = 1e-4;
    const MAX_DISTANCE: f32 = 1e6;

    /// Neue Kamera in Standardblickrichtung, die die Bounding-Box vollständig zeigt.
    pub fn framing(bounds: &Aabb) -> Self {
        let mut cam = Self::default();
        cam.focus(bounds);
        cam
    }

    /// Framt die Bounding-Box, behält aber Blickrichtung und Zoom-Geschwindigkeit
    /// bei — das ist der Hotkey F.
    pub fn focus(&mut self, bounds: &Aabb) {
        // Die umschließende Kugel muss in den vertikalen Öffnungswinkel passen,
        // mit etwas Luft zum Rand.
        let distance = bounds.radius() / (self.fov_y * 0.5).sin() * 1.1;
        self.target = bounds.center();
        self.distance = distance.clamp(Self::MIN_DISTANCE, Self::MAX_DISTANCE);
    }

    fn direction(&self) -> Vec3 {
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        let (sin_pitch, cos_pitch) = self.pitch.sin_cos();
        Vec3::new(cos_pitch * sin_yaw, sin_pitch, cos_pitch * cos_yaw)
    }

    pub fn eye(&self) -> Vec3 {
        self.target + self.direction() * self.distance
    }

    pub fn view(&self) -> Mat4 {
        glam::camera::rh::view::look_at_mat4(self.eye(), self.target, Vec3::Y)
    }

    pub fn projection(&self, aspect: f32) -> Mat4 {
        // Near/Far relativ zum Abstand, damit sowohl ein 2 cm großes Schmuckstück
        // als auch ein 200 m langes Gebäude ohne Z-Fighting dargestellt werden.
        let near = (self.distance * 0.01).max(1e-3);
        let far = self.distance * 100.0;
        glam::camera::rh::proj::directx::perspective(self.fov_y, aspect.max(1e-3), near, far)
    }

    pub fn right(&self) -> Vec3 {
        Vec3::Y.cross(self.direction()).normalize_or_zero()
    }

    pub fn up(&self) -> Vec3 {
        self.direction().cross(self.right()).normalize_or_zero()
    }

    /// Die Weltachsen X, Y, Z, wie der Bildschirm sie zeigt: je Achse
    /// `[nach rechts, nach unten, zum Betrachter]`. Für das Achsen-Gizmo; die Perspektive
    /// spielt dort keine Rolle, nur die Drehung der Kamera.
    pub fn screen_axes(&self) -> [[f32; 3]; 3] {
        let (right, up, toward) = (self.right(), self.up(), self.direction());
        [Vec3::X, Vec3::Y, Vec3::Z].map(|axis| [axis.dot(right), -axis.dot(up), axis.dot(toward)])
    }

    /// Drag in Bildschirm-Punkten. Ziehen nach rechts dreht die Szene nach rechts.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        const SENSITIVITY: f32 = 0.008;
        self.yaw -= dx * SENSITIVITY;
        self.pitch = (self.pitch + dy * SENSITIVITY).clamp(-Self::PITCH_LIMIT, Self::PITCH_LIMIT);
    }

    /// Drag in Bildschirm-Punkten. Die Szene folgt dem Mauszeiger 1:1 in der Zielebene.
    pub fn pan(&mut self, dx: f32, dy: f32, viewport_height: f32) {
        let world_per_point =
            2.0 * self.distance * (self.fov_y * 0.5).tan() / viewport_height.max(1.0);
        self.target -= self.right() * dx * world_per_point;
        self.target += self.up() * dy * world_per_point;
    }

    /// Scroll-Schritte, positiv = heranzoomen.
    pub fn zoom(&mut self, steps: f32) {
        let factor = (1.0 + 0.12 * self.zoom_speed).powf(-steps);
        self.distance = (self.distance * factor).clamp(Self::MIN_DISTANCE, Self::MAX_DISTANCE);
    }

    pub fn adjust_zoom_speed(&mut self, steps: f32) {
        self.zoom_speed = (self.zoom_speed * 1.25f32.powf(steps)).clamp(0.1, 10.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_axes_follow_the_camera() {
        // Von vorn (Kamera auf +Z, Blick nach −Z): X nach rechts, Y nach oben, Z zum Betrachter.
        let mut camera = OrbitCamera {
            yaw: 0.0,
            pitch: 0.0,
            ..OrbitCamera::default()
        };
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5);
        let [x, y, z] = camera.screen_axes();
        assert!(close(x, [1.0, 0.0, 0.0]), "{x:?}");
        assert!(close(y, [0.0, -1.0, 0.0]), "{y:?}");
        assert!(close(z, [0.0, 0.0, 1.0]), "{z:?}");

        // Kamera auf +X: Z zeigt nach links, X zum Betrachter, Y bleibt oben.
        camera.yaw = std::f32::consts::FRAC_PI_2;
        let [x, y, z] = camera.screen_axes();
        assert!(close(x, [0.0, 0.0, 1.0]), "{x:?}");
        assert!(close(y, [0.0, -1.0, 0.0]), "{y:?}");
        assert!(close(z, [-1.0, 0.0, 0.0]), "{z:?}");

        // Dieselbe Abbildung wie die View-Matrix: rechts und oben stimmen mit ihr überein.
        let camera = OrbitCamera::default();
        let view = camera.view();
        for (axis, on_screen) in [Vec3::X, Vec3::Y, Vec3::Z]
            .into_iter()
            .zip(camera.screen_axes())
        {
            let v = view.transform_vector3(axis);
            assert!(close(on_screen, [v.x, -v.y, v.z]), "{axis:?}");
        }
    }
}
