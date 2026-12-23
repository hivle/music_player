//! The play queue: a [`Playlist`] with the playing cursor, where it came
//! from, and the user's "Play next" items, plus the navigation rules of the
//! two play-mode toggles ([`PlayModes`]).
//!
//! "Play next" inserts rows right after the current one and remembers them
//! in order; they play before anything else in every mode (in Shuffle too,
//! where a plain insert would land at a random point of the cycle). Up next
//! lists them first, then what the mode plays after them.

use std::collections::HashSet;

use wp_core::playlist::{PlayMode, Playlist};
use wp_core::track::TrackInfo;

use super::types::{PlayModes, QueueSource, Repeat, UpNext};

/// The queue (UI thread).
#[derive(Debug, Default)]
pub struct Queue {
    list: Playlist,
    source: QueueSource,
    /// "Play next" row ids, in play order (may name removed rows; filtered
    /// lazily).
    priority: Vec<u64>,
}

impl Queue {
    /// An empty queue.
    pub fn new() -> Queue {
        Queue {
            list: Playlist::new("Queue"),
            source: QueueSource::None,
            priority: Vec::new(),
        }
    }

    /// The rows.
    pub fn list(&self) -> &Playlist {
        &self.list
    }

    pub(crate) fn list_mut(&mut self) -> &mut Playlist {
        &mut self.list
    }

    /// Where the queue came from.
    pub fn source(&self) -> &QueueSource {
        &self.source
    }

    pub(crate) fn set_source(&mut self, s: QueueSource) {
        self.source = s;
    }

    /// The current row's track.
    pub fn current(&self) -> Option<&TrackInfo> {
        self.list.current().and_then(|id| self.list.find(id))
    }

    /// The current row's id (0 = none).
    pub fn current_id(&self) -> u64 {
        self.list.current().unwrap_or(0)
    }

    /// Replaces every row (the cursor is cleared).
    pub fn replace(&mut self, tracks: &[TrackInfo], source: QueueSource) {
        self.list.clear();
        self.list.set_current(None);
        self.list.add_tracks(tracks, None);
        self.list.clear_modified();
        self.priority.clear();
        self.source = source;
    }

    /// Moves the cursor.
    pub fn set_current(&mut self, id: u64) {
        self.list.set_current((id != 0).then_some(id));
        self.priority.retain(|&p| p != id);
    }

