//! Keyboard and mouse state for the current frame.

use glam::Vec2;
use std::collections::HashSet;
pub use winit::keyboard::KeyCode as Key;

/// Mouse buttons as indices into [`Input::mouse`] / [`Input::mouse_pressed`].
pub const MOUSE_LEFT: usize = 0;
pub const MOUSE_RIGHT: usize = 1;
pub const MOUSE_MIDDLE: usize = 2;

#[derive(Default)]
pub struct Input {
    held: HashSet<Key>,
    pressed: HashSet<Key>,
    mouse_held: [bool; 3],
    mouse_pressed: [bool; 3],
    /// Mouse movement this frame in pixels.
    pub mouse_delta: Vec2,
    /// Cursor position in real pixels from the window's top-left corner.
    pub cursor: Vec2,
    /// Scroll wheel movement this frame, in lines.
    pub scroll: f32,
    /// True while the window has grabbed the cursor (click to grab, Escape to release).
    pub captured: bool,
}

impl Input {
    /// True while the key is down.
    pub fn key(&self, key: Key) -> bool {
        self.held.contains(&key)
    }

    /// True only on the frame the key went down.
    pub fn key_pressed(&self, key: Key) -> bool {
        self.pressed.contains(&key)
    }

    pub fn mouse(&self, button: usize) -> bool {
        self.mouse_held[button]
    }

    pub fn mouse_pressed(&self, button: usize) -> bool {
        self.mouse_pressed[button]
    }

    /// -1, 0 or +1 depending on which of two keys is held.
    pub fn axis(&self, negative: Key, positive: Key) -> f32 {
        self.key(positive) as i32 as f32 - self.key(negative) as i32 as f32
    }

    pub fn set_key(&mut self, key: Key, down: bool) {
        if down {
            if self.held.insert(key) {
                self.pressed.insert(key);
            }
        } else {
            self.held.remove(&key);
        }
    }

    pub fn set_mouse(&mut self, button: usize, down: bool) {
        self.mouse_pressed[button] |= down && !self.mouse_held[button];
        self.mouse_held[button] = down;
    }

    pub fn end_frame(&mut self) {
        self.pressed.clear();
        self.mouse_pressed = [false; 3];
        self.mouse_delta = Vec2::ZERO;
        self.scroll = 0.0;
    }
}
