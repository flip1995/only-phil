//! Predictions: the stored form and the pure rules (payouts, refunds,
//! limits), kept apart from locking and saving so they are easy to test.
//!
//! Payout rule: the whole pot goes to the bettors on the winning answer, in
//! proportion to their stakes, rounded down; what rounding leaves over goes
//! to the biggest winning stake (on a tie, the earliest bet). If nobody picked
//! the winning answer, every stake is lost (the pot goes to nobody).

use serde::{Deserialize, Serialize};

pub const MAX_QUESTION: usize = 120;
pub const MAX_ANSWER: usize = 60;
pub const MIN_ANSWERS: usize = 2;
pub const MAX_ANSWERS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Taking bets.
    Open,
    /// No more bets; waiting for the result.
    Locked,
    Resolved,
    /// Ended without a result: every stake went back.
    Cancelled,
    /// Resolved, then undone: everybody ends as if they never bet.
    Refunded,
}

impl State {
    pub fn unresolved(self) -> bool {
        matches!(self, State::Open | State::Locked)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            State::Open => "open",
            State::Locked => "locked",
            State::Resolved => "resolved",
            State::Cancelled => "cancelled",
            State::Refunded => "refunded",
        }
    }
}

/// One account's stake on a prediction (more points can be added, always on
/// the same answer). Bets are kept in the order they were first placed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bet {
    pub user: String,
    pub answer: usize,
    pub amount: u64,
}

/// What an account got back when the prediction ended (stake included).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Payout {
    pub user: String,
    pub got: u64,
}

/// Points a refund couldn't take back because the account had spent them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shortfall {
    pub user: String,
    pub missing: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prediction {
    pub id: u64,
    pub question: String,
    pub answers: Vec<String>,
    /// The account that bought it (it may lock and resolve it); `None`: Phil.
    #[serde(default)]
    pub creator: Option<String>,
    pub state: State,
    #[serde(default)]
    pub winner: Option<usize>,
    #[serde(default)]
    pub bets: Vec<Bet>,
    #[serde(default)]
    pub payouts: Vec<Payout>,
    #[serde(default)]
    pub shortfalls: Vec<Shortfall>,
    /// Unix seconds.
    pub created: u64,
    #[serde(default)]
    pub ended: Option<u64>,
}

impl Prediction {
    pub fn pot(&self) -> u64 {
        self.bets.iter().map(|b| b.amount).sum()
    }

    /// Points and bettors per answer.
    pub fn pools(&self) -> Vec<(u64, u32)> {
        let mut pools = vec![(0, 0); self.answers.len()];
        for bet in &self.bets {
            if let Some(pool) = pools.get_mut(bet.answer) {
                pool.0 += bet.amount;
                pool.1 += 1;
            }
        }
        pools
    }

    pub fn bet_of(&self, user: &str) -> Option<&Bet> {
        self.bets.iter().find(|b| b.user == user)
    }

    pub fn got(&self, user: &str) -> u64 {
        self.payouts
            .iter()
            .find(|p| p.user == user)
            .map_or(0, |p| p.got)
    }

    /// As the page of the friend `me` shows it.
    pub fn view_for(&self, me: &str) -> PredictionView {
        let pot = self.pot();
        let answers = self
            .answers
            .iter()
            .zip(self.pools())
            .map(|(text, (points, bettors))| AnswerView {
                text: text.clone(),
                points,
                bettors,
                percent: (points * 100).checked_div(pot).unwrap_or(0) as u32,
            })
            .collect();
        PredictionView {
            id: self.id,
            question: self.question.clone(),
            creator: self.creator.clone(),
            state: self.state,
            answers,
            pot,
            bettors: self.bets.len() as u32,
            mine: self.bet_of(me).map(|b| MyBet {
                answer: b.answer,
                amount: b.amount,
            }),
            manage: self.creator.as_deref() == Some(me),
        }
    }
}

