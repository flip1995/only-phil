//! The monthly ranking: who got the most points from watching and
//! predictions. Gifts and points from Phil don't count. The PC counts; the
//! Worker, built with this file too, only shows it.

use serde_json::{Value, json};

use super::accounts::fold;
use crate::db::{Db, DbError, Row, Stmt, int, text};
use crate::net::date::Date;
use crate::sql;

/// The month (YYYY-MM) at `now` where the clock is `minutes` from UTC, and
/// the one before.
fn months(now: u64, minutes: i64) -> (String, String) {
    let Date { year, month, .. } =
        Date::from_days((now as i64 + minutes * 60).div_euclid(24 * 3600));
    let before = match month {
        1 => (year - 1, 12),
        _ => (year, month - 1),
    };
    (
        format!("{year:04}-{month:02}"),
        format!("{:04}-{:02}", before.0, before.1),
    )
}

/// Counts points (below 0: lost) in the month of `at`.
pub fn count(at: u64, minutes: i64, points: &[(String, i64)]) -> Vec<Stmt> {
    let (month, _) = months(at, minutes);
    points
        .iter()
        .filter(|(_, points)| *points != 0)
        .map(|(name, points)| {
            sql!(
                "INSERT INTO monthly_points (month, name_key, points) \
                 SELECT ?1, name_key, CAST(?3 AS INTEGER) FROM accounts WHERE name_key = ?2 \
                 ON CONFLICT (month, name_key) DO UPDATE SET points = points + excluded.points",
                month,
                fold(name),
                points
            )
        })
        .collect()
}

/// This month's ranking and last month's winners, for the friend `me`.
/// Friends who hide themselves aren't in it.
pub async fn show(db: &Db, me: &str, now: u64, minutes: i64) -> Result<Value, DbError> {
    let (month, last) = months(now, minutes);
    let rows = db
        .query(vec![
            sql!(
                "SELECT p.month, p.name_key, p.points, a.username FROM monthly_points p \
                 JOIN accounts a ON a.name_key = p.name_key \
                 WHERE p.month IN (?1, ?2) \
                   AND p.name_key NOT IN (SELECT name_key FROM ranking_hidden) \
                 ORDER BY p.points DESC, a.name_key",
                month,
                last
            ),
            sql!("SELECT 1 AS n FROM ranking_hidden WHERE name_key = ?1", me),
        ])
        .await?;
    let of = |month: &str| -> Vec<&Row> {
        let rows = rows[0].iter();
        rows.filter(|r| text(r, "month") == month).collect()
    };
    let (current, before) = (of(&month), of(&last));
    let friends: Vec<Value> = current
        .iter()
        .map(|r| {
            let points = int(r, "points");
            // The same points: the same place.
            let ahead = current.iter().filter(|o| int(o, "points") > points);
            json!({
                "place": ahead.count() + 1,
                "name": text(r, "username"),
                "points": points,
                "me": text(r, "name_key") == me,
            })
        })
        .collect();
    let most = before.first().map_or(0, |r| int(r, "points"));
    let winners = before.iter().filter(|r| int(r, "points") == most);
    let winners: Vec<String> = winners.map(|r| text(r, "username")).collect();
    Ok(json!({
        "month": month,
        "friends": friends,
        "last": (most > 0).then(|| json!({ "month": last, "names": winners, "points": most })),
        "hidden": !rows[1].is_empty(),
    }))
}

/// Takes a friend out of the ranking, or back in. The points keep counting.
pub async fn hide(db: &Db, me: &str, hidden: bool) -> Result<(), String> {
    let stmt = match hidden {
        true => sql!(
            "INSERT INTO ranking_hidden (name_key) VALUES (?1) ON CONFLICT DO NOTHING",
            me
        ),
        false => sql!("DELETE FROM ranking_hidden WHERE name_key = ?1", me),
    };
    let result = db.query(vec![stmt]).await;
    result.map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months_are_phils() {
        let both = |now, minutes| months(now, minutes);
        // 2026-12-31 23:30 UTC.
        let now = 1_798_759_800;
        assert_eq!(both(now, 0), ("2026-12".into(), "2026-11".into()));
        assert_eq!(both(now, 60), ("2027-01".into(), "2026-12".into()));
    }
}
