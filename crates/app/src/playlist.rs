//! Running playlists: one cursor per screens key, advancing on a timer or on "Next".

use std::collections::HashMap;
use std::time::{Duration, Instant};

use wf_settings::{Playlist, Settings};

/// Small xorshift generator; plenty for shuffling wallpapers.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    pub fn from_clock() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        Self::new(nanos ^ u64::from(std::process::id()) << 32)
    }

    /// Uniform-enough number in `0..n` (`n > 0`).
    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn shuffle(&mut self, v: &mut [usize]) {
        for i in (1..v.len()).rev() {
            v.swap(i, self.below(i + 1));
        }
    }
}

/// Position in one playlist. Shuffled lists play every item once before reshuffling.
pub struct Cursor {
    name: String,
    items: Vec<String>,
    shuffle: bool,
    interval: Duration,
    order: Vec<usize>,
    pos: usize,
    pub next_at: Instant,
}

impl Cursor {
    pub fn new(list: &Playlist, rng: &mut Rng, now: Instant) -> Self {
        let mut c = Self {
            name: list.name.clone(),
            items: list.items.clone(),
            shuffle: list.shuffle,
            interval: Duration::from_secs(u64::from(list.interval_secs.max(1))),
            order: (0..list.items.len()).collect(),
            pos: 0,
            next_at: now,
        };
        if c.shuffle {
            rng.shuffle(&mut c.order);
        }
        c.next_at = now + c.interval;
        c
    }

    /// True when `list` is still the playlist this cursor walks.
    fn matches(&self, list: &Playlist) -> bool {
        self.name == list.name && self.items == list.items && self.shuffle == list.shuffle
    }

    pub fn current(&self) -> Option<&str> {
        self.order.get(self.pos).map(|&i| self.items[i].as_str())
    }

    pub fn advance(&mut self, rng: &mut Rng, now: Instant) {
        self.next_at = now + self.interval;
        if self.order.is_empty() {
            return;
        }
        self.pos += 1;
        if self.pos < self.order.len() {
            return;
        }
        self.pos = 0;
        if self.shuffle {
            let last = self.order[self.order.len() - 1];
            rng.shuffle(&mut self.order);
            // Never show the same wallpaper twice in a row across a reshuffle.
            if self.order.len() > 1 && self.order[0] == last {
                self.order.swap(0, 1);
            }
        }
    }
}

/// Active playlists keyed by screens key (monitor id or [`crate::plan::ALL_SCREENS`]).
#[derive(Default)]
pub struct Playlists {
    cursors: HashMap<String, Cursor>,
}

impl Playlists {
    /// Starts, restarts or stops cursors so they match the settings.
    pub fn sync(&mut self, settings: &Settings, rng: &mut Rng, now: Instant) {
        self.cursors.retain(|key, c| {
            let list = settings.screens.get(key).and_then(|s| settings.playlist(s.playlist.as_deref()?));
            list.is_some_and(|l| c.matches(l))
        });
        for (key, screen) in &settings.screens {
            let Some(list) = screen.playlist.as_deref().and_then(|n| settings.playlist(n)) else { continue };
            if !list.items.is_empty() && !self.cursors.contains_key(key) {
                self.cursors.insert(key.clone(), Cursor::new(list, rng, now));
            }
        }
    }

    pub fn current(&self, key: &str) -> Option<String> {
        self.cursors.get(key)?.current().map(str::to_string)
    }

    pub fn is_empty(&self) -> bool {
        self.cursors.is_empty()
    }

    /// Advances cursors that are due (or all of them with `force`); true if any moved.
    pub fn tick(&mut self, rng: &mut Rng, now: Instant, force: bool) -> bool {
        let mut moved = false;
        for c in self.cursors.values_mut() {
            if force || now >= c.next_at {
                c.advance(rng, now);
                moved = true;
            }
        }
        moved
    }

