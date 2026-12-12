//! TUI-side Kitty image lifecycle. Transmits each PNG to the
//! terminal once per layout (cached by id), and on each frame diffs the
//! desired placement map against the currently-placed state to emit only
//! the minimum `place`/`delete_placement` commands.

use std::collections::{HashMap, HashSet};
use std::io::{self, Write};

use super::document::DocEntry;
use crate::render;
use crossterm::event::{self, Event};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub col: u16,
    pub row: u16,
    pub offset_y: u32,
    pub scale: Option<render::ImageScale>,
    pub crop: Option<render::SourceRows>,
}

#[derive(Default)]
pub struct ImageLifecycle {
    /// Ids that have been transmitted to the terminal (with cached data).
    transmitted: HashSet<u32>,
    placed: HashMap<u32, Placement>,
}

impl ImageLifecycle {
    /// Upload only visible images, after any terminal clear or automatic resize.
    pub(super) fn present<W: Write>(
        &mut self,
        w: &mut W,
        entry: &DocEntry,
        desired: &HashMap<u32, Placement>,
        cleared: bool,
    ) -> io::Result<()> {
        if cleared {
            self.reset_transmissions();
            self.reset_placements(w)?;
        }
        for (&id, placement) in desired {
            self.register(w, id, entry.image(id), placement.scale)?;
        }
        self.sync(w, desired)
    }

    /// Transmit each image once per layout, including when scrolling reveals a slice.
    fn register<W: Write>(
        &mut self,
        w: &mut W,
        id: u32,
        image: &render::DocumentImage,
        scale: Option<render::ImageScale>,
    ) -> io::Result<()> {
        if self.transmitted.contains(&id) {
            return Ok(());
        }
        let png = image.png_for(scale).map_err(io::Error::other)?;
        render::kitty::transmit(w, id, &png)?;
        self.transmitted.insert(id);
        Ok(())
    }

    /// Diff `desired` against `placed`, emit delete/place commands to reconcile.
    ///
    /// Each image uses its globally-unique id as its placement id, so placing
    /// it again at a new position moves the existing placement.
    fn sync<W: Write>(&mut self, w: &mut W, desired: &HashMap<u32, Placement>) -> io::Result<()> {
        // 1. Delete placements that are no longer desired (entirely off-screen).
        let to_remove: Vec<u32> = self
            .placed
            .keys()
            .filter(|id| !desired.contains_key(id))
            .copied()
            .collect();
        for id in to_remove {
            render::kitty::delete_placement(w, id)?;
            self.placed.remove(&id);
        }

        // 2. Place new ids, or re-place moved ids.
        for (&id, &placement) in desired {
            if self.placed.get(&id) != Some(&placement) {
                render::kitty::place(
                    w,
                    id,
                    placement.col,
                    placement.row,
                    placement.scale,
                    placement.crop,
                    placement.offset_y,
                )?;
                self.placed.insert(id, placement);
            }
        }

        Ok(())
    }

    /// While browsing, all transmitted images belong to the current preview.
    pub(super) fn forget_preview<W: Write>(&mut self, w: &mut W) -> io::Result<()> {
        for id in self.transmitted.drain() {
            render::kitty::delete_image_data(w, id)?;
        }
        self.placed.clear();
        Ok(())
    }

    /// Delete every placement + cached image data this client created.
    /// Clears our tracking. Called on TUI exit.
    pub fn cleanup<W: Write>(&mut self, w: &mut W) -> io::Result<()> {
        render::kitty::delete_all_for_client(w)?;
        self.placed.clear();
        self.transmitted.clear();
        Ok(())
    }

    /// Delete all current placements (keeping cached image data so they can
    /// be re-placed without re-transmitting). Resets `placed` tracking so
    /// the next `sync` treats every desired image as new and emits a fresh
    /// place command. Used after `terminal.clear()` to force all images to
    /// re-render from scratch while avoiding an expensive PNG retransmit.
    fn reset_placements<W: Write>(&mut self, w: &mut W) -> io::Result<()> {
        for &id in self.placed.keys() {
            render::kitty::delete_placement(w, id)?;
        }
        self.placed.clear();
        Ok(())
    }