/// A running prediction, as a friend's viewer page shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PredictionView {
    pub id: u64,
    pub question: String,
    /// The friend who bought it; `None`: Phil.
    pub creator: Option<String>,
    pub state: State,
    pub answers: Vec<AnswerView>,
    pub pot: u64,
    pub bettors: u32,
    pub mine: Option<MyBet>,
    /// This friend bought it: they may lock and resolve it.
    pub manage: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AnswerView {
    pub text: String,
    pub points: u64,
    pub bettors: u32,
    /// Share of the pot, 0–100.
    pub percent: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MyBet {
    pub answer: usize,
    pub amount: u64,
}

/// A prediction in the control panel (everything, plus the pools).
#[derive(Debug, Clone, Serialize)]
pub struct AdminPrediction {
    #[serde(flatten)]
    pub prediction: Prediction,
    pub pot: u64,
    /// Points and bettors per answer.
    pub pools: Vec<(u64, u32)>,
}

impl From<Prediction> for AdminPrediction {
    fn from(prediction: Prediction) -> Self {
        Self {
            pot: prediction.pot(),
            pools: prediction.pools(),
            prediction,
        }
    }
}

/// What each bettor gets back when `winner` wins (stake included), in bet
/// order. The amounts add up to the pot, unless nobody picked the winner:
/// then everybody gets 0.
pub fn payouts(bets: &[Bet], winner: usize) -> Vec<Payout> {
    let pot: u64 = bets.iter().map(|b| b.amount).sum();
    let winning: u64 = bets
        .iter()
        .filter(|b| b.answer == winner)
        .map(|b| b.amount)
        .sum();
    if winning == 0 {
        // Nobody picked it: every stake is lost.
        return bets
            .iter()
            .map(|b| Payout {
                user: b.user.clone(),
                got: 0,
            })
            .collect();
    }
    let mut out: Vec<Payout> = bets
        .iter()
        .map(|b| Payout {
            user: b.user.clone(),
            got: if b.answer == winner {
                // u128: pot × stake can't overflow.
                (u128::from(pot) * u128::from(b.amount) / u128::from(winning)) as u64
            } else {
                0
            },
        })
        .collect();
    let paid: u64 = out.iter().map(|p| p.got).sum();
    // The biggest winning stake; `max_by_key` keeps the last of equals, so
    // search from the back to get the earliest bet.
    let biggest = bets
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, b)| b.answer == winner)
        .max_by_key(|(_, b)| b.amount)
        .map(|(i, _)| i);
    if let Some(i) = biggest {
        out[i].got += pot - paid;
    }
    out
}

/// What undoing a resolved prediction changes per account: stake back,
/// winnings taken back (`stake - got`), so everybody ends as if they never
/// bet.
pub fn refund_deltas(bets: &[Bet], payouts: &[Payout]) -> Vec<(String, i64)> {
    bets.iter()
        .map(|b| {
            let got = payouts
                .iter()
                .find(|p| p.user == b.user)
                .map_or(0, |p| p.got);
            (b.user.clone(), b.amount as i64 - got as i64)
        })
        .collect()
}

/// Applies a delta to a balance without going below 0. Returns the new
/// balance and how much couldn't be taken.
pub fn apply_delta(balance: u64, delta: i64) -> (u64, u64) {
    if delta >= 0 {
        (balance.saturating_add(delta as u64), 0)
    } else {
        let take = delta.unsigned_abs();
        (balance.saturating_sub(take), take.saturating_sub(balance))
    }
}

