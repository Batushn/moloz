//! Things that happened in the world, for games to react to (sounds, score, quests):
//!
//! ```ignore
//! for ev in engine.world.take_events() {
//!     match ev {
//!         Event::Explosion { at, .. } => play_boom(at),
//!         Event::Collapsed { body } => score += 10,
//!         _ => {}
//!     }
//! }
//! ```
//!
//! The queue keeps the latest `MAX_EVENTS`; a game that never reads it loses nothing else.

use crate::joints::JointId;
use crate::trigger::TriggerId;
use crate::world::{BodyId, World};
use glam::Vec3;

pub const MAX_EVENTS: usize = 1024;
/// Length of the audio system's event queue.
pub const MAX_SOUND_EVENTS: usize = 256;

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// `World::blast` went off.
    Explosion { at: Vec3, radius: f32 },
    /// Voxels were destroyed by a carve, impact, blast or fire.
    Carved { at: Vec3, removed: usize },
    /// A static body lost its support or was overloaded and is now falling.
    Collapsed { body: BodyId },
    /// A piece started bending on a plastic hinge.
    Bent { body: BodyId },
    /// A body took damage from being hit (`power` 0..~1).
    Impact { body: BodyId, at: Vec3, power: f32 },
    /// A joint was torn apart (too much force) or lost one of its bodies.
    JointBroke { joint: JointId },
    TriggerEnter { trigger: TriggerId, body: BodyId },
    TriggerExit { trigger: TriggerId, body: BodyId },
    /// A fire started burning at a point.
    Ignited { at: Vec3 },
    /// Lightning struck at `at`, `distance` metres from the player: play thunder after
    /// `distance / 343` seconds.
    Lightning { at: Vec3, distance: f32 },
    /// Posted by game code with `World::post_event`.
    Custom { name: String, value: String },
}

impl World {
    /// Adds an event to the queue (oldest dropped past `MAX_EVENTS`).
    pub fn post(&mut self, event: Event) {
        if self.events.len() >= MAX_EVENTS {
            self.events.remove(0);
        }
        // The audio system's own copy (sounds of impacts, blasts, thunder), short and lossy.
        if !matches!(event, Event::TriggerEnter { .. } | Event::TriggerExit { .. } | Event::Custom { .. }) {
            if self.sound_events.len() >= MAX_SOUND_EVENTS {
                self.sound_events.remove(0);
            }
            self.sound_events.push(event.clone());
        }
        self.events.push(event);
    }

    /// Events not yet turned into sounds (drained by `Audio::update`).
    pub fn take_sound_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.sound_events)
    }

    /// Posts a custom event, e.g. `post_event("door", "opened")`.
    pub fn post_event(&mut self, name: &str, value: &str) {
        self.post(Event::Custom { name: name.into(), value: value.into() });
    }

    /// Everything that happened since the last call, oldest first.
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// Looks at the queue without emptying it.
    pub fn events(&self) -> &[Event] {
        &self.events
    }
}
