//! Friend accounts, points and predictions.
//!
//! Friends who logged in with the viewer password can create an account.
//! While they watch (a stream open and not paused) they earn
//! [`AWARD`] points every [`award_interval_secs`]. Phil (or a friend, for
//! [`BUY_COST`] points) starts a multiple-choice prediction, friends put
//! points on an answer, and the winners share the pot (see [`predictions`]).
//!
//! Friends can also gift each other points; every gift is kept for Phil.
//!
//! Everything lives in `<data dir>/accounts.json`, `predictions.json` and
//! `gifts.json`, saved after every change (temp file + rename). Passwords are
//! Argon2 hashes.
//! Trust model: a friend who bought a question resolves it themselves; Phil
//! can lock, resolve, cancel or refund any prediction, and block friends from
//! buying questions.

pub mod accounts;
pub mod predictions;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};

use crate::config::SettingsStore;
use crate::wrapped::{self, Line};
use accounts::{Account, AccountsFile, Login, clean_username, fold};
use predictions::{Bet, Payout, Prediction, Shortfall, State};

/// What buying a question costs (and becomes the buyer's stake).
pub const BUY_COST: u64 = 1000;
/// Points per award.
pub const AWARD: u64 = 100;
/// Predictions that may be open or locked at the same time.
pub const MAX_UNRESOLVED: usize = 3;
/// The account login cookie on the viewer port.
pub const ACCOUNT_COOKIE: &str = "op_account";
/// Account logins unused this long expire: 400 days, the longest a browser
/// keeps a cookie. Every visit renews the login and its cookie, so friends
/// who watch now and then never have to log in again.
pub const LOGIN_IDLE_SECS: u64 = 400 * 24 * 3600;

/// Seconds of watching per award: 5 minutes. `ONLY_PHIL_POINTS_INTERVAL_SECS`
/// shortens it for development only.
pub fn award_interval_secs() -> u64 {
    std::env::var("ONLY_PHIL_POINTS_INTERVAL_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&s| s > 0)
        .unwrap_or(300)
}

fn now() -> u64 {
    crate::net::date::unix_now()
}

/// Who does something to a prediction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    Phil,
    User(String),
}

/// A message for viewer pages (shown as a toast).
#[derive(Debug, Clone)]
pub struct Notice {
    /// The account it is for; `None`: every account that takes part.
    pub user: Option<String>,
    pub text: String,
    /// Also for accounts that hid predictions (gifts, points from Phil):
    /// those notices are about their balance, not about predictions.
    pub always: bool,
}

/// The longest gift message, in characters.
pub const MAX_GIFT_MESSAGE: usize = 60;

/// One gift between friends, or points given (taken) in the dashboard, as
/// kept in `gifts.json` for Phil.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Gift {
    /// The giving friend; empty for points from the dashboard.
    pub from: String,
    pub to: String,
    pub amount: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Unix seconds.
    pub at: u64,
    /// Given (or taken) in the dashboard, not by a friend.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dashboard: bool,
    /// Dashboard only: `amount` was taken away.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub taken: bool,
}

/// `<data dir>/gifts.json`: every gift ever, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct GiftsFile {
    gifts: Vec<Gift>,
}

/// A gift message as typed: control characters removed, trimmed, at most
/// [`MAX_GIFT_MESSAGE`] characters; empty means none.
fn clean_message(raw: &str) -> Option<String> {
    let text: String = raw.chars().filter(|c| !c.is_control()).collect();
    let text: String = text.trim().chars().take(MAX_GIFT_MESSAGE).collect();
    let text = text.trim_end().to_owned();
    (!text.is_empty()).then_some(text)
}

/// The logged-in friend, as their viewer page shows them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AccountView {
    pub username: String,
    pub points: u64,
    pub opted_out: bool,
    pub blocked: bool,
    /// Whether "Ask a question" is possible right now.
    pub can_buy: bool,
    pub buy_cost: u64,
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

/// A friend in the control panel's user list.
#[derive(Debug, Clone, Serialize)]
pub struct UserRow {
    pub username: String,
    pub points: u64,
    pub blocked: bool,
    pub opted_out: bool,
    pub created: u64,
    pub online: bool,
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

/// `<data dir>/predictions.json`: every prediction ever, for the history.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct PredictionsFile {
    next_id: u64,
    predictions: Vec<Prediction>,
}

#[derive(Default)]
struct GameState {
    accounts: AccountsFile,
    predictions: PredictionsFile,
    gifts: GiftsFile,
    /// Seconds watched toward the next award, per account (not saved).
    progress: HashMap<String, u64>,
}

pub struct Game {
    dir: PathBuf,
    settings: Option<Arc<SettingsStore>>,
    state: Mutex<GameState>,
    /// Viewer login (the `op_session` token) → account, so open pages follow
    /// a log in or out made in another tab of the same browser.
    viewers: Mutex<HashMap<String, String>>,
    /// Bumped on every change; viewer pages then refresh what they show.
    changed: watch::Sender<u64>,
    notices: broadcast::Sender<Notice>,
}

fn load<T: DeserializeOwned + Default>(path: &Path) -> T {
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(e) => {
                // Keep the broken file for Phil instead of overwriting it.
                let broken = path.with_extension("json.broken");
                tracing::error!(
                    "{} is damaged ({e}); kept as {} and starting empty",
                    path.display(),
                    broken.display()
                );
                let _ = std::fs::rename(path, broken);
                T::default()
            }
        },
        Err(_) => T::default(),
    }
}

