//! TUI-side Kitty image lifecycle. Transmits each PNG to the
//! terminal exactly once (cached by id), and on each frame diffs the
//! desired placement map against the currently-placed state to emit only
//! the minimum `place`/`delete_placement` commands.

use std::collections::{HashMap, HashSet};
use std::io::{self, Write};

use crate::render;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub col: u16,
    pub row: u16,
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
    /// Transmit `png` under `id` if not already transmitted. Idempotent.
    pub fn register<W: Write>(&mut self, w: &mut W, id: u32, png: &[u8]) -> io::Result<()> {
        if self.transmitted.contains(&id) {
            return Ok(());
        }
        render::transmit(w, id, png)?;
        self.transmitted.insert(id);
        Ok(())
    }

    /// Diff `desired` against `placed`, emit delete/place commands to reconcile.
    ///
    /// Each image uses its globally-unique id as its placement id, so placing
    /// it again at a new position moves the existing placement.
    pub fn sync<W: Write>(
        &mut self,
        w: &mut W,
        desired: &HashMap<u32, Placement>,
    ) -> io::Result<()> {
        // 1. Delete placements that are no longer desired (entirely off-screen).
        let to_remove: Vec<u32> = self
            .placed
            .keys()
            .filter(|id| !desired.contains_key(id))
            .copied()
            .collect();
        for id in to_remove {
            render::delete_placement(w, id)?;
            self.placed.remove(&id);
        }

        // 2. Place new ids, or re-place moved ids.
        for (&id, &placement) in desired {
            if self.placed.get(&id) != Some(&placement) {
                render::place(
                    w,
                    id,
                    placement.col,
                    placement.row,
                    placement.scale,
                    placement.crop,
                )?;
                self.placed.insert(id, placement);
            }
        }

        Ok(())
    }

    /// Free the cached image *data* for `ids` (not just their placements), so
    /// the terminal reclaims memory, and drop them from our tracking. Used to
    /// reap ephemeral File Browser previews the user scrolled past — without
    /// this, a long browse session leaves orphaned PNGs cached in the terminal
    /// until exit.
    pub fn forget<W: Write>(&mut self, w: &mut W, ids: &[u32]) -> io::Result<()> {
        for &id in ids {
            render::delete_image_data(w, id)?;
            self.transmitted.remove(&id);
            self.placed.remove(&id);
        }
        Ok(())
    }

    /// Delete every placement + cached image data this client created.
    /// Clears our tracking. Called on TUI exit.
    pub fn cleanup<W: Write>(&mut self, w: &mut W) -> io::Result<()> {
        render::delete_all_for_client(w)?;
        self.placed.clear();
        self.transmitted.clear();
        Ok(())
    }

    /// Delete all current placements (keeping cached image data so they can
    /// be re-placed without re-transmitting). Resets `placed` tracking so
    /// the next `sync` treats every desired image as new and emits a fresh
    /// place command. Used after `terminal.clear()` to force all images to
    /// re-render from scratch while avoiding an expensive PNG retransmit.
    pub fn reset_placements<W: Write>(&mut self, w: &mut W) -> io::Result<()> {
        for &id in self.placed.keys() {
            render::delete_placement(w, id)?;
        }
        self.placed.clear();
        Ok(())
    }

    /// Forget which ids have been transmitted, so the next `register` call on
    /// each id re-uploads its PNG data. Used when we suspect the terminal has
    /// evicted cached image data (e.g. after `\x1b[2J`).
    pub fn reset_transmissions(&mut self) {
        self.transmitted.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_is_idempotent() {
        let mut lc = ImageLifecycle::default();
        let mut buf = Vec::new();
        lc.register(&mut buf, 1, b"payload").unwrap();
        let first_len = buf.len();
        lc.register(&mut buf, 1, b"payload").unwrap();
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

        lc.register(&mut buf, 1, b"png").unwrap();
        buf.clear();

        // Enter at (5, 10).
        let mut desired = HashMap::new();
        desired.insert(
            1,
            Placement {
                col: 5,
                row: 10,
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
        lc.register(&mut buf, 1, b"png").unwrap();
        let mut desired = HashMap::new();
        desired.insert(
            1,
            Placement {
                col: 0,
                row: 0,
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
        lc.register(&mut buf, 7, b"png").unwrap();
        let mut desired = HashMap::new();
        desired.insert(
            7,
            Placement {
                col: 0,
                row: 0,
                scale: None,
                crop: None,
            },
        );
        lc.sync(&mut buf, &desired).unwrap();
        buf.clear();

        lc.forget(&mut buf, &[7]).unwrap();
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
