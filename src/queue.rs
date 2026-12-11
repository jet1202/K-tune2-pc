//! The play queue: songs in order and the playing entry.
//!
//! Every entry has its own `uid`, so the same song can be queued several times and each
//! entry is still told apart (removing, moving or playing one never touches the others).
//! Operations keep `now` on the same entry (by uid), not on the same index.

use crate::ytm::Track;
use std::collections::HashSet;

pub struct QItem {
    pub uid: u64,
    pub track: Track,
    /// Added by autoplay ("similar songs").
    pub auto: bool,
}

#[derive(Default)]
pub struct PlayQueue {
    pub items: Vec<QItem>,
    /// Index of the playing (or loading) entry.
    pub now: Option<usize>,
    next_uid: u64,
}

impl PlayQueue {
    fn make(&mut self, tracks: Vec<Track>, auto: bool) -> Vec<QItem> {
        tracks
            .into_iter()
            .map(|track| {
                self.next_uid += 1;
                QItem { uid: self.next_uid, track, auto }
            })
            .collect()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, i: usize) -> Option<&QItem> {
        self.items.get(i)
    }

    pub fn current(&self) -> Option<&QItem> {
        self.now.and_then(|i| self.items.get(i))
    }

    pub fn current_uid(&self) -> Option<u64> {
        self.current().map(|q| q.uid)
    }

    pub fn uid_at(&self, i: usize) -> Option<u64> {
        self.items.get(i).map(|q| q.uid)
    }

    pub fn index_of(&self, uid: u64) -> Option<usize> {
        self.items.iter().position(|q| q.uid == uid)
    }

    /// Runs `f`, then puts `now` back on the entry that was playing (None if it is gone).
    fn keeping_current<R>(&mut self, f: impl FnOnce(&mut Vec<QItem>) -> R) -> R {
        let cur = self.current_uid();
        let r = f(&mut self.items);
        self.now = cur.and_then(|u| self.index_of(u));
        r
    }

    /// Replaces the whole queue; nothing is playing yet.
    pub fn replace(&mut self, tracks: Vec<Track>) {
        self.items = self.make(tracks, false);
        self.now = None;
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.now = None;
    }

    /// "Play next" (`next`) right after the current entry, or "add to queue" after the
    /// user's own songs but before the autoplay ones. Returns the index of the first one.
    pub fn insert(&mut self, tracks: Vec<Track>, next: bool) -> usize {
        let items = self.make(tracks, false);
        let after = self.now.map(|i| i + 1).unwrap_or(0).min(self.items.len());
        let at = if next { after } else { (after..self.items.len()).find(|&i| self.items[i].auto).unwrap_or(self.items.len()) };
        self.keeping_current(|v| {
            v.splice(at..at, items);
        });
        at
    }

    /// Autoplay songs at the end, skipping songs already queued. Returns how many.
    pub fn add_auto(&mut self, tracks: Vec<Track>, max: usize) -> usize {
        let mut have: HashSet<String> = self.items.iter().map(|q| q.track.video_id.clone()).collect();
        let fresh: Vec<Track> = tracks.into_iter().filter(|t| have.insert(t.video_id.clone())).take(max).collect();
        let n = fresh.len();
        let items = self.make(fresh, true);
        self.items.extend(items);
        n
    }

    pub fn move_item(&mut self, from: usize, to: usize) -> bool {
        if from >= self.items.len() || to >= self.items.len() || from == to {
            return false;
        }
        self.keeping_current(|v| {
            let item = v.remove(from);
            v.insert(to, item);
        });
        true
    }

    /// Removes entry `i`. When it was the playing one, `now` moves to the entry that took its
    /// place (or the new last one) and `Some(true)` is returned: that entry must be started.
    pub fn remove(&mut self, i: usize) -> Option<bool> {
        if i >= self.items.len() {
            return None;
        }
        let was_current = self.now == Some(i);
        self.keeping_current(|v| {
            v.remove(i);
        });
        if was_current {
            self.now = (!self.items.is_empty()).then(|| i.min(self.items.len() - 1));
        }
        Some(was_current)
    }