    /// Forget which ids have been transmitted, so the next `register` call on
    /// each id re-uploads its PNG data. Used when we suspect the terminal has
    /// evicted cached image data (e.g. after `\x1b[2J`).
    fn reset_transmissions(&mut self) {
        self.transmitted.clear();
    }
}

const KITTY_PREFIX_TIMEOUT: Duration = Duration::from_millis(50);
const KITTY_PAYLOAD_TIMEOUT: Duration = Duration::from_millis(250);

pub(super) enum KittyResponseState {
    Idle,
    Prefix(Instant),
    Payload(Instant),
}

impl KittyResponseState {
    /// iTerm2 ignores Kitty's `q=2` and writes `ESC_G...ESC\` responses to
    /// stdin. Crossterm 0.28 exposes that APC as Alt+_, G, payload, Alt+\ key
    /// events; consume the sequence before `G` reaches the jump-to-end binding.
    pub(super) fn consume(&mut self, event: &Event, now: Instant) -> bool {
        let Event::Key(key) = event else {
            return false;
        };
        let alt_char = |ch| {
            key.code == event::KeyCode::Char(ch) && key.modifiers.contains(event::KeyModifiers::ALT)
        };
        let expired = match self {
            Self::Prefix(started) => {
                now.saturating_duration_since(*started) >= KITTY_PREFIX_TIMEOUT
            }
            Self::Payload(started) => {
                now.saturating_duration_since(*started) >= KITTY_PAYLOAD_TIMEOUT
            }
            Self::Idle => false,
        };
        if expired {
            *self = Self::Idle;
        }

        match self {
            Self::Idle if alt_char('_') => {
                *self = Self::Prefix(now);
                true
            }
            Self::Prefix(_) if key.code == event::KeyCode::Char('G') => {
                *self = Self::Payload(now);
                true
            }
            Self::Prefix(_) => {
                *self = Self::Idle;
                false
            }
            Self::Payload(_) => {
                if alt_char('\\') || key.code == event::KeyCode::Char('\\') {
                    *self = Self::Idle;
                }
                true
            }
            Self::Idle => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> render::DocumentImage {
        render::DocumentImage {
            png: b"png".to_vec().into(),
            px_width: 10,
            px_height: 10,
        }
    }

    #[test]
    fn register_is_idempotent() {
        let mut lc = ImageLifecycle::default();
        let mut buf = Vec::new();
        lc.register(&mut buf, 1, &image(), None).unwrap();
        let first_len = buf.len();
        lc.register(&mut buf, 1, &image(), None).unwrap();
        assert_eq!(
            buf.len(),
            first_len,
            "second register of same id should emit nothing"
        );
    }

    #[test]
    fn sync_enters_new_moves_and_leaves() {
        let mut lc = ImageLifecycle::default();
        let mut buf = Vec::new();

        lc.register(&mut buf, 1, &image(), None).unwrap();
        buf.clear();

        // Enter at (5, 10).
        let mut desired = HashMap::new();
        desired.insert(
            1,
            Placement {
                col: 5,
                row: 10,
                offset_y: 0,
                scale: None,
                crop: None,
            },
        );
        lc.sync(&mut buf, &desired).unwrap();
        let s = String::from_utf8(buf.clone()).unwrap();
        // CUP (1-indexed row+1=11, col+1=6) followed by image + placement ids.
        assert!(
            s.contains("\x1b[11;6H") && s.contains("a=p,i=1,p=1"),
            "expected initial place, got: {s:?}"
        );
        assert!(!s.contains("a=d,d=i,i=1"), "no delete expected: {s:?}");

        // Move to (5, 8) — replacing the same placement id needs no delete.
        desired.get_mut(&1).unwrap().row = 8;
        buf.clear();
        lc.sync(&mut buf, &desired).unwrap();
        let s = String::from_utf8(buf.clone()).unwrap();
        assert!(!s.contains("a=d,d=i,i=1"), "no delete expected: {s:?}");
        assert!(
            s.contains("\x1b[9;6H") && s.contains("a=p,i=1,p=1"),
            "expected re-place at new pos: {s:?}"
        );

        // Stay at (5, 8) — no output.
        buf.clear();
        lc.sync(&mut buf, &desired).unwrap();
        assert!(buf.is_empty(), "unchanged position should emit nothing");

        // Leave — just delete.
        desired.remove(&1);
        buf.clear();
        lc.sync(&mut buf, &desired).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.contains("a=d,d=i,i=1,p=1"));
        assert!(!s.contains("a=p,i=1"), "no place expected on leave: {s:?}");
    }

    #[test]
    fn cleanup_emits_delete_all() {
        let mut lc = ImageLifecycle::default();
        let mut buf = Vec::new();
        lc.register(&mut buf, 1, &image(), None).unwrap();
        let mut desired = HashMap::new();
        desired.insert(
            1,
            Placement {
                col: 0,
                row: 0,
                offset_y: 0,
                scale: None,
                crop: None,
            },
        );
        lc.sync(&mut buf, &desired).unwrap();
        buf.clear();

        lc.cleanup(&mut buf).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.contains("a=d,d=A"));
        assert!(lc.placed.is_empty());
        assert!(lc.transmitted.is_empty());
    }