    /// Moves one screens key's playlist on right away; false when it has none.
    pub fn skip(&mut self, key: &str, rng: &mut Rng, now: Instant) -> bool {
        self.cursors.get_mut(key).map(|c| c.advance(rng, now)).is_some()
    }

    pub fn next_due(&self) -> Option<Instant> {
        self.cursors.values().map(|c| c.next_at).min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn list(n: usize, shuffle: bool) -> Playlist {
        Playlist {
            name: "mix".into(),
            items: (0..n).map(|i| format!("w{i}.mp4")).collect(),
            interval_secs: 60,
            shuffle,
        }
    }

    #[test]
    fn in_order_list_wraps_around() {
        let (mut rng, now) = (Rng::new(1), Instant::now());
        let mut c = Cursor::new(&list(3, false), &mut rng, now);
        let mut seen = vec![c.current().unwrap().to_string()];
        for _ in 0..3 {
            c.advance(&mut rng, now);
            seen.push(c.current().unwrap().to_string());
        }
        assert_eq!(seen, ["w0.mp4", "w1.mp4", "w2.mp4", "w0.mp4"]);
    }

    #[test]
    fn shuffle_plays_everything_once_before_repeating() {
        for seed in 1..50 {
            let (mut rng, now) = (Rng::new(seed), Instant::now());
            let mut c = Cursor::new(&list(7, true), &mut rng, now);
            let mut previous = None;
            for _round in 0..4 {
                let mut round = HashSet::new();
                for _ in 0..7 {
                    let item = c.current().unwrap().to_string();
                    assert_ne!(previous.as_ref(), Some(&item), "same wallpaper twice in a row");
                    assert!(round.insert(item.clone()), "repeat before the round finished");
                    previous = Some(item);
                    c.advance(&mut rng, now);
                }
                assert_eq!(round.len(), 7);
            }
        }
    }

    #[test]
    fn single_item_shuffle_just_repeats() {
        let (mut rng, now) = (Rng::new(9), Instant::now());
        let mut c = Cursor::new(&list(1, true), &mut rng, now);
        c.advance(&mut rng, now);
        assert_eq!(c.current(), Some("w0.mp4"));
    }

    #[test]
    fn timer_and_next_advance_and_sync_follows_settings() {
        let (mut rng, t0) = (Rng::new(3), Instant::now());
        let mut s = Settings { playlists: vec![list(3, false)], ..Settings::default() };
        s.screen_mut("DISPLAY1").playlist = Some("MIX".into()); // names are case-insensitive
        let mut p = Playlists::default();
        p.sync(&s, &mut rng, t0);
        assert_eq!(p.current("DISPLAY1").as_deref(), Some("w0.mp4"));
        assert_eq!(p.next_due(), Some(t0 + Duration::from_secs(60)));

        assert!(!p.tick(&mut rng, t0 + Duration::from_secs(59), false));
        assert!(p.tick(&mut rng, t0 + Duration::from_secs(60), false));
        assert_eq!(p.current("DISPLAY1").as_deref(), Some("w1.mp4"));
        assert!(p.tick(&mut rng, t0 + Duration::from_secs(61), true), "Next skips the wait");
        assert_eq!(p.current("DISPLAY1").as_deref(), Some("w2.mp4"));

        assert!(!p.skip("DISPLAY2", &mut rng, t0), "no playlist there");
        assert!(p.skip("DISPLAY1", &mut rng, t0) && p.skip("DISPLAY1", &mut rng, t0) && p.skip("DISPLAY1", &mut rng, t0));
        p.sync(&s, &mut rng, t0); // unchanged settings keep the position
        assert_eq!(p.current("DISPLAY1").as_deref(), Some("w2.mp4"));
        s.screen_mut("DISPLAY1").playlist = None;
        p.sync(&s, &mut rng, t0);
        assert!(p.is_empty() && p.current("DISPLAY1").is_none());
    }
}