    /// Shuffles everything; the playing entry goes first. All entries count as the user's.
    pub fn shuffle(&mut self, shuffle: impl FnOnce(&mut [QItem])) {
        match self.now.filter(|&n| n < self.items.len()) {
            Some(n) => {
                let cur = self.items.remove(n);
                shuffle(&mut self.items);
                self.items.insert(0, cur);
                self.now = Some(0);
            }
            None => shuffle(&mut self.items),
        }
        self.items.iter_mut().for_each(|q| q.auto = false);
    }

    /// Keeps only the playing entry. Returns false (and empties the queue) if none plays.
    pub fn clear_keep_current(&mut self) -> bool {
        match self.now.filter(|&n| n < self.items.len()) {
            Some(n) => {
                let cur = self.items.swap_remove(n);
                self.items = vec![cur];
                self.now = Some(0);
                true
            }
            None => {
                self.clear();
                false
            }
        }
    }

    /// Removes repeated songs, keeping the playing entry and otherwise the first occurrence.
    /// Returns how many were removed.
    pub fn dedupe(&mut self) -> usize {
        let cur = self.current().map(|q| (q.uid, q.track.video_id.clone()));
        let mut seen: HashSet<String> = cur.iter().map(|c| c.1.clone()).collect();
        let before = self.items.len();
        self.keeping_current(|v| v.retain(|q| cur.as_ref().is_some_and(|c| c.0 == q.uid) || seen.insert(q.track.video_id.clone())));
        before - self.items.len()
    }

    /// Index after the playing one; with `repeat_all` the first after the last.
    pub fn next_index(&self, repeat_all: bool) -> Option<usize> {
        let n = self.now?;
        if n + 1 < self.items.len() {
            Some(n + 1)
        } else if repeat_all && !self.items.is_empty() {
            Some(0)
        } else {
            None
        }
    }

    /// The playing entry is the last one (autoplay asks for more then).
    pub fn at_end(&self) -> bool {
        self.now.is_some_and(|n| n + 1 >= self.items.len())
    }

    /// First autoplay entry that follows one of the user's (shown with a separator).
    pub fn divider(&self) -> Option<usize> {
        (1..self.items.len()).find(|&i| self.items[i].auto && !self.items[i - 1].auto)
    }
}