/// Writes a temporary file, then renames it over the old one.
fn save<T: Serialize>(path: &Path, value: &T) {
    let written = (|| {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = written {
        tracing::error!("couldn't save {}: {e}", path.display());
    }
}

fn random_token() -> String {
    let bytes: [u8; 32] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Game {
    /// Loads the accounts and predictions from `dir` (the data folder).
    pub fn load(dir: PathBuf, settings: Option<Arc<SettingsStore>>) -> Arc<Self> {
        let state = GameState {
            accounts: load(&dir.join("accounts.json")),
            predictions: load(&dir.join("predictions.json")),
            gifts: load(&dir.join("gifts.json")),
            progress: HashMap::new(),
        };
        Arc::new(Self {
            dir,
            settings,
            state: Mutex::new(state),
            viewers: Mutex::default(),
            changed: watch::Sender::new(0),
            notices: broadcast::Sender::new(64),
        })
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub fn notices(&self) -> broadcast::Receiver<Notice> {
        self.notices.subscribe()
    }

    fn save_accounts(&self, state: &GameState) {
        save(&self.dir.join("accounts.json"), &state.accounts);
    }

    fn save_predictions(&self, state: &GameState) {
        save(&self.dir.join("predictions.json"), &state.predictions);
    }

    fn save_gifts(&self, state: &GameState) {
        save(&self.dir.join("gifts.json"), &state.gifts);
    }

    /// After a change: wake the viewer pages, send notices, note it for Wrapped.
    fn changed(&self, notices: Vec<Notice>, lines: Vec<Line>) {
        self.changed.send_modify(|v| *v += 1);
        for notice in notices {
            let _ = self.notices.send(notice);
        }
        if let Some(settings) = &self.settings {
            wrapped::record(settings, &lines);
        }
    }

    fn line_time() -> (i64, i32) {
        wrapped::now()
    }

    // ---------- Accounts ----------

    /// Creates an account and logs it in. Returns the login token. Slow
    /// (hashing): call from a blocking task.
    pub fn create_account(&self, username: &str, password: &str) -> Result<String, String> {
        let username = clean_username(username)?;
        if password.chars().count() < crate::auth::MIN_PASSWORD_CHARS {
            return Err(format!(
                "Use at least {} characters for the password.",
                crate::auth::MIN_PASSWORD_CHARS
            ));
        }
        let taken = || format!("\"{username}\" is taken. Pick another name or log in.");
        if self
            .state
            .lock()
            .unwrap()
            .accounts
            .find(&username)
            .is_some()
        {
            return Err(taken());
        }
        let hash = crate::auth::hash_password(password).map_err(|e| e.to_string())?;
        let mut state = self.state.lock().unwrap();
        if state.accounts.find(&username).is_some() {
            return Err(taken());
        }
        state.accounts.accounts.push(Account {
            username: username.clone(),
            hash,
            points: 0,
            blocked_from_creating: false,
            opted_out: false,
            created: now(),
        });
        let token = Self::add_login(&mut state, &username);
        self.save_accounts(&state);
        drop(state);
        tracing::info!(%username, "account created");
        self.changed(Vec::new(), Vec::new());
        Ok(token)
    }

    fn add_login(state: &mut GameState, username: &str) -> String {
        let token = random_token();
        let cutoff = now().saturating_sub(LOGIN_IDLE_SECS);
        state.accounts.logins.retain(|l| l.last_used >= cutoff);
        state.accounts.logins.push(Login {
            token: token.clone(),
            username: username.to_owned(),
            last_used: now(),
        });
        token
    }

    /// Checks a password and logs the account in. Returns the login token
    /// (`None`: wrong name or password). Slow: call from a blocking task.
    pub fn login(&self, username: &str, password: &str) -> Option<String> {
        let (name, hash) = {
            let state = self.state.lock().unwrap();
            let account = state.accounts.find(username)?;
            (account.username.clone(), account.hash.clone())
        };
        if !crate::auth::verify_password(password, &hash) {
            return None;
        }
        let mut state = self.state.lock().unwrap();
        state.accounts.find(&name)?;
        let token = Self::add_login(&mut state, &name);
        self.save_accounts(&state);
        Some(token)
    }

    pub fn logout(&self, token: &str) {
        let mut state = self.state.lock().unwrap();
        let before = state.accounts.logins.len();
        state.accounts.logins.retain(|l| l.token != token);
        if state.accounts.logins.len() != before {
            self.save_accounts(&state);
        }
    }

    /// The account a login token belongs to.
    pub fn user_of_token(&self, token: &str) -> Option<String> {
        let mut state = self.state.lock().unwrap();
        let cutoff = now().saturating_sub(LOGIN_IDLE_SECS);
        let login = state
            .accounts
            .logins
            .iter_mut()
            .find(|l| l.token == token && l.last_used >= cutoff)?;
        // Saved at most once a day (a lost refresh only shortens the login).
        let stale = now().saturating_sub(login.last_used) > 24 * 3600;
        login.last_used = now();
        let username = login.username.clone();
        if stale {
            self.save_accounts(&state);
        }
        state.accounts.find(&username).map(|a| a.username.clone())
    }

    /// Ties a viewer login to an account (or unties it), for open pages.
    pub fn link_viewer(&self, viewer_token: &str, username: Option<String>) {
        let mut viewers = self.viewers.lock().unwrap();
        let changed = match username {
            Some(name) => viewers.insert(viewer_token.to_owned(), name.clone()) != Some(name),
            None => viewers.remove(viewer_token).is_some(),
        };
        drop(viewers);
        if changed {
            self.changed.send_modify(|v| *v += 1);
        }
    }

    /// The account the pages of a viewer login use.
    pub fn viewer_account(&self, viewer_token: &str) -> Option<String> {
        let name = self.viewers.lock().unwrap().get(viewer_token).cloned()?;
        let state = self.state.lock().unwrap();
        state.accounts.find(&name).map(|a| a.username.clone())
    }

    pub fn view(&self, username: &str) -> Option<AccountView> {
        let state = self.state.lock().unwrap();
        let account = state.accounts.find(username)?;
        Some(AccountView {
            username: account.username.clone(),
            points: account.points,
            opted_out: account.opted_out,
            blocked: account.blocked_from_creating,
            can_buy: Self::buy_problem(&state, account).is_none(),
            buy_cost: BUY_COST,
        })
    }

    pub fn set_opt_out(&self, username: &str, opted_out: bool) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let account = state
            .accounts
            .find_mut(username)
            .ok_or("No such account.")?;
        account.opted_out = opted_out;
        self.save_accounts(&state);
        drop(state);
        self.changed(Vec::new(), Vec::new());
        Ok(())
    }

    /// Adds watching time: every full interval earns [`AWARD`] points. Each
    /// account counts once, however many pages it has open.
    pub fn award(&self, watching: &HashSet<String>, elapsed: u64) {
        let interval = award_interval_secs();
        let mut state = self.state.lock().unwrap();
        let (ts, tz) = Self::line_time();
        let mut lines = Vec::new();
        let names: HashSet<String> = watching.iter().map(|n| fold(n)).collect();
        for key in names {
            let Some(name) = state.accounts.find(&key).map(|a| a.username.clone()) else {
                continue;
            };
            let progress = state.progress.entry(key.clone()).or_default();
            *progress += elapsed;
            let mut earned = 0;
            while *progress >= interval {
                *progress -= interval;
                earned += AWARD;
            }
            if earned > 0 {
                if let Some(account) = state.accounts.find_mut(&name) {
                    account.points += earned;
                }
                lines.push(Line::Pts {
                    ts,
                    tz,
                    user: name,
                    n: earned,
                });
            }
        }
        if lines.is_empty() {
            return;
        }
        self.save_accounts(&state);
        drop(state);
        self.changed(Vec::new(), lines);
    }

    // ---------- Predictions ----------

    fn unresolved(state: &GameState) -> usize {
        state
            .predictions
            .predictions
            .iter()
            .filter(|p| p.state.unresolved())
            .count()
    }

    /// Why this account can't buy a question now (`None`: it can).
    fn buy_problem(state: &GameState, account: &Account) -> Option<String> {
        if account.opted_out {
            return Some("Turn predictions on first.".into());
        }
        if account.blocked_from_creating {
            return Some("Phil turned off asking questions for you.".into());
        }
        if account.points < BUY_COST {
            return Some(format!("A question costs {BUY_COST} ★."));
        }
        let key = fold(&account.username);
        if state
            .predictions
            .predictions
            .iter()
            .any(|p| p.state.unresolved() && p.creator.as_deref().map(fold) == Some(key.clone()))
        {
            return Some("Resolve your running question first.".into());
        }
        if Self::unresolved(state) >= MAX_UNRESOLVED {
            return Some(format!(
                "{MAX_UNRESOLVED} questions are running already. Wait for one to end."
            ));
        }
        None
    }

    /// Starts a prediction. A friend pays [`BUY_COST`], which becomes their
    /// stake on `stake_on` (one of their answers).
    pub fn create(
        &self,
        actor: &Actor,
        question: &str,
        answers: &[String],
        stake_on: Option<usize>,
    ) -> Result<u64, String> {
        let (question, answers) = predictions::clean(question, answers)?;
        let mut state = self.state.lock().unwrap();
        if Self::unresolved(&state) >= MAX_UNRESOLVED {
            return Err(format!(
                "{MAX_UNRESOLVED} questions are running already. Resolve one first."
            ));
        }
        let id = state.predictions.next_id.max(1);
        let mut bets = Vec::new();
        let mut lines = Vec::new();
        let creator = match actor {
            Actor::Phil => None,
            Actor::User(user) => {
                let account = state.accounts.find(user).ok_or("No such account.")?;
                if let Some(problem) = Self::buy_problem(&state, account) {
                    return Err(problem);
                }
                let answer = stake_on
                    .filter(|&a| a < answers.len())
                    .ok_or("Pick the answer your points go on.")?;
                let name = account.username.clone();
                if let Some(account) = state.accounts.find_mut(&name) {
                    account.points -= BUY_COST;
                }
                bets.push(Bet {
                    user: name.clone(),
                    answer,
                    amount: BUY_COST,
                });
                let (ts, tz) = Self::line_time();
                lines.push(Line::Bet {
                    ts,
                    tz,
                    user: name.clone(),
                    id,
                    answer,
                    n: BUY_COST,
                });
                Some(name)
            }
        };
        state.predictions.next_id = id + 1;
        let by = creator.clone().unwrap_or_else(|| "Phil".into());
        state.predictions.predictions.push(Prediction {
            id,
            question: question.clone(),
            answers,
            creator,
            state: State::Open,
            winner: None,
            bets,
            payouts: Vec::new(),
            shortfalls: Vec::new(),
            created: now(),
            ended: None,
        });
        self.save_predictions(&state);
        if matches!(actor, Actor::User(_)) {
            self.save_accounts(&state);
        }
        drop(state);
        tracing::info!(id, %by, "prediction started");
        let notice = Notice {
            user: None,
            text: format!("New question from {by}: {question}"),
            always: false,
        };
        self.changed(vec![notice], lines);
        Ok(id)
    }

    /// Puts `amount` points on `answer`. More points can follow, on the same
    /// answer only.
    pub fn bet(&self, user: &str, id: u64, answer: usize, amount: u64) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let account = state.accounts.find(user).ok_or("Log in to bet.")?;
        if account.opted_out {
            return Err("Turn predictions on first.".into());
        }
        if amount == 0 {
            return Err("Bet at least 1 ★.".into());
        }
        if amount > account.points {
            return Err(format!("You have {} ★.", account.points));
        }
        let name = account.username.clone();
        let prediction = state
            .predictions
            .predictions
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or("This question is gone.")?;
        if prediction.state != State::Open {
            return Err("Betting has ended.".into());
        }
        if answer >= prediction.answers.len() {
            return Err("No such answer.".into());
        }
        match prediction.bets.iter_mut().find(|b| b.user == name) {
            Some(bet) if bet.answer != answer => {
                return Err("You can only add points to the answer you picked.".into());
            }
            Some(bet) => bet.amount += amount,
            None => prediction.bets.push(Bet {
                user: name.clone(),
                answer,
                amount,
            }),
        }
        if let Some(account) = state.accounts.find_mut(&name) {
            account.points -= amount;
        }
        self.save_predictions(&state);
        self.save_accounts(&state);
        drop(state);
        let (ts, tz) = Self::line_time();
        let line = Line::Bet {
            ts,
            tz,
            user: name,
            id,
            answer,
            n: amount,
        };
        self.changed(Vec::new(), vec![line]);
        Ok(())
    }

    fn allowed(actor: &Actor, prediction: &Prediction) -> Result<(), String> {
        match actor {
            Actor::Phil => Ok(()),
            Actor::User(user) if prediction.creator.as_deref().map(fold) == Some(fold(user)) => {
                Ok(())
            }
            Actor::User(_) => Err("Only the friend who asked it (or Phil) can do that.".into()),
        }
    }

    fn find_mut(state: &mut GameState, id: u64) -> Result<&mut Prediction, String> {
        state
            .predictions
            .predictions
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| "No such question.".into())
    }

    /// Ends betting.
    pub fn lock(&self, actor: &Actor, id: u64) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let prediction = Self::find_mut(&mut state, id)?;
        Self::allowed(actor, prediction)?;
        if prediction.state != State::Open {
            return Err("Betting has ended already.".into());
        }
        prediction.state = State::Locked;
        self.save_predictions(&state);
        drop(state);
        self.changed(Vec::new(), Vec::new());
        Ok(())
    }

    /// Credits payouts to accounts that still exist.
    fn credit(state: &mut GameState, payouts: &[Payout]) {
        for payout in payouts {
            if let Some(account) = state.accounts.find_mut(&payout.user) {
                account.points += payout.got;
            }
        }
    }

    /// The Wrapped line for an ended prediction.
    fn pred_line(prediction: &Prediction, got: impl Fn(&Bet) -> u64) -> Line {
        let (ts, tz) = Self::line_time();
        Line::Pred {
            ts,
            tz,
            id: prediction.id,
            question: prediction.question.clone(),
            state: prediction.state.as_str().to_owned(),
            winner: prediction
                .winner
                .and_then(|w| prediction.answers.get(w).cloned()),
            payouts: prediction
                .bets
                .iter()
                .map(|b| (b.user.clone(), b.amount, got(b)))
                .collect(),
        }
    }

    /// Picks the winning answer and pays out.
    pub fn resolve(&self, actor: &Actor, id: u64, winner: usize) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let prediction = Self::find_mut(&mut state, id)?;
        Self::allowed(actor, prediction)?;
        if !prediction.state.unresolved() {
            return Err("This question has ended already.".into());
        }
        let answer = prediction
            .answers
            .get(winner)
            .cloned()
            .ok_or("No such answer.")?;
        let payouts = predictions::payouts(&prediction.bets, winner);
        prediction.state = State::Resolved;
        prediction.winner = Some(winner);
        prediction.payouts = payouts.clone();
        prediction.ended = Some(now());
        let notices: Vec<Notice> = prediction
            .bets
            .iter()
            .map(|bet| {
                let got = prediction.got(&bet.user);
                let text = if bet.answer == winner {
                    format!("\"{answer}\" won! You get {got} ★ (+{}).", got - bet.amount)
                } else {
                    format!("\"{answer}\" won. Your {} ★ are gone.", bet.amount)
                };
                Notice {
                    user: Some(bet.user.clone()),
                    text,
                    always: false,
                }
            })
            .collect();
        let line = Self::pred_line(prediction, |b| {
            payouts
                .iter()
                .find(|p| p.user == b.user)
                .map_or(0, |p| p.got)
        });
        Self::credit(&mut state, &payouts);
        self.save_predictions(&state);
        self.save_accounts(&state);
        drop(state);
        tracing::info!(id, %answer, "prediction resolved");
        self.changed(notices, vec![line]);
        Ok(())
    }

    /// Ends a prediction without a result: every stake goes back. Phil only.
    pub fn cancel(&self, id: u64) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let prediction = Self::find_mut(&mut state, id)?;
        if !prediction.state.unresolved() {
            return Err("This question has ended already.".into());
        }
        let payouts: Vec<Payout> = prediction
            .bets
            .iter()
            .map(|b| Payout {
                user: b.user.clone(),
                got: b.amount,
            })
            .collect();
        prediction.state = State::Cancelled;
        prediction.payouts = payouts.clone();
        prediction.ended = Some(now());
        let notices = prediction
            .bets
            .iter()
            .map(|b| Notice {
                user: Some(b.user.clone()),
                text: format!(
                    "\"{}\" was cancelled: your {} ★ are back.",
                    prediction.question, b.amount
                ),
                always: false,
            })
            .collect();
        let line = Self::pred_line(prediction, |b| b.amount);
        Self::credit(&mut state, &payouts);
        self.save_predictions(&state);
        self.save_accounts(&state);
        drop(state);
        self.changed(notices, vec![line]);
        Ok(())
    }

    /// Undoes a resolved prediction: stakes back, winnings taken back, so
    /// everybody ends as if they never bet. A balance never goes below 0;
    /// what couldn't be taken back is noted. Phil only, once.
    pub fn refund(&self, id: u64) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let prediction = Self::find_mut(&mut state, id)?;
        if prediction.state != State::Resolved {
            return Err("Only resolved questions can be refunded.".into());
        }
        let deltas = predictions::refund_deltas(&prediction.bets, &prediction.payouts);
        prediction.state = State::Refunded;
        let question = prediction.question.clone();
        let line = Self::pred_line(prediction, |b| b.amount);
        let mut shortfalls = Vec::new();
        for (user, delta) in &deltas {
            let Some(account) = state.accounts.find_mut(user) else {
                continue;
            };
            let (points, missing) = predictions::apply_delta(account.points, *delta);
            account.points = points;
            if missing > 0 {
                shortfalls.push(Shortfall {
                    user: user.clone(),
                    missing,
                });
            }
        }
        if !shortfalls.is_empty() {
            tracing::warn!(id, ?shortfalls, "refund couldn't take back all winnings");
        }
        Self::find_mut(&mut state, id)?.shortfalls = shortfalls;
        self.save_predictions(&state);
        self.save_accounts(&state);
        drop(state);
        let notices = deltas
            .into_iter()
            .map(|(user, _)| Notice {
                user: Some(user),
                text: format!("Phil undid \"{question}\": your points are as before your bet."),
                always: false,
            })
            .collect();
        tracing::info!(id, "prediction refunded");
        self.changed(notices, vec![line]);
        Ok(())
    }

    /// The running predictions for a friend's page (nothing if opted out).
    pub fn views_for(&self, username: &str) -> Vec<PredictionView> {
        let state = self.state.lock().unwrap();
        let Some(account) = state.accounts.find(username) else {
            return Vec::new();
        };
        if account.opted_out {
            return Vec::new();
        }
        let me = account.username.clone();
        state
            .predictions
            .predictions
            .iter()
            .filter(|p| p.state.unresolved())
            .map(|p| {
                let pot = p.pot();
                let answers = p
                    .answers
                    .iter()
                    .zip(p.pools())
                    .map(|(text, (points, bettors))| AnswerView {
                        text: text.clone(),
                        points,
                        bettors,
                        percent: (points * 100).checked_div(pot).unwrap_or(0) as u32,
                    })
                    .collect();
                PredictionView {
                    id: p.id,
                    question: p.question.clone(),
                    creator: p.creator.clone(),
                    state: p.state,
                    answers,
                    pot,
                    bettors: p.bets.len() as u32,
                    mine: p.bet_of(&me).map(|b| MyBet {
                        answer: b.answer,
                        amount: b.amount,
                    }),
                    manage: p.creator.as_deref() == Some(me.as_str()),
                }
            })
            .collect()
    }

    // ---------- Gifts ----------

    /// Moves `amount` points from `from` to `to`: at least 1 (an unsigned
    /// amount, so nobody can pull points from someone else), at most the
    /// giver's balance. Returns the giver's new balance. Blocked friends may
    /// gift too: blocking is about questions only.
    pub fn gift(&self, from: &str, to: &str, amount: u64, message: &str) -> Result<u64, String> {
        if amount == 0 {
            return Err("Gift at least 1 ★.".into());
        }
        let message = clean_message(message);
        let mut state = self.state.lock().unwrap();
        let giver = state
            .accounts
            .find(from)
            .ok_or("Log in to your account first.")?
            .username
            .clone();
        let receiver = state
            .accounts
            .find(to)
            .ok_or("There's no friend with that name.")?
            .username
            .clone();
        if fold(&giver) == fold(&receiver) {
            return Err("You can't gift points to yourself.".into());
        }
        let balance = state.accounts.find(&giver).map_or(0, |a| a.points);
        if amount > balance {
            return Err(format!("You have {balance} ★."));
        }
        let after = balance - amount;
        if let Some(a) = state.accounts.find_mut(&giver) {
            a.points = after;
        }
        if let Some(a) = state.accounts.find_mut(&receiver) {
            a.points = a.points.saturating_add(amount);
        }
        state.gifts.gifts.push(Gift {
            from: giver.clone(),
            to: receiver.clone(),
            amount,
            message: message.clone(),
            at: now(),
            dashboard: false,
            taken: false,
        });
        self.save_accounts(&state);
        self.save_gifts(&state);
        drop(state);
        tracing::info!(from = %giver, to = %receiver, amount, "points gifted");
        let text = match &message {
            Some(m) => format!("{giver} gave you {amount} ★: {m}"),
            None => format!("{giver} gave you {amount} ★."),
        };
        let (ts, tz) = Self::line_time();
        self.changed(
            vec![Notice {
                user: Some(receiver.clone()),
                text,
                always: true,
            }],
            vec![Line::Gift {
                ts,
                tz,
                from: giver,
                to: receiver,
                n: amount,
            }],
        );
        Ok(after)
    }

    /// The other accounts' names (for the gift picker), sorted.
    pub fn other_names(&self, me: &str) -> Vec<String> {
        let state = self.state.lock().unwrap();
        let me = fold(me);
        let mut names: Vec<String> = state
            .accounts
            .accounts
            .iter()
            .filter(|a| fold(&a.username) != me)
            .map(|a| a.username.clone())
            .collect();
        names.sort_by_key(|n| fold(n));
        names
    }

    /// Every gift, newest first (for Phil).
    pub fn gifts(&self) -> Vec<Gift> {
        let state = self.state.lock().unwrap();
        state.gifts.gifts.iter().rev().cloned().collect()
    }

    /// Whether this account sees predictions (and their notices).
    pub fn takes_part(&self, username: &str) -> bool {
        let state = self.state.lock().unwrap();
        state.accounts.find(username).is_some_and(|a| !a.opted_out)
    }

    // ---------- Control panel ----------

    pub fn users(&self, online: &HashSet<String>) -> Vec<UserRow> {
        let state = self.state.lock().unwrap();
        let online: HashSet<String> = online.iter().map(|n| fold(n)).collect();
        let mut rows: Vec<UserRow> = state
            .accounts
            .accounts
            .iter()
            .map(|a| UserRow {
                username: a.username.clone(),
                points: a.points,
                blocked: a.blocked_from_creating,
                opted_out: a.opted_out,
                created: a.created,
                online: online.contains(&fold(&a.username)),
            })
            .collect();
        rows.sort_by(|a, b| {
            b.points
                .cmp(&a.points)
                .then_with(|| fold(&a.username).cmp(&fold(&b.username)))
        });
        rows
    }

    /// Every prediction, newest first.
    pub fn history(&self) -> Vec<AdminPrediction> {
        let state = self.state.lock().unwrap();
        state
            .predictions
            .predictions
            .iter()
            .rev()
            .map(|p| AdminPrediction {
                prediction: p.clone(),
                pot: p.pot(),
                pools: p.pools(),
            })
            .collect()
    }

    /// The most Phil can give or take in one go.
    pub const MAX_GIFT: i64 = 1_000_000;

    /// Phil gives (`amount` > 0) or takes points; a balance never goes below 0.
    /// Returns the new balance. Not counted as points earned in Wrapped.
    pub fn give_points(&self, username: &str, amount: i64) -> Result<u64, String> {
        if amount == 0 || amount.abs() > Self::MAX_GIFT {
            return Err(format!(
                "Enter a number from -{0} to {0}, not 0.",
                Self::MAX_GIFT
            ));
        }
        let mut state = self.state.lock().unwrap();
        let account = state
            .accounts
            .find_mut(username)
            .ok_or("No such account.")?;
        let before = account.points;
        account.points = if amount > 0 {
            before.saturating_add(amount.unsigned_abs())
        } else {
            before.saturating_sub(amount.unsigned_abs())
        };
        let (name, after) = (account.username.clone(), account.points);
        self.save_accounts(&state);
        // Listed with the friends' gifts (what really moved; not in Wrapped).
        state.gifts.gifts.push(Gift {
            from: String::new(),
            to: name.clone(),
            amount: after.abs_diff(before),
            message: None,
            at: now(),
            dashboard: true,
            taken: after < before,
        });
        self.save_gifts(&state);
        drop(state);
        let text = if after >= before {
            format!("Phil gave you {} ★.", after - before)
        } else {
            format!("Phil took {} ★.", before - after)
        };
        tracing::info!(user = %name, before, after, "points given by Phil");
        self.changed(
            vec![Notice {
                user: Some(name),
                text,
                always: true,
            }],
            Vec::new(),
        );
        Ok(after)
    }

    pub fn set_blocked(&self, username: &str, blocked: bool) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let account = state
            .accounts
            .find_mut(username)
            .ok_or("No such account.")?;
        account.blocked_from_creating = blocked;
        self.save_accounts(&state);
        drop(state);
        self.changed(Vec::new(), Vec::new());
        Ok(())
    }

    /// Sets a new password and logs the account out everywhere. Slow
    /// (hashing): call from a blocking task.
    pub fn set_password(&self, username: &str, password: &str) -> Result<(), String> {
        if password.chars().count() < crate::auth::MIN_PASSWORD_CHARS {
            return Err(format!(
                "Use at least {} characters.",
                crate::auth::MIN_PASSWORD_CHARS
            ));
        }
        let hash = crate::auth::hash_password(password).map_err(|e| e.to_string())?;
        let mut state = self.state.lock().unwrap();
        let account = state
            .accounts
            .find_mut(username)
            .ok_or("No such account.")?;
        account.hash = hash;
        let key = fold(username);
        state.accounts.logins.retain(|l| fold(&l.username) != key);
        self.save_accounts(&state);
        drop(state);
        self.viewers.lock().unwrap().retain(|_, u| fold(u) != key);
        self.changed(Vec::new(), Vec::new());
        Ok(())
    }

    /// Deletes an account. Its points are gone; its bets stay in their pots.
    pub fn delete(&self, username: &str) -> Result<(), String> {
        let key = fold(username);
        let mut state = self.state.lock().unwrap();
        let before = state.accounts.accounts.len();
        state.accounts.accounts.retain(|a| fold(&a.username) != key);
        if state.accounts.accounts.len() == before {
            return Err("No such account.".into());
        }
        state.accounts.logins.retain(|l| fold(&l.username) != key);
        state.progress.remove(&key);
        self.save_accounts(&state);
        drop(state);
        self.viewers.lock().unwrap().retain(|_, u| fold(u) != key);
        tracing::info!(%username, "account deleted");
        self.changed(Vec::new(), Vec::new());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game() -> (Arc<Game>, PathBuf) {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "only-phil-game-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        (Game::load(dir.clone(), None), dir)
    }

    fn give(game: &Game, user: &str, points: u64) {
        game.state
            .lock()
            .unwrap()
            .accounts
            .find_mut(user)
            .unwrap()
            .points = points;
    }

    fn points(game: &Game, user: &str) -> u64 {
        game.view(user).unwrap().points
    }

    fn answers(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn friends_gift_points_to_each_other() {
        let (game, dir) = game();
        game.create_account("Max", "pass1").unwrap();
        game.create_account("Anna", "pass1").unwrap();
        give(&game, "Max", 1000);
        let mut notices = game.notices();
        // Names match without case; the giver's new balance comes back.
        assert_eq!(
            game.gift("max", "ANNA", 300, "  for the\u{7} beer \n"),
            Ok(700)
        );
        assert_eq!((points(&game, "Max"), points(&game, "Anna")), (700, 300));
        let notice = notices.try_recv().unwrap();
        assert_eq!(notice.user.as_deref(), Some("Anna"));
        assert_eq!(notice.text, "Max gave you 300 ★: for the beer");
        assert!(notice.always, "also for friends who hid predictions");
        // Without a message; all of it.
        assert_eq!(game.gift("Max", "Anna", 700, "   "), Ok(0));
        assert_eq!(notices.try_recv().unwrap().text, "Max gave you 700 ★.");
        assert_eq!(game.gifts()[0].message, None);
        assert_eq!(game.gifts()[1].message.as_deref(), Some("for the beer"));
        // Long messages are cut. (`give` sets a balance: Anna has 10 now.)
        give(&game, "Anna", 10);
        game.gift("Anna", "Max", 1, &"x".repeat(100)).unwrap();
        assert_eq!(
            game.gifts()[0].message.as_ref().map(|m| m.chars().count()),
            Some(MAX_GIFT_MESSAGE)
        );
        assert_eq!(game.other_names("anna"), ["Max"]);
        // Kept across a restart, newest first.
        let reloaded = Game::load(dir.clone(), None);
        assert_eq!(reloaded.gifts(), game.gifts());
        assert_eq!(reloaded.gifts().len(), 3);
        assert_eq!(
            (points(&reloaded, "Max"), points(&reloaded, "Anna")),
            (1, 9)
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gifts_never_take_points_or_go_negative() {
        let (game, dir) = game();
        game.create_account("Max", "pass1").unwrap();
        game.create_account("Anna", "pass1").unwrap();
        give(&game, "Max", 100);
        give(&game, "Anna", 50);
        // 0 is refused (negative amounts can't even be expressed: u64).
        assert!(
            game.gift("Max", "Anna", 0, "")
                .unwrap_err()
                .contains("at least 1")
        );
        assert!(
            game.gift("Max", "Anna", 101, "")
                .unwrap_err()
                .contains("100")
        );
        assert!(
            game.gift("Max", "max", 1, "")
                .unwrap_err()
                .contains("yourself")
        );
        assert!(
            game.gift("Max", "Nobody", 1, "")
                .unwrap_err()
                .contains("no friend")
        );
        assert!(game.gift("Nobody", "Max", 1, "").is_err());
        // Nothing moved, nothing recorded.
        assert_eq!((points(&game, "Max"), points(&game, "Anna")), (100, 50));
        assert!(game.gifts().is_empty());
        // Blocked from asking questions: may still gift.
        game.set_blocked("Max", true).unwrap();
        assert_eq!(game.gift("Max", "Anna", 100, ""), Ok(0));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn phil_gives_and_takes_points_never_below_zero() {
        let (game, dir) = game();
        game.create_account("Max", "pass1").unwrap();
        let mut notices = game.notices();
        assert_eq!(game.give_points("max", 500), Ok(500));
        assert_eq!(notices.try_recv().unwrap().text, "Phil gave you 500 ★.");
        assert_eq!(game.give_points("Max", -200), Ok(300));
        assert_eq!(game.give_points("Max", -1000), Ok(0));
        assert_eq!(notices.try_recv().unwrap().text, "Phil took 200 ★.");
        assert_eq!(notices.try_recv().unwrap().text, "Phil took 300 ★.");
        assert!(game.give_points("Max", 0).is_err());
        assert!(game.give_points("Max", Game::MAX_GIFT + 1).is_err());
        // Listed (newest first) with what really moved, marked as the dashboard's.
        let listed: Vec<(u64, bool, bool)> = game
            .gifts()
            .iter()
            .map(|g| (g.amount, g.dashboard, g.taken))
            .collect();
        assert_eq!(
            listed,
            [(300, true, true), (200, true, true), (500, true, false)]
        );
        assert!(game.give_points("Nobody", 5).is_err());
        drop(game);
        assert_eq!(points(&Game::load(dir.clone(), None), "Max"), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn accounts_log_in_and_survive_a_restart() {
        let (game, dir) = game();
        let token = game.create_account(" Max ", "pass1").unwrap();
        assert_eq!(game.user_of_token(&token).as_deref(), Some("Max"));
        assert!(
            game.create_account("max", "other")
                .unwrap_err()
                .contains("taken")
        );
        assert!(
            game.create_account("Anna", "abc").is_err(),
            "password too short"
        );
        assert!(game.login("MAX", "wrong").is_none());
        let second = game.login("MAX", "pass1").unwrap();
        assert_ne!(token, second);
        game.logout(&token);
        assert!(game.user_of_token(&token).is_none());
        give(&game, "Max", 1234);
        game.set_opt_out("Max", true).unwrap();
        drop(game);
        let game = Game::load(dir.clone(), None);
        assert_eq!(game.user_of_token(&second).as_deref(), Some("Max"));
        let view = game.view("max").unwrap();
        assert_eq!((view.points, view.opted_out), (1234, true));
        let stored = std::fs::read_to_string(dir.join("accounts.json")).unwrap();
        assert!(!stored.contains("pass1"), "only the hash is stored");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn points_count_per_account_while_watching() {
        let (game, dir) = game();
        game.create_account("Max", "pass1").unwrap();
        game.create_account("Anna", "pass1").unwrap();
        let interval = award_interval_secs();
        let watching = HashSet::from(["Max".to_owned(), "max".to_owned()]);
        // Two pages of Max (one listed in other case) count once.
        game.award(&watching, interval / 2);
        assert_eq!(points(&game, "Max"), 0);
        game.award(&watching, interval / 2 + interval % 2);
        assert_eq!(points(&game, "Max"), AWARD);
        // Progress carries over pauses; guests and unknown names get nothing.
        game.award(&HashSet::from(["Nobody".to_owned()]), interval);
        game.award(&watching, interval * 2);
        assert_eq!(points(&game, "Max"), 3 * AWARD);
        assert_eq!(points(&game, "Anna"), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bets_resolve_and_refund() {
        let (game, dir) = game();
        for name in ["Max", "Anna", "Jonas"] {
            game.create_account(name, "pass1").unwrap();
            give(&game, name, 1000);
        }
        let id = game
            .create(
                &Actor::Phil,
                "Who wins?",
                &answers(&["Bayern", "BVB"]),
                None,
            )
            .unwrap();
        game.bet("Max", id, 0, 100).unwrap();
        game.bet("Max", id, 0, 200).unwrap();
        assert!(game.bet("Max", id, 1, 1).unwrap_err().contains("only add"));
        game.bet("Anna", id, 1, 300).unwrap();
        game.bet("Jonas", id, 0, 100).unwrap();
        assert!(game.bet("Jonas", id, 0, 901).is_err(), "more than he has");
        assert!(game.bet("Jonas", id, 0, 0).is_err());
        let view = &game.views_for("Max")[0];
        assert_eq!(view.pot, 700);
        assert_eq!((view.answers[0].points, view.answers[0].percent), (400, 57));
        assert_eq!(
            view.mine,
            Some(MyBet {
                answer: 0,
                amount: 300
            })
        );
        game.lock(&Actor::Phil, id).unwrap();
        assert!(game.bet("Anna", id, 1, 10).unwrap_err().contains("ended"));
        // Max 300 + Jonas 100 on the winner share 700: 525 and 175.
        game.resolve(&Actor::Phil, id, 0).unwrap();
        assert_eq!(points(&game, "Max"), 700 + 525);
        assert_eq!(points(&game, "Jonas"), 900 + 175);
        assert_eq!(points(&game, "Anna"), 700);
        assert!(game.resolve(&Actor::Phil, id, 1).is_err(), "only once");
        // Max spent most of his winnings: the refund stops at 0.
        give(&game, "Max", 100);
        game.refund(id).unwrap();
        assert_eq!(points(&game, "Max"), 0);
        assert_eq!(points(&game, "Anna"), 1000);
        assert_eq!(points(&game, "Jonas"), 1000);
        let history = game.history();
        assert_eq!(history[0].prediction.state, State::Refunded);
        assert_eq!(
            history[0].prediction.shortfalls,
            [Shortfall {
                user: "Max".into(),
                missing: 125
            }]
        );
        assert!(game.refund(id).is_err(), "only once");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cancelling_gives_stakes_back_nobody_on_the_winner_loses_them() {
        let (game, dir) = game();
        game.create_account("Max", "pass1").unwrap();
        give(&game, "Max", 500);
        let a = game
            .create(&Actor::Phil, "A?", &answers(&["x", "y"]), None)
            .unwrap();
        let b = game
            .create(&Actor::Phil, "B?", &answers(&["x", "y"]), None)
            .unwrap();
        game.bet("Max", a, 0, 200).unwrap();
        game.bet("Max", b, 0, 100).unwrap();
        assert_eq!(points(&game, "Max"), 200);
        // Max bet on "x", "y" won (nobody picked it): his 200 are gone.
        game.resolve(&Actor::Phil, a, 1).unwrap();
        assert_eq!(points(&game, "Max"), 200);
        // Cancelled: the 100 come back.
        game.cancel(b).unwrap();
        assert_eq!(points(&game, "Max"), 300);
        assert!(game.cancel(b).is_err());
        assert!(game.refund(b).is_err(), "cancelled: nothing to undo");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn buying_questions_and_limits() {
        let (game, dir) = game();
        game.create_account("Max", "pass1").unwrap();
        game.create_account("Anna", "pass1").unwrap();
        give(&game, "Max", 999);
        let q = || answers(&["Yes", "No"]);
        let buy = |user: &str, on| game.create(&Actor::User(user.into()), "Rain?", &q(), on);
        assert!(buy("Max", Some(0)).unwrap_err().contains("costs"));
        give(&game, "Max", 2500);
        assert!(buy("Max", None).is_err(), "must pick an answer");
        let id = buy("Max", Some(1)).unwrap();
        assert_eq!(points(&game, "Max"), 1500);
        assert_eq!(
            game.views_for("Max")[0].mine,
            Some(MyBet {
                answer: 1,
                amount: 1000
            })
        );
        assert!(game.views_for("Max")[0].manage);
        assert!(
            buy("Max", Some(0)).unwrap_err().contains("running"),
            "one at a time"
        );
        // Others can't resolve it; its buyer can.
        give(&game, "Anna", 1000);
        game.bet("Anna", id, 0, 500).unwrap();
        assert!(game.resolve(&Actor::User("Anna".into()), id, 0).is_err());
        game.resolve(&Actor::User("max".into()), id, 1).unwrap();
        assert_eq!(points(&game, "Max"), 1500 + 1500);
        // Blocked or opted out: no buying, no betting.
        game.set_blocked("Max", true).unwrap();
        assert!(buy("Max", Some(0)).unwrap_err().contains("turned off"));
        assert!(!game.view("Max").unwrap().can_buy);
        game.set_opt_out("Anna", true).unwrap();
        assert!(buy("Anna", Some(0)).is_err());
        let phil = game.create(&Actor::Phil, "Q?", &q(), None).unwrap();
        assert!(game.bet("Anna", phil, 0, 1).is_err());
        assert!(game.views_for("Anna").is_empty(), "opted out: sees nothing");
        // At most three at once.
        game.create(&Actor::Phil, "Q2?", &q(), None).unwrap();
        game.create(&Actor::Phil, "Q3?", &q(), None).unwrap();
        assert!(game.create(&Actor::Phil, "Q4?", &q(), None).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn predictions_survive_a_restart_with_the_whole_history() {
        let (game, dir) = game();
        for i in 0..60 {
            let id = game
                .create(&Actor::Phil, &format!("Q{i}?"), &answers(&["a", "b"]), None)
                .unwrap();
            game.cancel(id).unwrap();
        }
        drop(game);
        let game = Game::load(dir.clone(), None);
        let history = game.history();
        assert_eq!(history.len(), 60, "nothing is dropped");
        assert_eq!(history[0].prediction.question, "Q59?");
        let id = game
            .create(&Actor::Phil, "New?", &answers(&["a", "b"]), None)
            .unwrap();
        assert_eq!(id, 61);
        let _ = std::fs::remove_dir_all(dir);
    }
}