    fn valid_priority(&self) -> impl Iterator<Item = u64> + '_ {
        let cur = self.current_id();
        self.priority
            .iter()
            .copied()
            .filter(move |&id| id != cur && self.list.find(id).is_some_and(TrackInfo::playable))
    }

    /// What automatic advance plays after the current track (pure: the
    /// engine's gapless "next track").
    pub fn next_auto(&self, modes: PlayModes) -> Option<u64> {
        if modes.repeat == Repeat::One {
            return self.list.peek_next(PlayMode::RepeatOne);
        }
        self.valid_priority()
            .next()
            .or_else(|| self.list.peek_next(modes.auto_mode()))
    }

    /// Moves to the next track: automatic (`user == false`, a track ended)
    /// or the user's Next. Returns the new current id, `None` (cursor
    /// unchanged) if there is nothing to play.
    pub fn advance(&mut self, modes: PlayModes, user: bool) -> Option<u64> {
        if !user && modes.repeat == Repeat::One {
            return self.list.advance(PlayMode::RepeatOne, false);
        }
        let first = self.valid_priority().next();
        if let Some(id) = first {
            self.set_current(id);
            return Some(id);
        }
        let mode = if user {
            modes.user_mode()
        } else {
            modes.auto_mode()
        };
        self.list.advance(mode, user)
    }

    /// The user's Previous: the row before the current one in the mode's
    /// order. `None` (cursor unchanged) if there is none.
    pub fn previous(&mut self, modes: PlayModes) -> Option<u64> {
        self.list.previous(modes.user_mode())
    }

    /// Ids in the order a linear mode plays them after the current row
    /// (the whole list when nothing is current), playable rows only,
    /// excluding `skip`.
    fn linear_walk<'a>(&'a self, wrap: bool, skip: &'a [u64]) -> impl Iterator<Item = u64> + 'a {
        let items = self.list.items();
        let cur = self.list.current().and_then(|id| self.list.index_of(id));
        let (after, before) = match cur {
            Some(i) => (i + 1..items.len(), if wrap { 0..i } else { 0..0 }),
            None => (0..items.len(), 0..0),
        };
        after
            .chain(before)
            .map(move |i| &items[i])
            .filter(move |t| t.playable() && !skip.contains(&t.id))
            .map(|t| t.id)
    }

    /// The full Up next order as ids (`limit` caps the walk; Shuffle: the
    /// play-next items plus the next track only). Also returns the total
    /// number of upcoming tracks.
    fn up_next_ids(&self, modes: PlayModes, limit: usize) -> (Vec<u64>, usize) {
        let pri: Vec<u64> = self.valid_priority().collect();
        if modes.shuffle {
            let mut ids: Vec<u64> = pri.clone();
            if let Some(n) = self.list.peek_next(PlayMode::Shuffle) {
                if !ids.contains(&n) && n != self.current_id() {
                    ids.push(n);
                }
            }
            let playable = self
                .list
                .items()
                .iter()
                .filter(|t| t.playable() && t.id != self.current_id())
                .count();
            let total = playable.max(ids.len());
            ids.truncate(limit);
            return (ids, total);
        }
        let wrap = modes.repeat != Repeat::Off;
        let mut ids = pri.clone();
        let mut total = ids.len();
        for id in self.linear_walk(wrap, &pri) {
            if ids.len() < limit {
                ids.push(id);
            }
            total += 1;
        }
        ids.truncate(limit);
        (ids, total)
    }

    /// Up to `limit` upcoming tracks (see [`UpNext`]).
    pub fn up_next(&self, modes: PlayModes, limit: usize) -> UpNext {
        let (ids, total) = self.up_next_ids(modes, limit);
        let rows: Vec<usize> = ids
            .iter()
            .filter_map(|&id| self.list.index_of(id))
            .collect();
        UpNext {
            more: total.saturating_sub(rows.len()),
            rows,
            shuffled: modes.shuffle,
        }
    }

    /// Every row in the order it plays: what was played before the current
    /// row, that row, then what Up next lists (all of it, also in Shuffle).
    /// Rows that cannot be played keep their place.
    pub fn play_order(&self, modes: PlayModes) -> Vec<u32> {
        let row = |id: u64| self.list.index_of(id).map(|i| i as u32);
        let mut order: Vec<u32> = if modes.shuffle {
            let ids = self.list.shuffled().iter();
            ids.filter_map(|&id| row(id)).collect()
        } else {
            (0..self.list.len() as u32).collect()
        };
        let first: Vec<u32> = self.valid_priority().filter_map(row).collect();
        if !first.is_empty() {
            let moved: HashSet<u32> = first.iter().copied().collect();
            order.retain(|r| !moved.contains(r));
            let cur = row(self.current_id());
            let at = cur.and_then(|c| order.iter().position(|&r| r == c));
            let at = at.map_or(0, |i| i + 1);
            order.splice(at..at, first);
        }
        order
    }

    /// "Play next": copies of `tracks` go right after the current row (at
    /// the start when nothing is current) and play next, in order, before
    /// earlier "Play next" items. Returns their ids.
    pub fn play_next(&mut self, tracks: &[TrackInfo]) -> Vec<u64> {
        if tracks.is_empty() {
            return Vec::new();
        }
        let at = self
            .list
            .current()
            .and_then(|id| self.list.index_of(id))
            .map_or(0, |i| i + 1);
        let Some(first) = self.list.add_tracks(tracks, Some(at)) else {
            return Vec::new();
        };
        let ids: Vec<u64> = self.list.items()[first..first + tracks.len()]
            .iter()
            .map(|t| t.id)
            .collect();
        let mut pri = ids.clone();
        pri.extend(self.priority.iter().copied());
        self.priority = pri;
        ids
    }

    /// Removes the `index`-th Up next item from the queue. False if out of
    /// range.
    pub fn remove_up_next(&mut self, modes: PlayModes, index: usize) -> bool {
        let (ids, _) = self.up_next_ids(modes, index + 1);
        let Some(&id) = ids.get(index) else {
            return false;
        };
        let Some(row) = self.list.index_of(id) else {
            return false;
        };
        self.list.remove(&[row]);
        self.priority.retain(|&p| p != id);
        true
    }

    /// Moves the Up next item at `from` to position `to` (both indices in
    /// the Up next order). False if out of range or nothing changed.
    pub fn move_up_next(&mut self, modes: PlayModes, from: usize, to: usize) -> bool {
        if from == to {
            return false;
        }
        let (mut ids, _) = self.up_next_ids(modes, from.max(to) + 1);
        if from >= ids.len() || to >= ids.len() {
            return false;
        }
        let id = ids.remove(from);
        ids.insert(to, id);
        if modes.shuffle {
            // Only the explicit order is known: it becomes "Play next".
            let mut pri = ids.clone();
            for p in self.priority.iter().copied() {
                if !pri.contains(&p) {
                    pri.push(p);
                }
            }
            self.priority = pri;
            return true;
        }
        // Linear modes: move the row physically, after its new predecessor
        // in the cyclic play order (after the current row for position 0).
        let Some(row) = self.list.index_of(id) else {
            return false;
        };
        let anchor = if to == 0 {
            self.list.current()
        } else {
            Some(ids[to - 1])
        };
        // move_rows puts the row before the row that was at `target`.
        let target = anchor
            .and_then(|a| self.list.index_of(a))
            .map_or(0, |a| a + 1);
        self.list.move_rows(&[row], target);
        // Play-next items stay a prefix of the order; in a linear mode they
        // sit right after the current row anyway, so the physical order
        // already plays them first.
        let old: Vec<u64> = self.valid_priority().collect();
        self.priority = ids
            .iter()
            .copied()
            .take_while(|i| old.contains(i))
            .collect();
        true
    }

    /// Forgets the play-next order (queue edited elsewhere).
    pub fn clear_priority(&mut self) {
        self.priority.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(n: usize) -> Queue {
        let track = |i: usize| TrackInfo {
            path: format!("/music/{i}.wav"),
            title: format!("Song {i}"),
            ..TrackInfo::default()
        };
        let mut q = Queue::new();
        q.replace(&(0..n).map(track).collect::<Vec<_>>(), QueueSource::Files);
        q
    }

    fn modes(shuffle: bool, repeat: Repeat) -> PlayModes {
        PlayModes { shuffle, repeat }
    }

    #[test]
    fn the_play_order_is_every_row_once_and_agrees_with_up_next() {
        let mut q = queue(12);
        let extra = q.list().items()[2..4].to_vec();
        for step in 0..40 {
            for shuffle in [false, true] {
                let m = modes(shuffle, Repeat::Off);
                let order = q.play_order(m);
                let mut all = order.clone();
                all.sort_unstable();
                assert!(all.iter().copied().eq(0..q.list().len() as u32));
                let row = q.list().index_of(q.current_id());
                let at = row.and_then(|r| order.iter().position(|&x| x as usize == r));
                let after = &order[at.map_or(0, |i| i + 1)..];
                // (In Shuffle, Up next knows only the next one by itself;
                // after the last of a cycle comes the first of a new one.)
                let up = q.up_next(m, usize::MAX).rows;
                let up = &up[..up.len().min(after.len())];
                assert!(
                    up.iter().zip(after).all(|(a, b)| *a == *b as usize),
                    "{step}"
                );
                assert!(shuffle || up.len() == after.len());
            }
            match step % 5 {
                0 => assert_eq!(q.play_next(&extra).len(), 2),
                1 => q.set_current(q.list()[(step * 7) % 12].id),
                _ => assert!(q.advance(modes(step > 20, Repeat::All), true).is_some()),
            }
        }
    }

    #[test]
    fn songs_already_played_come_first_in_shuffle() {
        let mut q = queue(9);
        let m = modes(true, Repeat::Off);
        q.set_current(q.list()[4].id);
        q.list_mut().reshuffle();
        let order = q.play_order(m);
        assert_eq!(order[0], 4);
        for i in 1..9 {
            q.advance(m, false);
            assert_eq!(q.play_order(m), order);
            assert_eq!(q.list().index_of(q.current_id()), Some(order[i] as usize));
        }
        // One chosen by hand plays now; the others keep their order.
        q.list_mut().reshuffle();
        let order = q.play_order(m);
        q.set_current(q.list()[order[6] as usize].id);
        let mut want = order.clone();
        want[1..=6].rotate_right(1);
        assert_eq!(q.play_order(m), want);
    }

    #[test]
    fn play_order_of_nothing() {
        assert!(Queue::new().play_order(modes(true, Repeat::One)).is_empty());
    }
}
