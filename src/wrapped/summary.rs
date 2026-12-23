//! A year's numbers for the Wrapped page, from the collector's lines, read
//! once in time order. With an account name, also that friend's own year
//! ([`You`]).
//!
//! Evenings run from 06:00 to 06:00 local time, so a stream that goes past
//! midnight still counts for the evening it started. A session is streaming
//! without a gap of 10 minutes or more.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Serialize;

use super::Line;
use crate::net::date::Date;

/// A pause this long ends a session.
const SESSION_GAP_SECS: i64 = 10 * 60;
/// Evenings start at 06:00: earlier hours count for the evening before.
const EVENING_SHIFT_SECS: i64 = 6 * 3600;
const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Summary {
    pub year: i32,
    /// Made-up data to preview the page.
    pub sample: bool,
    pub hours: f64,
    pub evenings: u32,
    /// Hours per evening (`YYYY-MM-DD`), for the calendar.
    pub days: BTreeMap<String, f64>,
    pub longest: Option<Session>,
    /// The latest a session ended (counted past midnight).
    pub latest: Option<TimeOfNight>,
    pub weekday_hours: [f64; 7],
    pub favorite_weekday: Option<String>,
    pub hour_hours: [f64; 24],
    pub favorite_hour: Option<u32>,
    /// Up to five streams by hours.
    pub top: Vec<Ranked>,
    pub peak: Option<Peak>,
    /// Hours of open viewer pages while something was streamed.
    pub friend_hours: f64,
    /// Average open viewer pages per streamed minute.
    pub avg_viewers: f64,
    /// Named friends by watch hours.
    pub people: Vec<Person>,
    pub most_loyal: Option<Person>,
    pub night_owl: Option<NightOwl>,
    /// Hours friends watched through the Cloudflare relay.
    pub relay_hours: f64,
    /// Evenings on which the relay helped someone.
    pub relay_evenings: u32,
    pub gb_direct: f64,
    pub frames: u64,
    pub first: Option<String>,
    pub last: Option<String>,
    pub unexpected_exits: u32,
    /// Who gifted friends the most points.
    pub most_generous: Option<Generous>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Generous {
    pub name: String,
    /// Points gifted in total, in how many gifts.
    pub total: u64,
    pub count: u32,
    /// Who got the most from them.
    pub top_recipient: Option<String>,
}

/// Gifts by one giver: total, count, points per recipient.
#[derive(Default)]
struct GiverAcc {
    total: u64,
    count: u32,
    to: HashMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Session {
    pub date: String,
    pub start: String,
    pub end: String,
    pub hours: f64,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TimeOfNight {
    pub date: String,
    pub time: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Ranked {
    pub label: String,
    pub hours: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Peak {
    pub date: String,
    pub viewers: u32,
    /// Named friends that night (others were unnamed).
    pub names: Vec<String>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Person {
    pub name: String,
    pub hours: f64,
    pub evenings: u32,
}

/// One friend's own year (only sent to that friend).
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct You {
    pub name: String,
    pub hours: f64,
    pub evenings: u32,
    /// The stream they watched most.
    pub favorite: Option<Ranked>,
    /// Their place by watch hours, among `of` friends with an account.
    pub rank: Option<u32>,
    pub of: u32,
    /// The latest they watched (counted past midnight).
    pub latest: Option<TimeOfNight>,
    /// Their longest stretch of watching (gaps under 10 minutes).
    pub longest: Option<Session>,
    /// Points earned by watching.
    pub points: u64,
    /// Predictions they put points on, and won (got back more than staked).
    pub bets: u32,
    pub won: u32,
    pub biggest_win: Option<Pick>,
    /// Their biggest single stake.
    pub boldest_bet: Option<Pick>,
    /// Points won minus points lost on predictions.
    pub net: i64,
    /// Points gifted to friends, and received from them.
    pub gifted: u64,
    pub received: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Pick {
    pub question: String,
    pub points: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct NightOwl {
    pub name: String,
    pub date: String,
    pub time: String,
}

/// The local date of a moment (`tz`: minutes east of UTC).
pub fn local_date(ts: i64, tz: i32) -> Date {
    Date::from_days((ts + i64::from(tz) * 60).div_euclid(86_400))
}

fn local_secs(ts: i64, tz: i32) -> i64 {
    ts + i64::from(tz) * 60
}

/// The evening a moment belongs to (days start at 06:00).
fn evening(ts: i64, tz: i32) -> Date {
    Date::from_days((local_secs(ts, tz) - EVENING_SHIFT_SECS).div_euclid(86_400))
}

/// Minutes since 06:00 local: bigger is later in the night.
fn lateness(ts: i64, tz: i32) -> i64 {
    (local_secs(ts, tz) - EVENING_SHIFT_SECS).rem_euclid(86_400) / 60
}

fn clock(ts: i64, tz: i32) -> String {
    let minute = local_secs(ts, tz).rem_euclid(86_400) / 60;
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// How late (minutes since 06:00), and the moment (Unix seconds, UTC offset).
type Late = (i64, i64, i32);

#[derive(Default)]
struct PersonAcc {
    secs: f64,
    evenings: BTreeSet<Date>,
    latest: Option<Late>,
}

struct SessionAcc {
    start: (i64, i32),
    end: (i64, i32),
    labels: HashMap<String, f64>,
}

impl SessionAcc {
    fn finish(self) -> Session {
        Session {
            date: evening(self.start.0, self.start.1).to_string(),
            start: clock(self.start.0, self.start.1),
            end: clock(self.end.0, self.end.1),
            hours: round1((self.end.0 - self.start.0) as f64 / 3600.0),
            label: top_label(&self.labels),
        }
    }
}

fn top_label(labels: &HashMap<String, f64>) -> Option<String> {
    labels
        .iter()
        .max_by(|a, b| a.1.total_cmp(b.1).then_with(|| b.0.cmp(a.0)))
        .map(|(l, _)| l.clone())
}

/// Sums up a year. Lines may come in any order of kinds but in time order.
#[cfg_attr(not(test), allow(dead_code))]
pub fn summarize(year: i32, lines: impl IntoIterator<Item = Line>) -> Summary {
    summarize_for(year, lines, None).0
}

/// What [`summarize_for`] tracks about the asking friend.
#[derive(Default)]
struct YouAcc {
    secs: f64,
    evenings: BTreeSet<Date>,
    latest: Option<Late>,
    labels: HashMap<String, f64>,
    session: Option<SessionAcc>,
    longest: Option<Session>,
    points: u64,
    bet_ids: BTreeSet<u64>,
    /// Per prediction: question, staked, got back (the last line wins).
    preds: BTreeMap<u64, (String, u64, u64)>,
    gifted: u64,
    received: u64,
}

/// [`summarize`], plus `user`'s own year if they have any data in it.
pub fn summarize_for(
    year: i32,
    lines: impl IntoIterator<Item = Line>,
    user: Option<&str>,
) -> (Summary, Option<You>) {
    let mut you = YouAcc::default();
    let mut out = Summary {
        year,
        ..Summary::default()
    };
    let mut stream_secs = 0.0;
    let mut days: BTreeMap<Date, f64> = BTreeMap::new();
    let mut labels: HashMap<String, f64> = HashMap::new();
    let mut evening_labels: HashMap<Date, HashMap<String, f64>> = HashMap::new();
    let mut people: HashMap<String, PersonAcc> = HashMap::new();
    let mut relay_evenings: BTreeSet<Date> = BTreeSet::new();
    let mut viewer_secs = 0.0;
    let mut bytes: u64 = 0;
    let mut peak: Option<(u32, Date, Vec<Option<String>>)> = None;
    let mut session: Option<SessionAcc> = None;
    let mut longest: Option<Session> = None;
    let mut latest: Option<Late> = None;
    let mut givers: HashMap<String, GiverAcc> = HashMap::new();

    let close = |s: SessionAcc, longest: &mut Option<Session>, latest: &mut Option<Late>| {
        let late = lateness(s.end.0, s.end.1);
        if latest.is_none_or(|(l, _, _)| late > l) {
            *latest = Some((late, s.end.0, s.end.1));
        }
        let finished = s.finish();
        if longest.as_ref().is_none_or(|l| finished.hours > l.hours) {
            *longest = Some(finished);
        }
    };

    for line in lines {
        let Line::Min {
            ts,
            tz,
            s,
            streams,
            online,
            bytes: b,
            frames,
        } = line
        else {
            match line {
                Line::Exit { .. } => out.unexpected_exits += 1,
                Line::Gift { from, to, n, .. } => {
                    if Some(from.as_str()) == user {
                        you.gifted += n;
                    }
                    if Some(to.as_str()) == user {
                        you.received += n;
                    }
                    let giver = givers.entry(from).or_default();
                    giver.total += n;
                    giver.count += 1;
                    *giver.to.entry(to).or_default() += n;
                }
                Line::Pts { user: u, n, .. } if Some(u.as_str()) == user => you.points += n,
                Line::Bet { user: u, id, .. } if Some(u.as_str()) == user => {
                    you.bet_ids.insert(id);
                }
                Line::Pred {
                    id,
                    question,
                    payouts,
                    ..
                } => {
                    if let Some((_, staked, got)) =
                        payouts.iter().find(|(u, _, _)| Some(u.as_str()) == user)
                    {
                        you.bet_ids.insert(id);
                        you.preds.insert(id, (question, *staked, *got));
                    }
                }
                _ => {}
            }
            continue;
        };
        bytes += b;
        out.frames += frames;
        if streams.is_empty() {
            continue;
        }
        let secs = f64::from(s);
        let day = evening(ts, tz);
        stream_secs += secs;
        *days.entry(day).or_default() += secs;
        let local = local_secs(ts, tz);
        let weekday = (local.div_euclid(86_400) + 4).rem_euclid(7) as usize;
        out.weekday_hours[weekday] += secs / 3600.0;
        out.hour_hours[(local.rem_euclid(86_400) / 3600) as usize] += secs / 3600.0;

        let mut line_labels: Vec<&str> = streams.iter().map(|s| s.label.as_str()).collect();
        line_labels.sort_unstable();
        line_labels.dedup();
        for label in &line_labels {
            *labels.entry((*label).to_owned()).or_default() += secs;
            *evening_labels
                .entry(day)
                .or_default()
                .entry((*label).to_owned())
                .or_default() += secs;
        }

        // Sessions: a gap of 10 minutes or more starts a new one.
        let end = ts + i64::from(s);
        match &mut session {
            Some(open) if ts - open.end.0 < SESSION_GAP_SECS => open.end = (end, tz),
            _ => {
                if let Some(done) = session.take() {
                    close(done, &mut longest, &mut latest);
                }
                session = Some(SessionAcc {
                    start: (ts, tz),
                    end: (end, tz),
                    labels: HashMap::new(),
                });
            }
        }
        if let Some(open) = &mut session {
            for label in &line_labels {
                *open.labels.entry((*label).to_owned()).or_default() += secs;
            }
        }

        // Audience: an account counts once however many pages it has open.
        let mut named: Vec<&String> = online.iter().flatten().collect();
        named.sort_unstable();
        named.dedup();
        let guests = online.iter().filter(|n| n.is_none()).count();
        let count = (named.len() + guests) as u32;
        viewer_secs += f64::from(count) * secs;
        if count > 0 && peak.as_ref().is_none_or(|(p, _, _)| count > *p) {
            peak = Some((count, day, online.clone()));
        }
        if let Some(me) = user.filter(|me| named.iter().any(|n| n.as_str() == *me)) {
            you.secs += secs;
            you.evenings.insert(day);
            let late = lateness(end, tz);
            if you.latest.is_none_or(|(l, _, _)| late > l) {
                you.latest = Some((late, end, tz));
            }
            for stream in &streams {
                if stream.viewers.iter().flatten().any(|v| v == me) {
                    *you.labels.entry(stream.label.clone()).or_default() += secs;
                }
            }
            match &mut you.session {
                Some(open) if ts - open.end.0 < SESSION_GAP_SECS => open.end = (end, tz),
                _ => {
                    if let Some(done) = you.session.take() {
                        let done = done.finish();
                        if you.longest.as_ref().is_none_or(|l| done.hours > l.hours) {
                            you.longest = Some(done);
                        }
                    }
                    you.session = Some(SessionAcc {
                        start: (ts, tz),
                        end: (end, tz),
                        labels: HashMap::new(),
                    });
                }
            }
            if let Some(open) = &mut you.session {
                for stream in &streams {
                    if stream.viewers.iter().flatten().any(|v| v == me) {
                        *open.labels.entry(stream.label.clone()).or_default() += secs;
                    }
                }
            }
        }
        for name in named {
            let person = people.entry(name.clone()).or_default();
            person.secs += secs;
            person.evenings.insert(day);
            let late = lateness(end, tz);
            if person.latest.is_none_or(|(l, _, _)| late > l) {
                person.latest = Some((late, end, tz));
            }
        }
        let relay: u32 = streams.iter().map(|s| s.relay).sum();
        if relay > 0 {
            out.relay_hours += f64::from(relay) * secs / 3600.0;
            relay_evenings.insert(day);
        }
    }
    if let Some(done) = session.take() {
        close(done, &mut longest, &mut latest);
    }

    out.hours = round1(stream_secs / 3600.0);
    out.evenings = days.len() as u32;
    out.first = days.keys().next().map(Date::to_string);
    out.last = days.keys().next_back().map(Date::to_string);
    out.days = days
        .into_iter()
        .map(|(d, s)| (d.to_string(), round1(s / 3600.0)))
        .collect();
    out.longest = longest;
    out.latest = latest.map(|(_, ts, tz)| TimeOfNight {
        date: evening(ts - 1, tz).to_string(),
        time: clock(ts, tz),
    });
    for h in out
        .weekday_hours
        .iter_mut()
        .chain(out.hour_hours.iter_mut())
    {
        *h = round1(*h);
    }
    out.favorite_weekday = argmax(&out.weekday_hours).map(|i| WEEKDAYS[i].to_owned());
    out.favorite_hour = argmax(&out.hour_hours).map(|i| i as u32);
    let mut top: Vec<Ranked> = labels
        .into_iter()
        .map(|(label, s)| Ranked {
            label,
            hours: round1(s / 3600.0),
        })
        .collect();
    top.sort_by(|a, b| {
        b.hours
            .total_cmp(&a.hours)
            .then_with(|| a.label.cmp(&b.label))
    });
    top.truncate(5);
    out.top = top;
    out.peak = peak.map(|(viewers, day, online)| {
        let mut names: Vec<String> = online.into_iter().flatten().collect();
        names.sort_by_key(|n| n.to_lowercase());
        names.dedup();
        Peak {
            date: day.to_string(),
            viewers,
            names,
            label: evening_labels.get(&day).and_then(top_label),
        }
    });
    out.friend_hours = round1(viewer_secs / 3600.0);
    out.avg_viewers = if stream_secs > 0.0 {
        round1(viewer_secs / stream_secs)
    } else {
        0.0
    };
    let mut ranked: Vec<(Person, Option<Late>)> = people
        .into_iter()
        .map(|(name, p)| {
            (
                Person {
                    name,
                    hours: round1(p.secs / 3600.0),
                    evenings: p.evenings.len() as u32,
                },
                p.latest,
            )
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.0.hours
            .total_cmp(&a.0.hours)
            .then_with(|| a.0.name.cmp(&b.0.name))
    });
    out.most_loyal = ranked
        .iter()
        .max_by(|a, b| {
            a.0.evenings
                .cmp(&b.0.evenings)
                .then_with(|| a.0.hours.total_cmp(&b.0.hours))
        })
        .map(|(p, _)| p.clone());
    out.night_owl = ranked
        .iter()
        .filter_map(|(p, latest)| latest.map(|l| (p, l)))
        .max_by_key(|(_, (late, _, _))| *late)
        .map(|(p, (_, ts, tz))| NightOwl {
            name: p.name.clone(),
            date: evening(ts - 1, tz).to_string(),
            time: clock(ts, tz),
        });
    out.people = ranked.into_iter().map(|(p, _)| p).collect();
    out.relay_hours = round1(out.relay_hours);
    out.relay_evenings = relay_evenings.len() as u32;
    out.gb_direct = (bytes as f64 / 1e9 * 100.0).round() / 100.0;
    out.most_generous = givers
        .into_iter()
        .max_by(|a, b| a.1.total.cmp(&b.1.total).then_with(|| b.0.cmp(&a.0)))
        .map(|(name, g)| Generous {
            name,
            total: g.total,
            count: g.count,
            top_recipient: g
                .to
                .into_iter()
                .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
                .map(|(n, _)| n),
        });
    let you = user.and_then(|me| finish_you(me, you, &out));
    (out, you)
}

/// The friend's own numbers, if they watched or played this year.
fn finish_you(me: &str, mut acc: YouAcc, out: &Summary) -> Option<You> {
    if acc.secs == 0.0
        && acc.points == 0
        && acc.bet_ids.is_empty()
        && acc.gifted == 0
        && acc.received == 0
    {
        return None;
    }
    if let Some(done) = acc.session.take() {
        let done = done.finish();
        if acc.longest.as_ref().is_none_or(|l| done.hours > l.hours) {
            acc.longest = Some(done);
        }
    }
    let rank = out
        .people
        .iter()
        .position(|p| p.name == me)
        .map(|i| i as u32 + 1);
    let favorite = acc
        .labels
        .iter()
        .filter(|(_, s)| **s > 0.0)
        .max_by(|a, b| a.1.total_cmp(b.1).then_with(|| b.0.cmp(a.0)))
        .map(|(label, s)| Ranked {
            label: label.clone(),
            hours: round1(s / 3600.0),
        });
    let preds: Vec<&(String, u64, u64)> = acc.preds.values().collect();
    let pick = |(q, points): (&String, u64)| Pick {
        question: q.clone(),
        points,
    };
    Some(You {
        name: me.to_owned(),
        hours: round1(acc.secs / 3600.0),
        evenings: acc.evenings.len() as u32,
        favorite,
        rank,
        of: out.people.len() as u32,
        latest: acc.latest.map(|(_, ts, tz)| TimeOfNight {
            date: evening(ts - 1, tz).to_string(),
            time: clock(ts, tz),
        }),
        longest: acc.longest,
        points: acc.points,
        bets: acc.bet_ids.len() as u32,
        won: preds.iter().filter(|(_, staked, got)| got > staked).count() as u32,
        biggest_win: preds
            .iter()
            .filter(|(_, staked, got)| got > staked)
            .max_by_key(|(_, staked, got)| got - staked)
            .map(|(q, staked, got)| pick((q, got - staked))),
        boldest_bet: preds
            .iter()
            .filter(|(_, staked, _)| *staked > 0)
            .max_by_key(|(_, staked, _)| *staked)
            .map(|(q, staked, _)| pick((q, *staked))),
        net: preds
            .iter()
            .map(|(_, staked, got)| *got as i64 - *staked as i64)
            .sum(),
        gifted: acc.gifted,
        received: acc.received,
    })
}

/// The index of the biggest value, if any is above zero.
fn argmax(values: &[f64]) -> Option<usize> {
    values
        .iter()
        .enumerate()
        .filter(|(_, v)| **v > 0.0)
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wrapped::LineStream;

    /// 2026-03-14 20:00 UTC.
    const SAT_20_UTC: i64 = 1_773_518_400;

    fn minute(ts: i64, tz: i32, label: &str, online: &[Option<&str>], relay: u32) -> Line {
        let online: Vec<Option<String>> = online.iter().map(|n| n.map(str::to_owned)).collect();
        Line::Min {
            ts,
            tz,
            s: 60,
            streams: vec![LineStream {
                id: 1,
                label: label.into(),
                viewers: online.clone(),
                relay,
            }],
            online,
            bytes: 1_000_000,
            frames: 1800,
        }
    }

    fn stretch(
        from: i64,
        minutes: i64,
        tz: i32,
        label: &str,
        online: &[Option<&str>],
    ) -> Vec<Line> {
        (0..minutes)
            .map(|m| minute(from + m * 60, tz, label, online, 0))
            .collect()
    }

    #[test]
    fn gifts_find_the_most_generous_and_count_for_you() {
        let gift = |from: &str, to: &str, n| Line::Gift {
            ts: SAT_20_UTC,
            tz: 60,
            from: from.into(),
            to: to.into(),
            n,
        };
        let lines = vec![
            gift("Max", "Anna", 300),
            gift("Max", "Jonas", 100),
            gift("Anna", "Max", 350),
            gift("Max", "Anna", 50),
        ];
        let (s, you) = summarize_for(2026, lines.clone(), Some("Anna"));
        assert_eq!(
            s.most_generous,
            Some(Generous {
                name: "Max".into(),
                total: 450,
                count: 3,
                top_recipient: Some("Anna".into()),
            })
        );
        let you = you.expect("gifts alone make a personal year");
        assert_eq!((you.gifted, you.received), (350, 350));
        assert!(summarize(2026, Vec::new()).most_generous.is_none());
    }

    #[test]
    fn sessions_split_at_gaps_of_ten_minutes() {
        let mut lines = stretch(SAT_20_UTC, 60, 0, "A", &[]);
        // 9 minutes later: same session.
        lines.extend(stretch(SAT_20_UTC + 69 * 60, 33, 0, "A", &[]));
        // 2 hours later: a new, shorter session.
        lines.extend(stretch(SAT_20_UTC + 4 * 3600, 20, 0, "B", &[]));
        let s = summarize(2026, lines);
        let longest = s.longest.unwrap();
        assert_eq!(
            (longest.start.as_str(), longest.end.as_str()),
            ("20:00", "21:42")
        );
        assert_eq!(longest.hours, 1.7);
        assert_eq!(longest.label.as_deref(), Some("A"));
        assert_eq!(s.hours, 1.9);
        assert_eq!(s.evenings, 1);
        assert_eq!(s.favorite_weekday.as_deref(), Some("Saturday"));
        assert_eq!(s.favorite_hour, Some(20));
    }

    #[test]
    fn late_nights_use_local_time_and_count_for_the_evening_before() {
        // 23:30-01:10 UTC, at UTC+1: 00:30-02:10 local on Sunday.
        let lines = stretch(SAT_20_UTC + 3 * 3600 + 1800, 100, 60, "F1", &[Some("Max")]);
        let s = summarize(2026, lines);
        let latest = s.latest.unwrap();
        assert_eq!(
            (latest.date.as_str(), latest.time.as_str()),
            ("2026-03-14", "02:10")
        );
        assert_eq!(s.days.keys().collect::<Vec<_>>(), ["2026-03-14"]);
        let owl = s.night_owl.unwrap();
        assert_eq!((owl.name.as_str(), owl.time.as_str()), ("Max", "02:10"));
        // A session ending at 05:59 is later than one ending at 23:00.
        assert_eq!(lateness(SAT_20_UTC + 9 * 3600 + 59 * 60, 0), 23 * 60 + 59);
    }

    #[test]
    fn rankings_peak_and_relay() {
        let day = 86_400;
        let mut lines = stretch(
            SAT_20_UTC,
            120,
            0,
            "Bundesliga",
            &[Some("Max"), Some("Anna")],
        );
        lines.extend(stretch(SAT_20_UTC + day, 60, 0, "F1", &[Some("Max")]));
        lines.extend(stretch(
            SAT_20_UTC + 2 * day,
            30,
            0,
            "Bundesliga",
            &[Some("Anna"), Some("Max"), None],
        ));
        lines.push(minute(SAT_20_UTC + 3 * day, 0, "F1", &[Some("Jonas")], 1));
        lines.push(Line::Exit {
            ts: SAT_20_UTC,
            tz: 0,
            code: 5,
        });
        let s = summarize(2026, lines);
        assert_eq!(s.top[0].label, "Bundesliga");
        assert_eq!(s.top[0].hours, 2.5);
        assert_eq!(s.people[0].name, "Max");
        assert_eq!(s.people[0].hours, 3.5);
        assert_eq!(s.most_loyal.as_ref().unwrap().name, "Max");
        assert_eq!(s.most_loyal.as_ref().unwrap().evenings, 3);
        let peak = s.peak.unwrap();
        assert_eq!(peak.viewers, 3);
        assert_eq!(peak.date, "2026-03-16");
        assert_eq!(peak.names, ["Anna", "Max"]);
        assert_eq!(peak.label.as_deref(), Some("Bundesliga"));
        assert_eq!(s.relay_evenings, 1);
        assert_eq!(s.unexpected_exits, 1);
        assert_eq!(s.evenings, 4);
        assert_eq!(s.first.as_deref(), Some("2026-03-14"));
        assert_eq!(s.last.as_deref(), Some("2026-03-17"));
    }

    #[test]
    fn your_own_year() {
        let day = 86_400;
        let mut lines = stretch(
            SAT_20_UTC,
            120,
            0,
            "Bundesliga",
            &[Some("Max"), Some("Anna")],
        );
        // Anna leaves for 15 minutes on the second evening: two sessions.
        lines.extend(stretch(
            SAT_20_UTC + day,
            30,
            0,
            "F1",
            &[Some("Anna"), Some("Anna")],
        ));
        lines.extend(stretch(
            SAT_20_UTC + day + 45 * 60,
            200,
            60,
            "F1",
            &[Some("Anna")],
        ));
        lines.push(Line::Pts {
            ts: SAT_20_UTC,
            tz: 0,
            user: "Anna".into(),
            n: 100,
        });
        lines.push(Line::Pts {
            ts: SAT_20_UTC,
            tz: 0,
            user: "Max".into(),
            n: 900,
        });
        let pred = |id, staked, got, state: &str| Line::Pred {
            ts: SAT_20_UTC,
            tz: 0,
            id,
            question: format!("Q{id}"),
            state: state.into(),
            winner: None,
            payouts: vec![("Anna".into(), staked, got), ("Max".into(), 50, 0)],
        };
        lines.push(pred(1, 300, 900, "resolved"));
        lines.push(pred(2, 500, 0, "resolved"));
        lines.push(pred(3, 200, 600, "resolved"));
        // Prediction 3 was undone later: nothing won, nothing lost.
        lines.push(pred(3, 200, 200, "refunded"));
        lines.push(Line::Bet {
            ts: SAT_20_UTC,
            tz: 0,
            user: "Anna".into(),
            id: 4,
            answer: 0,
            n: 100,
        });
        let (summary, you) = summarize_for(2026, lines.clone(), Some("Anna"));
        let you = you.unwrap();
        assert_eq!(you.name, "Anna");
        // 2 h + 0.5 h + 3.3 h; a second tab doesn't count twice.
        assert_eq!(you.hours, 5.8);
        assert_eq!(you.evenings, 2);
        assert_eq!((you.rank, you.of), (Some(1), 2));
        assert_eq!(summary.people[0].name, "Anna");
        let favorite = you.favorite.unwrap();
        assert_eq!((favorite.label.as_str(), favorite.hours), ("F1", 3.8));
        let longest = you.longest.unwrap();
        assert_eq!((longest.hours, longest.label.as_deref()), (3.3, Some("F1")));
        // The second stretch ends 00:05 UTC, at UTC+1 that's 01:05.
        assert_eq!(you.latest.unwrap().time, "01:05");
        assert_eq!(you.points, 100);
        assert_eq!((you.bets, you.won), (4, 1));
        assert_eq!(
            you.biggest_win.unwrap(),
            Pick {
                question: "Q1".into(),
                points: 600
            }
        );
        assert_eq!(
            you.boldest_bet.unwrap(),
            Pick {
                question: "Q2".into(),
                points: 500
            }
        );
        assert_eq!(you.net, 600 - 500);
        // Max: second place, lost 150 points on predictions.
        let max = summarize_for(2026, lines.clone(), Some("Max")).1.unwrap();
        assert_eq!(
            (max.rank, max.points, max.net, max.won),
            (Some(2), 900, -150, 0)
        );
        // Someone without any data gets no personal year.
        assert!(summarize_for(2026, lines, Some("Lea")).1.is_none());
    }

    #[test]
    fn empty_year() {
        let s = summarize(2026, Vec::new());
        assert_eq!(s.evenings, 0);
        assert!(s.longest.is_none() && s.peak.is_none() && s.favorite_weekday.is_none());
    }
}