    #[test]
    fn forget_frees_data_and_drops_tracking() {
        let mut lc = ImageLifecycle::default();
        let mut buf = Vec::new();
        lc.register(&mut buf, 7, &image(), None).unwrap();
        let mut desired = HashMap::new();
        desired.insert(
            7,
            Placement {
                col: 0,
                row: 0,
                offset_y: 0,
                scale: None,
                crop: None,
            },
        );
        lc.sync(&mut buf, &desired).unwrap();
        buf.clear();

        lc.forget_preview(&mut buf).unwrap();
        let s = String::from_utf8(buf).unwrap();
        // d=I (capital) frees the image data, not just the placement.
        assert!(
            s.contains("a=d,d=I,i=7"),
            "expected data delete, got: {s:?}"
        );
        assert!(!lc.transmitted.contains(&7));
        assert!(!lc.placed.contains_key(&7));
    }
}

#[cfg(test)]
mod kitty_response_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(ch: char, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(KeyCode::Char(ch), modifiers))
    }

    #[test]
    fn consumes_iterm2_kitty_response_without_eating_real_keys() {
        let mut state = KittyResponseState::Idle;
        let now = Instant::now();

        assert!(state.consume(&key('_', KeyModifiers::ALT), now));
        assert!(state.consume(&key('G', KeyModifiers::SHIFT), now));
        for ch in "i=1,p=1;OK".chars() {
            assert!(state.consume(&key(ch, KeyModifiers::NONE), now));
        }
        assert!(state.consume(&key('\\', KeyModifiers::ALT), now));
        assert!(!state.consume(&key('G', KeyModifiers::SHIFT), now));

        assert!(state.consume(&key('_', KeyModifiers::ALT), now));
        assert!(!state.consume(&key('j', KeyModifiers::NONE), now));

        assert!(state.consume(&key('_', KeyModifiers::ALT), now));
        assert!(!state.consume(&key('G', KeyModifiers::SHIFT), now + KITTY_PREFIX_TIMEOUT));

        assert!(state.consume(&key('_', KeyModifiers::ALT), now));
        assert!(state.consume(&key('G', KeyModifiers::SHIFT), now));
        assert!(!state.consume(&key('q', KeyModifiers::NONE), now + KITTY_PAYLOAD_TIMEOUT));
    }
}