/// A question and its answers as typed: trimmed, within the limits.
pub fn clean(question: &str, answers: &[String]) -> Result<(String, Vec<String>), String> {
    let question = question.trim();
    if question.is_empty() {
        return Err("Type a question.".into());
    }
    if question.chars().count() > MAX_QUESTION {
        return Err(format!(
            "The question can have at most {MAX_QUESTION} characters."
        ));
    }
    let answers: Vec<String> = answers
        .iter()
        .map(|a| a.trim().to_owned())
        .filter(|a| !a.is_empty())
        .collect();
    if !(MIN_ANSWERS..=MAX_ANSWERS).contains(&answers.len()) {
        return Err(format!("Give {MIN_ANSWERS} to {MAX_ANSWERS} answers."));
    }
    if answers.iter().any(|a| a.chars().count() > MAX_ANSWER) {
        return Err(format!("Answers can have at most {MAX_ANSWER} characters."));
    }
    let mut seen: Vec<String> = answers.iter().map(|a| a.to_lowercase()).collect();
    seen.sort();
    seen.dedup();
    if seen.len() != answers.len() {
        return Err("Each answer must be different.".into());
    }
    Ok((question.to_owned(), answers))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bet(user: &str, answer: usize, amount: u64) -> Bet {
        Bet {
            user: user.into(),
            answer,
            amount,
        }
    }

    fn got(payouts: &[Payout]) -> Vec<u64> {
        payouts.iter().map(|p| p.got).collect()
    }

    #[test]
    fn winners_share_the_pot_by_stake() {
        let bets = [bet("a", 0, 100), bet("b", 1, 300), bet("c", 0, 300)];
        // Pot 700, winning stakes 400: a gets 175, c 525.
        assert_eq!(got(&payouts(&bets, 0)), [175, 0, 525]);
        // Only b on answer 1: all 700.
        assert_eq!(got(&payouts(&bets, 1)), [0, 700, 0]);
    }

    #[test]
    fn rounding_leftover_goes_to_the_biggest_then_earliest_stake() {
        // Pot 10, three winners with 1 each and a loser with 7: 10/3 each.
        let bets = [
            bet("a", 0, 1),
            bet("b", 0, 1),
            bet("c", 0, 1),
            bet("d", 1, 7),
        ];
        let p = payouts(&bets, 0);
        assert_eq!(got(&p), [4, 3, 3, 0], "tie: the earliest bet gets the rest");
        assert_eq!(p.iter().map(|p| p.got).sum::<u64>(), 10);
        // A bigger stake beats an earlier one.
        let bets = [bet("a", 0, 1), bet("b", 0, 2), bet("c", 1, 4)];
        // Pot 7: a 7/3 = 2, b 14/3 = 4, leftover 1 to b.
        assert_eq!(got(&payouts(&bets, 0)), [2, 5, 0]);
    }

    #[test]
    fn nobody_on_the_winner_means_every_stake_is_lost() {
        let bets = [bet("a", 0, 100), bet("b", 1, 50)];
        assert_eq!(got(&payouts(&bets, 2)), [0, 0]);
        assert!(payouts(&[], 0).is_empty());
    }

    #[test]
    fn refunds_undo_the_result_and_clamp_at_zero() {
        let bets = [bet("a", 0, 100), bet("b", 1, 300), bet("c", 0, 300)];
        let p = payouts(&bets, 0);
        let deltas = refund_deltas(&bets, &p);
        // a won 175 for 100: gives back 75. b lost 300: gets it back.
        assert_eq!(
            deltas,
            [("a".into(), -75), ("b".into(), 300), ("c".into(), -225)]
        );
        assert_eq!(deltas.iter().map(|d| d.1).sum::<i64>(), 0);
        assert_eq!(apply_delta(1000, -75), (925, 0));
        assert_eq!(apply_delta(10, 300), (310, 0));
        // c already spent the winnings: the balance stops at 0.
        assert_eq!(apply_delta(100, -225), (0, 125));
    }

    #[test]
    fn questions_and_answers_are_checked() {
        let answers = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            clean("  Who wins? ", &answers(&[" Bayern ", "", "Dortmund"])).unwrap(),
            ("Who wins?".into(), answers(&["Bayern", "Dortmund"]))
        );
        assert!(clean(" ", &answers(&["a", "b"])).is_err());
        assert!(clean("Q", &answers(&["a"])).is_err());
        assert!(clean("Q", &answers(&["a", "b", "c", "d", "e", "f", "g"])).is_err());
        assert!(clean("Q", &answers(&["Yes", "yes"])).is_err());
        assert!(clean(&"x".repeat(121), &answers(&["a", "b"])).is_err());
        assert!(clean("Q", &answers(&["a", &"x".repeat(61)])).is_err());
    }
}
