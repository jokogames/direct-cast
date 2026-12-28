//! Undoing and redoing: the scenes as they were, one step for each finished edit.

use std::time::{Duration, Instant};

use crate::scene::SceneCollection;

const STEPS: usize = 200;
/// Changes that follow each other faster than this are one edit, as when typing.
const PAUSE: Duration = Duration::from_millis(500);

pub struct History {
    past: Vec<SceneCollection>,
    future: Vec<SceneCollection>,
    /// The scenes after the last finished edit.
    now: SceneCollection,
    seen: u64,
    changed: Instant,
}

impl History {
    pub fn new(scenes: &SceneCollection) -> Self {
        Self {
            past: Vec::new(),
            future: Vec::new(),
            now: scenes.clone(),
            seen: scenes.revision,
            changed: Instant::now(),
        }
    }

    /// Looks for finished edits; `busy` while the mouse is making one.
    pub fn follow(&mut self, scenes: &SceneCollection, busy: bool) {
        if scenes.revision != self.seen {
            self.seen = scenes.revision;
            self.changed = Instant::now();
        }
        if self.now.revision != self.seen && !busy && self.changed.elapsed() >= PAUSE {
            self.record(scenes);
        }
    }

    /// Makes what changed since the last step a step.
    pub fn record(&mut self, scenes: &SceneCollection) {
        self.seen = scenes.revision;
        let last = std::mem::replace(&mut self.now, scenes.clone());
        // Going to another scene is not an edit.
        if last.scenes != scenes.scenes || last.canvas != scenes.canvas {
            self.past.push(last);
            self.future.clear();
            if self.past.len() > STEPS {
                self.past.remove(0);
            }
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty() || self.now.revision != self.seen
    }

    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }

    /// Goes one step back; false when there is none.
    pub fn undo(&mut self, scenes: &mut SceneCollection) -> bool {
        self.record(scenes);
        let Some(back) = self.past.pop() else {
            return false;
        };
        self.future.push(std::mem::replace(&mut self.now, back));
        self.restore(scenes);
        true
    }

    pub fn redo(&mut self, scenes: &mut SceneCollection) -> bool {
        self.record(scenes);
        let Some(next) = self.future.pop() else {
            return false;
        };
        self.past.push(std::mem::replace(&mut self.now, next));
        self.restore(scenes);
        true
    }

    fn restore(&mut self, scenes: &mut SceneCollection) {
        self.now.revision = scenes.revision + 1;
        self.seen = self.now.revision;
        // Settings, not edits.
        self.now.transition = scenes.transition;
        self.now.transition_ms = scenes.transition_ms;
        self.now.desk.clone_from(&scenes.desk);
        *scenes = self.now.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rename(scenes: &mut SceneCollection, name: &str) {
        scenes.scenes[0].name = name.into();
        scenes.revision += 1;
    }

    #[test]
    fn steps_go_back_and_forth() {
        let mut scenes = SceneCollection::with_test_scene();
        let mut history = History::new(&scenes);
        assert!(!history.undo(&mut scenes));
        rename(&mut scenes, "a");
        history.record(&scenes);
        rename(&mut scenes, "b");
        let revision = scenes.revision;
        assert!(history.undo(&mut scenes));
        assert_eq!(scenes.scenes[0].name, "a");
        assert!(scenes.revision > revision, "what shows scenes must notice");
        assert!(history.undo(&mut scenes) && !history.undo(&mut scenes));
        assert_eq!(scenes.scenes[0].name, "Test");
        assert!(history.redo(&mut scenes) && history.redo(&mut scenes));
        assert_eq!(scenes.scenes[0].name, "b");
        assert!(!history.redo(&mut scenes));
    }

    #[test]
    fn a_new_edit_forgets_what_was_undone() {
        let mut scenes = SceneCollection::with_test_scene();
        let mut history = History::new(&scenes);
        rename(&mut scenes, "a");
        history.undo(&mut scenes);
        rename(&mut scenes, "b");
        history.record(&scenes);
        assert!(!history.can_redo());
    }

    #[test]
    fn quick_changes_are_one_step() {
        let mut scenes = SceneCollection::with_test_scene();
        let mut history = History::new(&scenes);
        for name in ["a", "ab", "abc"] {
            rename(&mut scenes, name);
            history.follow(&scenes, false);
        }
        history.undo(&mut scenes);
        assert_eq!(scenes.scenes[0].name, "Test");
    }

    #[test]
    fn going_to_another_scene_is_not_a_step() {
        let mut scenes = SceneCollection::with_test_scene();
        scenes.scenes.push(crate::scene::Scene::empty("B"));
        let mut history = History::new(&scenes);
        scenes.active = 1;
        scenes.revision += 1;
        history.record(&scenes);
        assert!(!history.can_undo());
    }
}
