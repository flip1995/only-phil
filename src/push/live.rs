//! "Phil is live": once per evening, two minutes after the first stream.

/// Streams shorter than this tell nobody.
const WAIT: u64 = 2 * 60;
/// Nothing streamed for this long: the next stream is a new evening.
pub const BREAK: u64 = 30 * 60;

#[derive(Debug, Default)]
pub struct Evening {
    /// Streaming since, as far as it counts for the wait.
    since: Option<u64>,
    /// The last time something was streamed.
    last: u64,
    told: bool,
}

impl Evening {
    /// `told`: friends were told already, and something was streamed at
    /// that time (from before a restart).
    pub fn new(told: Option<u64>) -> Self {
        Self {
            since: None,
            last: told.unwrap_or(0),
            told: told.is_some(),
        }
    }

    /// Call every few seconds; `true`: tell the friends now. While Phil has
    /// it switched off (`!enabled`), nobody was told and the wait starts over.
    pub fn step(&mut self, now: u64, streaming: bool, enabled: bool) -> bool {
        if streaming {
            if now.saturating_sub(self.last) >= BREAK {
                self.told = false;
            }
            self.last = now;
        }
        if !streaming || !enabled {
            self.since = None;
            return false;
        }
        let since = *self.since.get_or_insert(now);
        if self.told || now.saturating_sub(since) < WAIT {
            return false;
        }
        self.told = true;
        true
    }

    /// Streaming, and friends know.
    pub fn told(&self, now: u64) -> bool {
        self.told && self.last == now
    }
}

/// `names`: only those Phil gave his streams, never window titles.
pub fn message(names: &[String]) -> serde_json::Value {
    serde_json::json!({
        "title": "Phil is live",
        "body": names[..names.len().min(3)].join(" · "),
        "tag": "live",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `(until minute, streaming, enabled)` phases; the minutes friends were told.
    fn told(mut evening: Evening, phases: &[(u64, bool, bool)]) -> Vec<u64> {
        const START: u64 = 1_000_000;
        let mut now = START;
        let mut told = Vec::new();
        for &(until, streaming, enabled) in phases {
            while now < START + until * 60 {
                if evening.step(now, streaming, enabled) {
                    told.push((now - START) / 60);
                }
                now += 5;
            }
        }
        told
    }

    #[test]
    fn once_per_evening_after_two_minutes() {
        let new = || Evening::new(None);
        let (on, off) = ((true, true), (false, true));
        let run = |phases: &[(u64, (bool, bool))]| {
            let phases: Vec<_> = phases.iter().map(|&(t, (s, e))| (t, s, e)).collect();
            told(new(), &phases)
        };
        assert_eq!(run(&[(60, on)]), [2]);
        assert_eq!(run(&[(1, on), (60, off)]), [0u64; 0], "stopped again");
        assert_eq!(run(&[(1, on), (5, off), (60, on)]), [7]);
        assert_eq!(run(&[(60, on), (89, off), (120, on)]), [2], "a short break");
        assert_eq!(run(&[(60, on), (91, off), (120, on)]), [2, 93]);
        // Longer than the break, but streaming all the time.
        assert_eq!(run(&[(300, on)]), [2]);
    }

    #[test]
    fn switched_off_for_a_test() {
        // On again: this is the real stream.
        let phases = [(10, true, false), (12, false, false), (60, true, true)];
        assert_eq!(told(Evening::new(None), &phases), [14]);
        // Off and on again later doesn't tell them twice.
        let phases = [(10, true, true), (60, true, false), (90, true, true)];
        assert_eq!(told(Evening::new(None), &phases), [2]);
    }

    #[test]
    fn a_restart_does_not_tell_again() {
        assert_eq!(
            told(Evening::new(Some(1_000_000 - 600)), &[(60, true, true)]),
            [0u64; 0]
        );
        assert_eq!(
            told(Evening::new(Some(1_000_000 - 7200)), &[(60, true, true)]),
            [2]
        );
    }

    #[test]
    fn only_a_few_names() {
        let names = ["a", "b", "c", "d"].map(str::to_owned);
        assert_eq!(message(&names)["body"], "a · b · c");
        assert_eq!(message(&[])["body"], "");
    }
}
