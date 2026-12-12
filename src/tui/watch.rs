/// Canonicalize `path` and derive its parent directory, applying the fallbacks
/// the watcher relies on: an unresolvable path is used verbatim (it may not
/// exist yet, e.g. mid atomic-rename), and a missing/empty parent becomes `.`.
fn canonical_target_and_dir(path: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| std::path::PathBuf::from(path));
    let dir = target
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map(|d| d.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    (target, dir)
}

/// Live-reload file watcher whose target follows the active document.
///
/// Watches a **directory** (non-recursively) rather than the file itself:
/// editors commonly save by writing a temp file and renaming it over the
/// target, which swaps the inode and would silently break a watch bound to the
/// original file. The callback filters directory events down to the current
/// target and pings the channel `rx` drains. The target lives behind an
/// `Arc<Mutex<…>>` shared with the callback thread so [`retarget`](Self::retarget)
/// can re-point it (and move the directory watch when needed) as the user
/// follows `.md` links or navigates back/forward — keeping live reload bound to
/// whatever doc is on screen.
pub(super) struct LiveWatch {
    watcher: notify::RecommendedWatcher,
    rx: std::sync::mpsc::Receiver<()>,
    /// The file the callback currently matches against. Shared with the
    /// callback thread; updated by [`retarget`](Self::retarget).
    target: std::sync::Arc<std::sync::Mutex<std::path::PathBuf>>,
    /// The directory currently watched (the target's parent). Tracked so
    /// `retarget` only re-issues watch/unwatch when the directory changes.
    watched_dir: std::path::PathBuf,
}

impl LiveWatch {
    /// Coalesce all notifications from a single editor save.
    pub(super) fn changed(&self) -> bool {
        self.rx.try_iter().count() > 0
    }

    /// Point the watch at `path` (the now-active document): update the shared
    /// target the callback filters on and, when `path` lives in a different
    /// directory, move the directory watch too. Best effort — a failed re-watch
    /// restores the previous watch rather than aborting the session. Finally
    /// drains any events already queued for the old target so a navigation
    /// doesn't trigger a spurious reload of the freshly-loaded doc.
    pub(super) fn retarget(&mut self, path: &str) {
        use notify::{RecursiveMode, Watcher};
        let (new_target, new_dir) = canonical_target_and_dir(path);
        if let Ok(mut t) = self.target.lock() {
            *t = new_target;
        }
        if new_dir != self.watched_dir {
            let _ = self.watcher.unwatch(&self.watched_dir);
            match self.watcher.watch(&new_dir, RecursiveMode::NonRecursive) {
                Ok(()) => self.watched_dir = new_dir,
                // Couldn't watch the new dir; try to restore the previous watch
                // so we at least keep reloading the old location.
                Err(_) => {
                    let _ = self
                        .watcher
                        .watch(&self.watched_dir, RecursiveMode::NonRecursive);
                }
            }
        }
        self.changed();
    }
}

/// Spawn a [`LiveWatch`] for `path`'s live reload. See the struct docs for why
/// it watches the parent directory and how the target follows the active doc.
pub(super) fn setup_watcher(path: &str) -> notify::Result<LiveWatch> {
    use notify::{RecursiveMode, Watcher};

    let (tx, rx) = std::sync::mpsc::channel();
    let (target_path, dir) = canonical_target_and_dir(path);
    let target = std::sync::Arc::new(std::sync::Mutex::new(target_path));
    let cb_target = std::sync::Arc::clone(&target);

    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(event) = res {
            // Ignore events that don't change file contents. `History::reload`
            // reads the target via `read_to_string`; on Linux/inotify that read
            // surfaces as `Access(Open)` (and, when atime is bumped, `Modify(Metadata)`)
            // for the very file we just loaded. Reacting to either would queue another
            // reload and spin a self-sustaining loop. Everything that marks a real
            // content change — `Create`, `Modify(Data/Name/Any)`, `Remove`, and the
            // coarse `Any`/`Other` kinds some backends (e.g. macOS FSEvents) emit —
            // still reloads.
            use notify::event::{EventKind, ModifyKind};
            if matches!(
                event.kind,
                EventKind::Access(_) | EventKind::Modify(ModifyKind::Metadata(_))
            ) {
                return;
            }
            // Snapshot the current target; it can change under us when the user
            // navigates to another doc (see `LiveWatch::retarget`).
            let want = match cb_target.lock() {
                Ok(t) => t.clone(),
                Err(_) => return,
            };
            let hit = event.paths.iter().any(|p| {
                // Prefer canonical comparison; during a rename the path may not
                // resolve, so fall back to matching the file name.
                std::fs::canonicalize(p)
                    .map(|c| c == want)
                    .unwrap_or_else(|_| p.file_name() == want.file_name())
            });
            if hit {
                let _ = tx.send(());
            }
        }
    })?;

    watcher.watch(&dir, RecursiveMode::NonRecursive)?;
    Ok(LiveWatch {
        watcher,
        rx,
        target,
        watched_dir: dir,
    })
}