/// Row of `current` in `tracks`: the same playlist entry (entry id) if it is there,
/// otherwise the first row with that song.
pub fn entry_row(tracks: &[Track], current: &Track) -> Option<usize> {
    if !current.set_id.is_empty() {
        if let Some(i) = tracks.iter().position(|x| x.set_id == current.set_id && x.video_id == current.video_id) {
            return Some(i);
        }
    }
    tracks.iter().position(|x| x.video_id == current.video_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str) -> Track {
        Track { video_id: id.into(), title: id.into(), ..Default::default() }
    }

    fn entry(id: &str, set: &str) -> Track {
        Track { set_id: set.into(), ..t(id) }
    }

    fn ids(q: &PlayQueue) -> Vec<&str> {
        q.items.iter().map(|q| q.track.video_id.as_str()).collect()
    }

    fn queue(list: &[&str], now: Option<usize>) -> PlayQueue {
        let mut q = PlayQueue::default();
        q.replace(list.iter().map(|id| t(id)).collect());
        q.now = now;
        q
    }

    #[test]
    fn duplicates_are_separate_entries() {
        let mut q = queue(&["a", "b", "a", "c"], Some(2));
        let playing = q.current_uid().unwrap();
        assert_ne!(q.uid_at(0), q.uid_at(2));
        // Removing the other "a" keeps the playing one.
        assert_eq!(q.remove(0), Some(false));
        assert_eq!(ids(&q), ["b", "a", "c"]);
        assert_eq!(q.now, Some(1));
        assert_eq!(q.current_uid(), Some(playing));
    }

    #[test]
    fn move_keeps_the_playing_entry() {
        let mut q = queue(&["a", "a", "b"], Some(1));
        let playing = q.current_uid();
        assert!(q.move_item(1, 2));
        assert_eq!(q.now, Some(2));
        assert_eq!(q.current_uid(), playing);
        assert!(q.move_item(0, 2));
        assert_eq!(q.now, Some(1));
        assert_eq!(q.current_uid(), playing);
        assert!(!q.move_item(0, 0));
        assert!(!q.move_item(5, 0));
    }

    #[test]
    fn removing_the_playing_entry() {
        let mut q = queue(&["a", "b", "c"], Some(1));
        assert_eq!(q.remove(1), Some(true));
        assert_eq!(q.now, Some(1)); // "c" took its place
        assert_eq!(q.remove(1), Some(true));
        assert_eq!(q.now, Some(0)); // the last one went: the new last
        assert_eq!(q.remove(0), Some(true));
        assert_eq!(q.now, None);
        assert!(q.is_empty());
        assert_eq!(q.remove(0), None);
    }

    #[test]
    fn insert_next_and_add() {
        let mut q = queue(&["a", "b"], Some(0));
        q.add_auto(vec![t("x"), t("y")], 10);
        assert_eq!(q.insert(vec![t("n")], true), 1);
        assert_eq!(q.insert(vec![t("q")], false), 3); // before the autoplay songs
        assert_eq!(ids(&q), ["a", "n", "b", "q", "x", "y"]);
        assert_eq!(q.now, Some(0));
        assert_eq!(q.divider(), Some(4));
        // Nothing playing: at the start.
        let mut q = queue(&["a"], None);
        assert_eq!(q.insert(vec![t("n")], true), 0);
    }

    #[test]
    fn autoplay_skips_queued_and_repeated_songs() {
        let mut q = queue(&["a", "b"], Some(1));
        assert_eq!(q.add_auto(vec![t("a"), t("c"), t("c"), t("d"), t("e")], 2), 2);
        assert_eq!(ids(&q), ["a", "b", "c", "d"]);
        assert!(q.items[2].auto && q.items[3].auto);
    }

    #[test]
    fn dedupe_keeps_the_playing_entry() {
        let mut q = queue(&["a", "b", "a", "b", "c"], Some(2));
        let playing = q.current_uid();
        assert_eq!(q.dedupe(), 2);
        assert_eq!(ids(&q), ["b", "a", "c"]);
        assert_eq!(q.current_uid(), playing);
        assert_eq!(q.dedupe(), 0);
    }

    #[test]
    fn shuffle_and_clear() {
        let mut q = queue(&["a", "b", "c"], Some(2));
        q.add_auto(vec![t("x")], 5);
        q.shuffle(|v| v.reverse());
        assert_eq!(ids(&q), ["c", "x", "b", "a"]);
        assert_eq!(q.now, Some(0));
        assert!(q.items.iter().all(|i| !i.auto));
        assert!(q.clear_keep_current());
        assert_eq!(ids(&q), ["c"]);
        let mut q = queue(&["a", "b"], None);
        assert!(!q.clear_keep_current());
        assert!(q.is_empty());
    }

    #[test]
    fn next_index_and_end() {
        let q = queue(&["a", "b"], Some(1));
        assert_eq!(q.next_index(false), None);
        assert_eq!(q.next_index(true), Some(0));
        assert!(q.at_end());
        let q = queue(&["a", "b"], Some(0));
        assert_eq!(q.next_index(false), Some(1));
        assert!(!q.at_end());
        assert_eq!(queue(&["a"], None).next_index(true), None);
    }

    #[test]
    fn entry_row_finds_the_played_entry() {
        let list = [entry("a", "1"), entry("b", "2"), entry("a", "3")];
        assert_eq!(entry_row(&list, &entry("a", "3")), Some(2));
        assert_eq!(entry_row(&list, &entry("a", "1")), Some(0));
        // Played from elsewhere (search): the first one.
        assert_eq!(entry_row(&list, &t("a")), Some(0));
        assert_eq!(entry_row(&list, &entry("a", "9")), Some(0));
        assert_eq!(entry_row(&list, &t("z")), None);
    }
}
