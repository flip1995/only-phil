//! Made-up but realistic lines for a year, so the Wrapped page can be
//! previewed before there is real data (`/wrapped?sample=1`).

use super::{Line, LineStream};
use crate::net::date::Date;

/// A tiny deterministic random generator (64-bit LCG): the same year always
/// gives the same sample.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }

    fn below(&mut self, n: usize) -> usize {
        ((self.next() * n as f64) as usize).min(n - 1)
    }
}

const SHOWS: [(&str, f64); 5] = [
    ("Bundesliga", 0.38),
    ("Formel 1", 0.22),
    ("Champions League", 0.18),
    ("Browser · youtube.com", 0.12),
    ("Browser · twitch.tv", 0.10),
];
const FRIENDS: [&str; 4] = ["Max", "Anna", "Jonas", "Lea"];
/// How likely each friend joins an evening.
const JOINS: [f64; 4] = [0.85, 0.65, 0.5, 0.35];

fn days_from_civil(date: Date) -> i64 {
    // Inverse of Date::from_days (Howard Hinnant's days_from_civil).
    let y = i64::from(date.year) - i64::from(date.month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(date.month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(date.day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

const QUESTIONS: [(&str, [&str; 3]); 4] = [
    ("Who scores first?", ["Home", "Away", "Nobody"]),
    ("Safety car before lap 20?", ["Yes", "No", "Two of them"]),
    ("More than 3 goals?", ["Yes", "No", "Exactly 3"]),
    ("Does the stream crash tonight?", ["Yes", "No", "Twice"]),
];

/// The friend the sample's personal cards show.
pub const SAMPLE_YOU: &str = "Max";

/// About 45 evenings of streaming with four friends with accounts, their
/// points and a few predictions (CET, UTC+1).
pub fn lines(year: i32) -> Vec<Line> {
    let tz = 60;
    let mut rng = Rng(u64::from(year.unsigned_abs()) * 7_919 + 17);
    let start = days_from_civil(Date {
        year,
        month: 1,
        day: 1,
    });
    let end = days_from_civil(Date {
        year: year + 1,
        month: 1,
        day: 1,
    });
    let mut lines = Vec::new();
    for day in start..end {
        let weekday = (day + 4).rem_euclid(7);
        let weekend = weekday == 0 || weekday == 5 || weekday == 6;
        if rng.next() > if weekend { 0.24 } else { 0.06 } {
            continue;
        }
        let show = {
            let mut pick = rng.next();
            SHOWS
                .iter()
                .find(|(_, w)| {
                    pick -= w;
                    pick < 0.0
                })
                .unwrap_or(&SHOWS[0])
                .0
        };
        // Start between 18:30 and 21:30 local, 1.5 to 5 hours (sometimes 7).
        let start_min = 18 * 60 + 30 + rng.below(181) as i64;
        let mut minutes = 90 + rng.below(211) as i64;
        if rng.next() < 0.08 {
            minutes += 120;
        }
        let first_ts = day * 86_400 + start_min * 60 - i64::from(tz) * 60;
        let second = (rng.next() < 0.2).then(|| SHOWS[3 + rng.below(2)].0);
        // Who comes, from when to when (minutes into the evening).
        let mut guests: Vec<(Option<String>, i64, i64, bool)> = Vec::new();
        for (i, name) in FRIENDS.iter().enumerate() {
            if rng.next() < JOINS[i] {
                let from = rng.below(40) as i64;
                let until = minutes - rng.below((minutes / 3) as usize) as i64;
                // Jonas has no IPv6 at home: the relay helps on some evenings.
                let relay = *name == "Jonas" && rng.next() < 0.5;
                guests.push((Some((*name).to_owned()), from, until, relay));
            }
        }
        if rng.next() < 0.3 {
            guests.push((None, 10, minutes / 2, false));
        }
        // 100 points per 5 minutes watched.
        for (name, from, until, _) in &guests {
            let Some(name) = name else { continue };
            let mut m = from + 5;
            while m <= *until {
                lines.push(Line::Pts {
                    ts: first_ts + m * 60,
                    tz,
                    user: name.clone(),
                    n: 100,
                });
                m += 5;
            }
        }
        // Now and then a prediction among the friends who came.
        let bettors: Vec<&String> = guests.iter().filter_map(|(n, ..)| n.as_ref()).collect();
        if bettors.len() >= 2 && rng.next() < 0.45 {
            let (question, answers) = QUESTIONS[rng.below(QUESTIONS.len())];
            let id = lines.len() as u64;
            let ts = first_ts + (minutes / 2) * 60;
            let bets: Vec<(String, usize, u64)> = bettors
                .iter()
                .map(|name| {
                    let amount = [100, 200, 300, 500, 1000][rng.below(5)];
                    ((*name).clone(), rng.below(3), amount)
                })
                .collect();
            for (name, answer, amount) in &bets {
                lines.push(Line::Bet {
                    ts,
                    tz,
                    user: name.clone(),
                    id,
                    answer: *answer,
                    n: *amount,
                });
            }
            let winner = rng.below(3);
            let pot: u64 = bets.iter().map(|b| b.2).sum();
            let winning: u64 = bets.iter().filter(|b| b.1 == winner).map(|b| b.2).sum();
            let payouts = bets
                .iter()
                .map(|(name, answer, amount)| {
                    let got = match (winning, *answer == winner) {
                        (0, _) => 0,
                        (_, true) => pot * amount / winning,
                        (_, false) => 0,
                    };
                    (name.clone(), *amount, got)
                })
                .collect();
            lines.push(Line::Pred {
                ts: ts + 3600,
                tz,
                id,
                question: question.to_owned(),
                state: "resolved".to_owned(),
                winner: Some(answers[winner].to_owned()),
                payouts,
            });
        }
        // Now and then a friend gifts another some points.
        if bettors.len() >= 2 && rng.next() < 0.25 {
            let from = bettors[rng.below(bettors.len())].clone();
            let others: Vec<&&String> = bettors.iter().filter(|n| ***n != from).collect();
            let to = (*others[rng.below(others.len())]).clone();
            lines.push(Line::Gift {
                ts: first_ts + (minutes / 3) * 60,
                tz,
                from,
                to,
                n: [100, 200, 500][rng.below(3)],
            });
        }
        for m in 0..minutes {
            let online: Vec<(Option<String>, bool)> = guests
                .iter()
                .filter(|(_, from, until, _)| (*from..*until).contains(&m))
                .map(|(n, _, _, r)| (n.clone(), *r))
                .collect();
            let names: Vec<Option<String>> = online.iter().map(|(n, _)| n.clone()).collect();
            let relay = online.iter().filter(|(_, r)| *r).count() as u32;
            let direct = online.len() as u64 - u64::from(relay);
            let mut streams = vec![LineStream {
                id: 1,
                label: show.to_owned(),
                viewers: names.clone(),
                relay,
            }];
            if let Some(second) = second.filter(|_| m < minutes / 2) {
                streams.push(LineStream {
                    id: 2,
                    label: second.to_owned(),
                    viewers: names.iter().take(1).cloned().collect(),
                    relay: 0,
                });
            }
            lines.push(Line::Min {
                ts: first_ts + m * 60,
                tz,
                s: 60,
                frames: 1800 * streams.len() as u64,
                streams,
                online: names,
                // About 6 Mbit/s per direct viewer.
                bytes: direct * 45_000_000,
            });
        }
    }
    lines.push(Line::Exit {
        ts: (start + 120) * 86_400 + 21 * 3600,
        tz,
        code: 0xc000_0374,
    });
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wrapped::summary::{summarize, summarize_for};

    #[test]
    fn dates_round_trip() {
        for days in [-1000, 0, 19_000, 20_454, 25_000] {
            assert_eq!(days_from_civil(Date::from_days(days)), days);
        }
    }

    #[test]
    fn sample_looks_like_a_year() {
        let a = summarize(2026, lines(2026));
        assert_eq!(a, summarize(2026, lines(2026)), "deterministic");
        assert!((30..=65).contains(&a.evenings), "{} evenings", a.evenings);
        assert!(a.hours > 80.0, "{} hours", a.hours);
        assert_eq!(a.top.len(), 5);
        assert!(a.people.iter().any(|p| p.name == "Max"));
        assert!(a.peak.as_ref().is_some_and(|p| p.viewers >= 3));
        assert!(a.relay_evenings > 0);
        assert!(a.days.keys().all(|d| d.starts_with("2026")));
        assert_eq!(a.unexpected_exits, 1);
        let (_, you) = summarize_for(2026, lines(2026), Some(SAMPLE_YOU));
        let you = you.unwrap();
        assert!(
            you.hours > 20.0 && you.rank.is_some() && you.of == 4,
            "{you:?}"
        );
        assert!(you.points > 10_000 && you.bets > 3, "{you:?}");
        assert!(you.biggest_win.is_some() && you.boldest_bet.is_some());
        assert!(a.most_generous.is_some(), "sample gifts");
        assert!(you.gifted + you.received > 0, "{you:?}");
    }
}
