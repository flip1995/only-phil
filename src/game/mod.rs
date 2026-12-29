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
//! Everything is kept in memory and saved to the database ([`crate::db`])
//! after every change. Passwords are PBKDF2 hashes ([`crate::auth`]); a
//! forgotten one is replaced through a password link from Phil.
//!
//! Predictions only run during streams: starting one and betting need a
//! running stream, and when the last stream stops, betting closes (as if
//! Phil had locked them). Ending them works any time.
//! Trust model: a friend who bought a prediction resolves it themselves; Phil
//! can lock, resolve, cancel or refund any prediction, and block friends from
//! buying predictions.

pub mod accounts;
pub mod predictions;
pub mod ranking;
mod rules;

pub use predictions::{AdminPrediction, PredictionView};
pub use rules::*;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};

use crate::auth::{hash_password, random_token, token_hash};
use crate::config::SettingsStore;
use crate::db::Db;
use crate::db::store::{self, Snapshot, StoredNotice};
use crate::sql;
use crate::wrapped::{self, Line};
use accounts::{Account, Accounts, Login, clean_username, fold};
use predictions::{Bet, Payout, Prediction, Shortfall, State};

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

/// `1000` → `1,000`, as the pages show points.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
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

/// One gift between friends, or points given (taken) in the dashboard, as
/// kept for Phil.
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

/// Every gift ever, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gifts {
    pub gifts: Vec<Gift>,
}

/// The logged-in friend, as their viewer page shows them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AccountView {
    pub username: String,
    pub points: u64,
    pub opted_out: bool,
    pub blocked: bool,
    /// Whether "Start a prediction" is possible right now.
    pub can_buy: bool,
    /// Why not (`None`: it is).
    pub buy_hint: Option<String>,
    pub buy_cost: u64,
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

/// Every prediction ever, for the history.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Predictions {
    pub next_id: u64,
    pub predictions: Vec<Prediction>,
}

/// What the database has, to turn changes into SQL (see [`crate::db::store`]).
#[derive(Default)]
struct Shadow {
    accounts: Accounts,
    predictions: Predictions,
    gifts: Gifts,
}

#[derive(Default)]
struct GameState {
    accounts: Accounts,
    predictions: Predictions,
    gifts: Gifts,
    /// Notices for friends who weren't online (from the Worker).
    notices: Vec<StoredNotice>,
    shadow: Shadow,
    /// Seconds watched toward the next award, per account (not saved).
    progress: HashMap<String, u64>,
    /// A stream runs: predictions can start and take bets.
    streaming: bool,
    /// Hosted mode started from the copy of an earlier run (D1 couldn't be
    /// reached): until D1's data is in, nothing new gets an id or a name
    /// that D1 may have given out meanwhile.
    waiting_for_db: bool,
}

/// While hosted mode runs from an earlier run's copy (see `waiting_for_db`).
pub const WAITING_FOR_DB: &str = "Waiting for the database: try again in a moment.";
/// Predictions without a stream.
pub const NO_STREAM_START: &str = "Start a stream first.";
pub const NO_STREAM_BET: &str = "Predictions open during streams.";

pub struct Game {
    db: RwLock<Arc<Db>>,
    settings: Option<Arc<SettingsStore>>,
    state: Mutex<GameState>,
    /// Viewer login (the `op_session` token) → account, so open pages follow
    /// a log in or out made in another tab of the same browser.
    viewers: Mutex<HashMap<String, String>>,
    /// Bumped on every change; viewer pages then refresh what they show.
    changed: watch::Sender<u64>,
    notices: broadcast::Sender<Notice>,
}

impl Game {
    /// The game with what was read from `db`.
    pub fn open(
        db: Arc<Db>,
        snapshot: Snapshot,
        settings: Option<Arc<SettingsStore>>,
    ) -> Arc<Self> {
        let game = Arc::new(Self {
            db: RwLock::new(db.clone()),
            settings,
            state: Mutex::default(),
            viewers: Mutex::default(),
            changed: watch::Sender::new(0),
            notices: broadcast::Sender::new(64),
        });
        game.switch(db, snapshot);
        game
    }

    /// Uses another database from now on (switching modes), with its data.
    pub fn switch(&self, db: Arc<Db>, snapshot: Snapshot) {
        let mut state = self.state.lock().unwrap();
        *self.db.write().unwrap() = db;
        Self::take(&mut state, snapshot);
        drop(state);
        self.changed.send_modify(|v| *v += 1);
    }

    /// Takes what was read from the database again (the Worker may have
    /// changed something), unless `unchanged` says this side wrote meanwhile.
    pub fn reload(&self, snapshot: Snapshot, unchanged: impl FnOnce() -> bool) -> bool {
        let mut state = self.state.lock().unwrap();
        if !unchanged() {
            return false;
        }
        let before = (state.accounts.clone(), state.gifts.gifts.len());
        Self::take(&mut state, snapshot);
        let changed = before != (state.accounts.clone(), state.gifts.gifts.len());
        // Accounts deleted on the admin page (perhaps with a new one under
        // the same name since): open pages are logged out, as in `delete`.
        let gone: HashSet<String> = before
            .0
            .accounts
            .iter()
            .filter(|old| {
                let now = state.accounts.find(&old.username);
                now.is_none_or(|a| a.created != old.created)
            })
            .map(|old| fold(&old.username))
            .collect();
        state.progress.retain(|name, _| !gone.contains(&fold(name)));
        drop(state);
        if !gone.is_empty() {
            let mut viewers = self.viewers.lock().unwrap();
            viewers.retain(|_, name| !gone.contains(&fold(name)));
        }
        if changed {
            self.changed.send_modify(|v| *v += 1);
        }
        true
    }

    fn take(state: &mut GameState, snapshot: Snapshot) {
        // Fresh from the database: nothing to wait for any more.
        state.waiting_for_db = false;
        state.shadow = Shadow {
            accounts: snapshot.accounts.clone(),
            predictions: snapshot.predictions.clone(),
            gifts: snapshot.gifts.clone(),
        };
        state.accounts = snapshot.accounts;
        state.predictions = snapshot.predictions;
        state.gifts = snapshot.gifts;
        state.notices = snapshot.notices;
    }

    pub fn db(&self) -> Arc<Db> {
        self.db.read().unwrap().clone()
    }

    /// The data came from an earlier run's copy, not the database: creating
    /// accounts, predictions and password links waits until the next
    /// [`Self::reload`] (or [`Self::switch`]) brings the database's data.
    pub fn wait_for_database(&self) {
        self.state.lock().unwrap().waiting_for_db = true;
        self.changed.send_modify(|v| *v += 1);
    }

    pub fn waiting_for_database(&self) -> bool {
        self.state.lock().unwrap().waiting_for_db
    }

    /// Whether a stream runs. When the last one stops, betting closes on
    /// every open prediction.
    pub fn set_streaming(&self, streaming: bool) {
        let mut state = self.state.lock().unwrap();
        if state.streaming == streaming {
            return;
        }
        state.streaming = streaming;
        let mut locked = 0;
        if !streaming {
            for p in &mut state.predictions.predictions {
                if p.state == State::Open {
                    p.state = State::Locked;
                    locked += 1;
                }
            }
        }
        if locked > 0 {
            self.save_predictions(&mut state);
            tracing::info!(locked, "no stream any more: betting closed");
        }
        drop(state);
        // Viewer pages update "Start a prediction" either way.
        self.changed(Vec::new(), Vec::new());
    }

    pub fn streaming(&self) -> bool {
        self.state.lock().unwrap().streaming
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub fn notices(&self) -> broadcast::Receiver<Notice> {
        self.notices.subscribe()
    }

    fn save_accounts(&self, state: &mut GameState) {
        let stmts = store::diff_accounts(&state.shadow.accounts, &state.accounts);
        state.shadow.accounts = state.accounts.clone();
        self.db().push(stmts);
    }

    fn save_predictions(&self, state: &mut GameState) {
        let stmts = store::diff_predictions(&state.shadow.predictions, &state.predictions);
        state.shadow.predictions = state.predictions.clone();
        self.db().push(stmts);
    }

    fn save_gifts(&self, state: &mut GameState) {
        let stmts = store::diff_gifts(&state.shadow.gifts, &state.gifts);
        state.shadow.gifts = state.gifts.clone();
        self.db().push(stmts);
    }

    /// After a change: wake the viewer pages, send notices, note it for Wrapped.
    fn changed(&self, notices: Vec<Notice>, lines: Vec<Line>) {
        self.changed.send_modify(|v| *v += 1);
        for notice in notices {
            let _ = self.notices.send(notice);
        }
        if let Some(settings) = &self.settings {
            wrapped::record(&self.db(), settings, &lines);
        }
    }

    /// For the monthly ranking.
    fn count(&self, at: u64, points: &[(String, i64)]) {
        let (_, tz) = Self::line_time();
        self.db().push(ranking::count(at, tz.into(), points));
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
            return Err(short_password());
        }
        let taken = || name_taken(&username);
        {
            let state = self.state.lock().unwrap();
            if state.waiting_for_db {
                return Err(WAITING_FOR_DB.into());
            }
            if state.accounts.find(&username).is_some() {
                return Err(taken());
            }
        }
        let hash = hash_password(password);
        let mut state = self.state.lock().unwrap();
        if state.waiting_for_db {
            return Err(WAITING_FOR_DB.into());
        }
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
        self.save_accounts(&mut state);
        drop(state);
        tracing::info!(%username, "account created");
        self.changed(Vec::new(), Vec::new());
        Ok(token)
    }

    /// Adds a login; returns its cookie token (only its hash is kept).
    fn add_login(state: &mut GameState, username: &str) -> String {
        let token = random_token();
        let cutoff = now().saturating_sub(LOGIN_IDLE_SECS);
        state.accounts.logins.retain(|l| l.last_used >= cutoff);
        state.accounts.logins.push(Login {
            token: token_hash(&token),
            username: username.to_owned(),
            last_used: now(),
        });
        token
    }

    /// Checks a password and logs the account in. Returns the login token
    /// (`None`: wrong name or password; an account without a password never
    /// matches). Slow (hashing): call from a blocking task.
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
        self.save_accounts(&mut state);
        Some(token)
    }

    pub fn logout(&self, token: &str) {
        let key = token_hash(token);
        let mut state = self.state.lock().unwrap();
        let before = state.accounts.logins.len();
        state.accounts.logins.retain(|l| l.token != key);
        if state.accounts.logins.len() != before {
            self.save_accounts(&mut state);
        }
    }

    /// The account a login token belongs to.
    pub fn user_of_token(&self, token: &str) -> Option<String> {
        let key = token_hash(token);
        let mut state = self.state.lock().unwrap();
        let cutoff = now().saturating_sub(LOGIN_IDLE_SECS);
        let login = state
            .accounts
            .logins
            .iter_mut()
            .find(|l| l.token == key && l.last_used >= cutoff)?;
        // Saved at most once a day (a lost refresh only shortens the login).
        let stale = now().saturating_sub(login.last_used) > 24 * 3600;
        login.last_used = now();
        let username = login.username.clone();
        if stale {
            self.save_accounts(&mut state);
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
        let buy_hint = Self::buy_problem(&state, account);
        Some(AccountView {
            username: account.username.clone(),
            points: account.points,
            opted_out: account.opted_out,
            blocked: account.blocked_from_creating,
            can_buy: buy_hint.is_none(),
            buy_hint,
            buy_cost: BUY_COST,
        })
    }

    pub fn set_opt_out(&self, username: &str, opted_out: bool) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let account = state.accounts.find_mut(username).ok_or(NO_ACCOUNT)?;
        account.opted_out = opted_out;
        self.save_accounts(&mut state);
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
        let mut counted = Vec::new();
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
                counted.push((name.clone(), earned as i64));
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
        self.save_accounts(&mut state);
        drop(state);
        self.count(ts as u64, &counted);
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

    /// Why this account can't buy a prediction now (`None`: it can).
    fn buy_problem(state: &GameState, account: &Account) -> Option<String> {
        if !state.streaming {
            return Some(NO_STREAM_ASK.into());
        }
        if state.waiting_for_db {
            return Some(WAITING_FOR_DB.into());
        }
        if account.opted_out {
            return Some("Turn predictions on first.".into());
        }
        if account.blocked_from_creating {
            return Some("Phil turned off starting predictions for you.".into());
        }
        if account.points < BUY_COST {
            return Some(format!(
                "Starting a prediction costs {} ★.",
                thousands(BUY_COST)
            ));
        }
        let key = fold(&account.username);
        if state
            .predictions
            .predictions
            .iter()
            .any(|p| p.state.unresolved() && p.creator.as_deref().map(fold) == Some(key.clone()))
        {
            return Some("Only one prediction at a time: wait until yours has ended.".into());
        }
        if Self::unresolved(state) >= MAX_UNRESOLVED {
            return Some(format!(
                "{MAX_UNRESOLVED} predictions are running already: wait until one has ended."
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
        if !state.streaming {
            return Err(match actor {
                Actor::Phil => NO_STREAM_START.into(),
                Actor::User(_) => NO_STREAM_ASK.into(),
            });
        }
        if state.waiting_for_db {
            return Err(WAITING_FOR_DB.into());
        }
        if Self::unresolved(&state) >= MAX_UNRESOLVED {
            return Err(format!(
                "{MAX_UNRESOLVED} predictions are running already. Resolve one first."
            ));
        }
        let id = state.predictions.next_id.max(1);
        let mut bets = Vec::new();
        let mut lines = Vec::new();
        let creator = match actor {
            Actor::Phil => None,
            Actor::User(user) => {
                let account = state.accounts.find(user).ok_or(NO_ACCOUNT)?;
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
        self.save_predictions(&mut state);
        if matches!(actor, Actor::User(_)) {
            self.save_accounts(&mut state);
        }
        drop(state);
        tracing::info!(id, %by, "prediction started");
        let notice = Notice {
            user: None,
            text: format!("New prediction from {by}: {question}"),
            always: false,
        };
        self.changed(vec![notice], lines);
        Ok(id)
    }

    /// Puts `amount` points on `answer`. More points can follow, on the same
    /// answer only.
    pub fn bet(&self, user: &str, id: u64, answer: usize, amount: u64) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        if !state.streaming {
            return Err(NO_STREAM_BET.into());
        }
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
            .ok_or("This prediction is gone.")?;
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
        self.save_predictions(&mut state);
        self.save_accounts(&mut state);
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
            .ok_or_else(|| "No such prediction.".into())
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
        self.save_predictions(&mut state);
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
            return Err("This prediction has ended already.".into());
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
        let lost_and_won: Vec<_> = predictions::refund_deltas(&prediction.bets, &payouts)
            .into_iter()
            .map(|(user, back)| (user, -back))
            .collect();
        Self::credit(&mut state, &payouts);
        self.save_predictions(&mut state);
        self.save_accounts(&mut state);
        drop(state);
        self.count(now(), &lost_and_won);
        tracing::info!(id, %answer, "prediction resolved");
        self.changed(notices, vec![line]);
        Ok(())
    }

    /// Ends a prediction without a result: every stake goes back (the
    /// buyer's too). Phil, or the friend who asked it; with or without a
    /// stream.
    pub fn cancel(&self, actor: &Actor, id: u64) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let prediction = Self::find_mut(&mut state, id)?;
        Self::allowed(actor, prediction)?;
        if !prediction.state.unresolved() {
            return Err("This prediction has ended already.".into());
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
        self.save_predictions(&mut state);
        self.save_accounts(&mut state);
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
            return Err("Only resolved predictions can be refunded.".into());
        }
        let deltas = predictions::refund_deltas(&prediction.bets, &prediction.payouts);
        prediction.state = State::Refunded;
        let ended = prediction.ended.unwrap_or_else(now);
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
        self.save_predictions(&mut state);
        self.save_accounts(&mut state);
        drop(state);
        // Out of the month it was in.
        self.count(ended, &deltas);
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
            .map(|p| p.view_for(&me))
            .collect()
    }

    // ---------- Gifts ----------

    /// Moves `amount` points from `from` to `to`: at least 1 (an unsigned
    /// amount, so nobody can pull points from someone else), at most the
    /// giver's balance. Returns the giver's new balance. Blocked friends may
    /// gift too: blocking is about predictions only.
    pub fn gift(&self, from: &str, to: &str, amount: u64, message: &str) -> Result<u64, String> {
        if amount == 0 {
            return Err(GIFT_NOTHING.into());
        }
        let message = clean_message(message);
        let mut state = self.state.lock().unwrap();
        let giver = state
            .accounts
            .find(from)
            .ok_or(LOG_IN_FIRST)?
            .username
            .clone();
        let receiver = state.accounts.find(to).ok_or(NO_FRIEND)?.username.clone();
        if fold(&giver) == fold(&receiver) {
            return Err(GIFT_SELF.into());
        }
        let balance = state.accounts.find(&giver).map_or(0, |a| a.points);
        if amount > balance {
            return Err(gift_too_much(balance));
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
        self.save_accounts(&mut state);
        self.save_gifts(&mut state);
        drop(state);
        tracing::info!(from = %giver, to = %receiver, amount, "points gifted");
        let text = gift_notice(&giver, amount, message.as_deref());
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
            .map(|p| p.clone().into())
            .collect()
    }

    /// Phil gives (`amount` > 0) or takes points; a balance never goes below 0.
    /// Returns the new balance. Not counted as points earned in Wrapped.
    pub fn give_points(&self, username: &str, amount: i64) -> Result<u64, String> {
        if amount == 0 || amount.abs() > MAX_GIVEN {
            return Err(bad_given());
        }
        let mut state = self.state.lock().unwrap();
        let account = state.accounts.find_mut(username).ok_or(NO_ACCOUNT)?;
        let before = account.points;
        account.points = if amount > 0 {
            before.saturating_add(amount.unsigned_abs())
        } else {
            before.saturating_sub(amount.unsigned_abs())
        };
        let (name, after) = (account.username.clone(), account.points);
        self.save_accounts(&mut state);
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
        self.save_gifts(&mut state);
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
        let account = state.accounts.find_mut(username).ok_or(NO_ACCOUNT)?;
        account.blocked_from_creating = blocked;
        self.save_accounts(&mut state);
        drop(state);
        self.changed(Vec::new(), Vec::new());
        Ok(())
    }

    /// Sets the account's password (the friend's own choice, through a
    /// password link), logs it out everywhere else and returns a new login token. Slow (hashing).
    pub fn set_password(&self, username: &str, password: &str) -> Result<String, String> {
        if password.chars().count() < crate::auth::MIN_PASSWORD_CHARS {
            return Err(short_password());
        }
        let hash = hash_password(password);
        let mut state = self.state.lock().unwrap();
        let account = state.accounts.find_mut(username).ok_or(NO_ACCOUNT)?;
        account.hash = hash;
        let name = account.username.clone();
        let key = fold(username);
        state.accounts.logins.retain(|l| fold(&l.username) != key);
        // Also logins the PC hasn't read yet (made by the Worker); before
        // the new login below is written.
        self.db().push(vec![sql!(
            "DELETE FROM logins WHERE name_key = ?1",
            key.clone()
        )]);
        let token = Self::add_login(&mut state, &name);
        self.save_accounts(&mut state);
        drop(state);
        self.viewers.lock().unwrap().retain(|_, u| fold(u) != key);
        tracing::info!(user = %name, "account password set");
        self.changed(Vec::new(), Vec::new());
        Ok(token)
    }

    /// Makes a one-time link for setting this account's password (replacing
    /// an earlier one). Returns the link's token; only its hash is stored.
    pub fn password_link(&self, username: &str) -> Result<String, String> {
        let name_key = {
            let state = self.state.lock().unwrap();
            if state.waiting_for_db {
                return Err(WAITING_FOR_DB.into());
            }
            fold(&state.accounts.find(username).ok_or(NO_ACCOUNT)?.username)
        };
        let token = random_token();
        self.db().push(vec![
            sql!(
                "DELETE FROM password_links WHERE name_key = ?1 OR expires < CAST(?2 AS INTEGER)",
                name_key,
                now()
            ),
            sql!(
                "INSERT INTO password_links (token_hash, name_key, expires) \
                 SELECT ?1, ?2, CAST(?3 AS INTEGER) \
                 WHERE EXISTS (SELECT 1 FROM accounts WHERE name_key = ?2)",
                token_hash(&token),
                name_key,
                now() + LINK_VALID_SECS
            ),
        ]);
        Ok(token)
    }

    /// The account a password link is for, if it still works.
    pub async fn link_account(&self, token: &str) -> Option<String> {
        let db = self.db();
        // A link made a moment ago may still be on its way to D1.
        let _ = db.flush().await;
        let rows = db
            .rows(sql!(
                "SELECT name_key FROM password_links \
                 WHERE token_hash = ?1 AND expires >= CAST(?2 AS INTEGER)",
                token_hash(token),
                now()
            ))
            .await
            .ok()?;
        let key = crate::db::text(rows.first()?, "name_key");
        let state = self.state.lock().unwrap();
        state.accounts.find(&key).map(|a| a.username.clone())
    }

    /// Uses a password link: sets the password and logs the account in.
    /// Returns the account and its login token.
    pub async fn use_password_link(
        self: &Arc<Self>,
        token: &str,
        password: &str,
    ) -> Result<(String, String), String> {
        let name = self.link_account(token).await.ok_or(LINK_INVALID)?;
        if password.chars().count() < crate::auth::MIN_PASSWORD_CHARS {
            return Err(short_password());
        }
        let game = self.clone();
        let (user, pw) = (name.clone(), password.to_owned());
        let login = tokio::task::spawn_blocking(move || game.set_password(&user, &pw))
            .await
            .map_err(|e| e.to_string())??;
        self.db().push(vec![sql!(
            "DELETE FROM password_links WHERE token_hash = ?1",
            token_hash(token)
        )]);
        Ok((name, login))
    }

    /// Notices that waited for this friend (gifts while the PC was off),
    /// handed out once.
    pub fn take_notices(&self, username: &str) -> Vec<String> {
        let key = fold(username);
        let mut state = self.state.lock().unwrap();
        let (mine, rest): (Vec<StoredNotice>, Vec<StoredNotice>) =
            std::mem::take(&mut state.notices)
                .into_iter()
                .partition(|n| n.name_key == key);
        state.notices = rest;
        drop(state);
        if !mine.is_empty() {
            self.db().push(
                mine.iter()
                    .map(|n| sql!("DELETE FROM notices WHERE id = CAST(?1 AS INTEGER)", n.id))
                    .collect(),
            );
        }
        mine.into_iter().map(|n| n.text).collect()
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
        state.notices.retain(|n| n.name_key != key);
        self.save_accounts(&mut state);
        // Also rows the PC doesn't keep or hasn't read yet.
        self.db().push(accounts::forget(&key));
        drop(state);
        self.viewers.lock().unwrap().retain(|_, u| fold(u) != key);
        tracing::info!(%username, "account deleted");
        self.changed(Vec::new(), Vec::new());
        Ok(())
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::predictions::MyBet;
    use super::*;

    /// A game on a fresh in-memory database, with a stream running.
    async fn game() -> (Arc<Game>, Arc<Db>) {
        let db = Db::memory();
        crate::db::schema::migrate(&db).await.unwrap();
        let game = reopen(&db).await;
        game.set_streaming(true);
        (game, db)
    }

    /// The game as the next start reads it from the database.
    async fn reopen(db: &Arc<Db>) -> Arc<Game> {
        Game::open(db.clone(), store::load(db).await.unwrap(), None)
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

    #[tokio::test]
    async fn friends_gift_points_to_each_other() {
        let (game, db) = game().await;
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
        let reloaded = reopen(&db).await;
        assert_eq!(reloaded.gifts(), game.gifts());
        assert_eq!(reloaded.gifts().len(), 3);
        assert_eq!(
            (points(&reloaded, "Max"), points(&reloaded, "Anna")),
            (1, 9)
        );
    }

    #[tokio::test]
    async fn gifts_never_take_points_or_go_negative() {
        let (game, _db) = game().await;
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
        // Blocked from starting predictions: may still gift.
        game.set_blocked("Max", true).unwrap();
        assert_eq!(game.gift("Max", "Anna", 100, ""), Ok(0));
    }

    #[tokio::test]
    async fn phil_gives_and_takes_points_never_below_zero() {
        let (game, db) = game().await;
        game.create_account("Max", "pass1").unwrap();
        let mut notices = game.notices();
        assert_eq!(game.give_points("max", 500), Ok(500));
        assert_eq!(notices.try_recv().unwrap().text, "Phil gave you 500 ★.");
        assert_eq!(game.give_points("Max", -200), Ok(300));
        assert_eq!(game.give_points("Max", -1000), Ok(0));
        assert_eq!(notices.try_recv().unwrap().text, "Phil took 200 ★.");
        assert_eq!(notices.try_recv().unwrap().text, "Phil took 300 ★.");
        assert!(game.give_points("Max", 0).is_err());
        assert!(game.give_points("Max", MAX_GIVEN + 1).is_err());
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
        let again = reopen(&db).await;
        assert_eq!(points(&again, "Max"), 0);
    }

    #[tokio::test]
    async fn accounts_log_in_and_survive_a_restart() {
        let (game, db) = game().await;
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
        assert_eq!(game.login("MAX", "wrong"), None);
        assert_eq!(game.login("Nobody", "pass1"), None);
        let second = game.login("MAX", "pass1").unwrap();
        assert_ne!(token, second);
        game.logout(&token);
        assert!(game.user_of_token(&token).is_none());
        give(&game, "Max", 1234);
        game.set_opt_out("Max", true).unwrap();
        drop(game);
        let game = reopen(&db).await;
        assert_eq!(game.user_of_token(&second).as_deref(), Some("Max"));
        let view = game.view("max").unwrap();
        assert_eq!((view.points, view.opted_out), (1234, true));
        let stored = format!(
            "{:?}",
            db.query(vec![
                sql!("SELECT * FROM accounts"),
                sql!("SELECT * FROM logins")
            ])
            .await
            .unwrap()
        );
        assert!(
            !stored.contains("pass1"),
            "only the password's hash is stored"
        );
        assert!(
            !stored.contains(&second),
            "only the login token's hash is stored"
        );
    }

    /// The rules the Worker has too (cloudflare/hosted/test-vectors.json).
    #[tokio::test]
    async fn rules_match_the_workers() {
        let v: serde_json::Value =
            serde_json::from_str(include_str!("../../cloudflare/hosted/test-vectors.json"))
                .unwrap();
        let m = &v["messages"];
        assert_eq!(m["wrong_login"], WRONG_LOGIN);
        assert_eq!(m["link_invalid"], LINK_INVALID);
        assert_eq!(m["short_password"], short_password());
        for case in v["usernames"].as_array().unwrap() {
            let got = clean_username(case["in"].as_str().unwrap());
            match case["ok"].as_str() {
                Some(ok) => assert_eq!(got.as_deref(), Ok(ok)),
                None => assert_eq!(got.unwrap_err(), case["error"].as_str().unwrap()),
            }
        }
        for case in v["gift_messages"].as_array().unwrap() {
            let out = clean_message(case["in"].as_str().unwrap()).unwrap_or_default();
            assert_eq!(out, case["out"].as_str().unwrap());
        }
        let (accounts, _db) = game().await;
        for (i, case) in v["passwords"].as_array().unwrap().iter().enumerate() {
            let result =
                accounts.create_account(&format!("P{i}"), case["password"].as_str().unwrap());
            match case["error"].as_str() {
                Some(e) => assert_eq!(result.unwrap_err(), e),
                None => assert!(result.is_ok()),
            }
        }
        assert_eq!(
            accounts.give_points("Nobody", 1),
            Err("No such account.".into())
        );
        assert_eq!(m["no_account"], "No such account.");
        for case in v["given_points"].as_array().unwrap().iter().skip(1) {
            let (game, _db) = game().await;
            game.create_account("Max", "pass1").unwrap();
            give(&game, "Max", case["balance"].as_u64().unwrap());
            let mut notices = game.notices();
            let result = game.give_points("max", case["amount"].as_i64().unwrap());
            if let Some(e) = case["error"].as_str() {
                assert_eq!(result.unwrap_err(), e);
                continue;
            }
            assert_eq!(result, Ok(case["after"].as_u64().unwrap()));
            let gift = &game.gifts()[0];
            assert_eq!(gift.amount, case["moved"].as_u64().unwrap());
            assert_eq!(gift.taken, case["taken"].as_bool().unwrap());
            assert!(gift.dashboard && gift.from.is_empty() && gift.to == "Max");
            assert_eq!(
                notices.try_recv().unwrap().text,
                case["notice"].as_str().unwrap()
            );
        }
        for case in v["gifts"].as_array().unwrap().iter().skip(1) {
            let (game, _db) = game().await;
            game.create_account("Max", "pass1").unwrap();
            game.create_account("Anna", "pass1").unwrap();
            give(&game, "Max", case["balance"].as_u64().unwrap());
            let mut notices = game.notices();
            let result = game.gift(
                "Max",
                case["to"].as_str().unwrap(),
                case["amount"].as_u64().unwrap(),
                case["message"].as_str().unwrap_or(""),
            );
            match case["error"].as_str() {
                Some(e) => assert_eq!(result.unwrap_err(), e),
                None => {
                    assert_eq!(result, Ok(case["after"].as_u64().unwrap()));
                    assert_eq!(
                        notices.try_recv().unwrap().text,
                        case["notice"].as_str().unwrap()
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn password_links_set_a_password() {
        let (game, db) = game().await;
        // An account without a password (hash empty) can't log in, but a
        // password link gives it one.
        db.push(vec![sql!(
            "INSERT INTO accounts (name_key, username, hash, points) VALUES ('max', 'Max', '', 300)"
        )]);
        let game = {
            drop(game);
            reopen(&db).await
        };
        assert_eq!(game.login("max", ""), None);
        assert_eq!(game.login("max", "anything"), None);
        let link = game.password_link("max").unwrap();
        game.use_password_link(&link, "secret1").await.unwrap();
        assert!(game.login("max", "secret1").is_some());

        // A password link: one use, the newest link only.
        let first = game.password_link("max").unwrap();
        let link = game.password_link("MAX").unwrap();
        assert_eq!(game.link_account(&first).await, None, "replaced");
        assert_eq!(game.link_account(&link).await.as_deref(), Some("Max"));
        assert_eq!(
            game.use_password_link(&link, "ab").await.unwrap_err(),
            short_password()
        );
        let (name, login) = game.use_password_link(&link, "newpass").await.unwrap();
        assert_eq!(name, "Max");
        assert_eq!(game.user_of_token(&login).as_deref(), Some("Max"));
        assert!(game.login("max", "secret1").is_none());
        assert!(game.login("max", "newpass").is_some());
        assert_eq!(
            game.use_password_link(&link, "again1").await.unwrap_err(),
            LINK_INVALID
        );
        assert!(game.password_link("Nobody").is_err());
        // Expired links don't work.
        let late = game.password_link("max").unwrap();
        db.push(vec![sql!("UPDATE password_links SET expires = 1")]);
        assert_eq!(game.link_account(&late).await, None);
        let again = reopen(&db).await;
        assert_eq!(points(&again, "Max"), 300);
    }

    /// Counts rows of `table` for `name_key`.
    async fn rows_for(db: &Db, table: &str, key: &str) -> usize {
        db.flush().await.unwrap();
        db.rows(sql!(
            &format!("SELECT 1 FROM {table} WHERE name_key = ?1"),
            key.to_owned()
        ))
        .await
        .unwrap()
        .len()
    }

    #[tokio::test]
    async fn new_password_and_delete_also_clear_rows_the_pc_never_read() {
        let (game, db) = game().await;
        game.create_account("Max", "pass1").unwrap();
        // A login the Worker made while the PC wasn't looking.
        let worker_login = || {
            sql!(
                "INSERT INTO logins (token_hash, name_key, last_used) VALUES (?1, 'max', CAST(?2 AS INTEGER))",
                token_hash("worker-cookie"),
                now()
            )
        };
        db.push(vec![worker_login()]);
        let fresh = game.set_password("Max", "newpass").unwrap();
        assert_eq!(
            rows_for(&db, "logins", "max").await,
            1,
            "only the new login"
        );
        let again = reopen(&db).await;
        assert!(again.user_of_token("worker-cookie").is_none());
        assert_eq!(again.user_of_token(&fresh).as_deref(), Some("Max"));

        // Deleting: a waiting link, notices and unread logins go too, so a
        // new "max" inherits nothing.
        let link = game.password_link("Max").unwrap();
        db.push(vec![
            worker_login(),
            sql!(
                "INSERT INTO notices (name_key, text, at) VALUES ('max', 'Anna gave you 5 ★.', CAST(?1 AS INTEGER))",
                now()
            ),
            sql!("INSERT INTO push_choices (name_key) VALUES ('max')"),
            sql!("INSERT INTO calendar_choices (name_key) VALUES ('max')"),
        ]);
        game.delete("Max").unwrap();
        let tables = ["logins", "password_links", "notices"];
        for table in tables.iter().chain(&["push_choices", "calendar_choices"]) {
            assert_eq!(rows_for(&db, table, "max").await, 0, "{table}");
        }
        let game = reopen(&db).await;
        game.create_account("max", "other1").unwrap();
        assert_eq!(game.link_account(&link).await, None);
        assert!(game.take_notices("max").is_empty());
        assert!(game.user_of_token("worker-cookie").is_none());
    }

    #[tokio::test]
    async fn predictions_need_a_running_stream() {
        let (game, _db) = game().await;
        game.create_account("Max", "pass1").unwrap();
        give(&game, "Max", 5000);
        let q = || answers(&["Yes", "No"]);
        game.set_streaming(false);
        assert_eq!(
            game.create(&Actor::Phil, "Rain?", &q(), None).unwrap_err(),
            NO_STREAM_START
        );
        assert_eq!(
            game.create(&Actor::User("Max".into()), "Rain?", &q(), Some(0))
                .unwrap_err(),
            NO_STREAM_ASK
        );
        let view = game.view("Max").unwrap();
        assert!(!view.can_buy);
        assert_eq!(view.buy_hint.as_deref(), Some(NO_STREAM_ASK));
        // Starting a stream wakes the viewer pages ("Start a prediction").
        let mut changed = game.subscribe();
        changed.mark_unchanged();
        game.set_streaming(true);
        assert!(changed.has_changed().unwrap());
        assert!(game.view("Max").unwrap().can_buy);
        let id = game.create(&Actor::Phil, "Rain?", &q(), None).unwrap();
        game.bet("Max", id, 0, 100).unwrap();
        // The last stream stops: betting closes, the prediction stays.
        game.set_streaming(false);
        assert_eq!(game.history()[0].prediction.state, State::Locked);
        assert_eq!(game.bet("Max", id, 0, 100).unwrap_err(), NO_STREAM_BET);
        // A new stream doesn't reopen it; Phil can still end it without one.
        game.set_streaming(true);
        assert!(game.bet("Max", id, 0, 100).unwrap_err().contains("ended"));
        game.set_streaming(false);
        game.resolve(&Actor::Phil, id, 0).unwrap();
        assert_eq!(points(&game, "Max"), 5000);
    }

    #[tokio::test]
    async fn points_count_per_account_while_watching() {
        let (game, _db) = game().await;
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
    }

    /// Place, name and points in this month's ranking.
    async fn ranked(db: &Db, me: &str) -> Vec<(u64, String, i64)> {
        let shown = ranking::show(db, me, now(), Game::line_time().1.into());
        let shown = shown.await.unwrap();
        let friends = shown["friends"].as_array().unwrap().iter();
        friends
            .map(|f| {
                let name = f["name"].as_str().unwrap().into();
                (
                    f["place"].as_u64().unwrap(),
                    name,
                    f["points"].as_i64().unwrap(),
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn the_ranking_counts_watching_but_no_gifts() {
        let (game, db) = game().await;
        for name in ["Max", "Anna", "Jonas"] {
            game.create_account(name, "pass1").unwrap();
        }
        let all: HashSet<String> = ["Max".to_owned(), "Anna".to_owned()].into();
        game.award(&all, award_interval_secs());
        game.award(&["Max".to_owned()].into(), award_interval_secs());
        game.gift("Max", "Jonas", 100, "").unwrap();
        give(&game, "Anna", 1000);
        assert_eq!(
            ranked(&db, "anna").await,
            [(1, "Max".into(), 200), (2, "Anna".into(), 100)]
        );
        ranking::hide(&db, "max", true).await.unwrap();
        ranking::hide(&db, "max", true).await.unwrap();
        assert_eq!(ranked(&db, "max").await, [(1, "Anna".into(), 100)]);
        let shown = ranking::show(&db, "max", now(), 0).await.unwrap();
        assert_eq!(shown["hidden"], true);
        ranking::hide(&db, "max", false).await.unwrap();

        // 2030-01-31 and 2030-02-01: the winners, and a new start.
        let (january, february) = (1_896_048_000, 1_896_134_400);
        let same = [("Max".to_owned(), 50), ("Anna".to_owned(), 50)];
        db.push(ranking::count(january, 0, &same));
        let shown = ranking::show(&db, "max", january, 0).await.unwrap();
        assert_eq!(shown["month"], "2030-01");
        assert_eq!(shown["friends"][1]["place"], 1, "a tie");
        assert!(shown["last"].is_null());
        let shown = ranking::show(&db, "max", february, 0).await.unwrap();
        assert_eq!(shown["friends"], serde_json::json!([]));
        let last =
            serde_json::json!({ "month": "2030-01", "names": ["Anna", "Max"], "points": 50 });
        assert_eq!(shown["last"], last);

        // A new account with an old name starts at 0.
        game.delete("Max").unwrap();
        game.create_account("Max", "pass1").unwrap();
        let both = [(1, "Anna".into(), 100), (2, "Max".into(), 0)];
        assert_eq!(ranked(&db, "max").await, both);
    }

    #[tokio::test]
    async fn the_ranking_has_the_best_and_oneself() {
        let (game, db) = game().await;
        let names: Vec<String> = (1..=8).map(|i| format!("Friend {i}")).collect();
        for name in &names {
            game.create_account(name, "pass1").unwrap();
        }
        // Friend 1 has the most, 7 lost some, 8 has none.
        let mut points: Vec<(String, i64)> = names[..6]
            .iter()
            .cloned()
            .zip((1..=6).map(|i| 700 - 100 * i))
            .collect();
        points.push((names[6].clone(), -50));
        let at = 1_896_048_000;
        db.push(ranking::count(at, 0, &points));
        let lines = async |me: &str| -> Vec<String> {
            let shown = ranking::show(&db, me, at, 0).await.unwrap();
            let friends = shown["friends"].as_array().unwrap().iter();
            friends
                .map(|f| {
                    let gap = if f["gap"] == true { "… " } else { "" };
                    let me = if f["me"] == true { " me" } else { "" };
                    format!(
                        "{gap}{} {} {}{me}",
                        f["place"],
                        f["name"].as_str().unwrap(),
                        f["points"]
                    )
                })
                .collect()
        };
        assert_eq!(lines("friend 2").await.len(), 5);
        assert_eq!(lines("friend 2").await[1], "2 Friend 2 500 me");
        assert_eq!(
            lines("friend 6").await[4..],
            ["5 Friend 5 200", "6 Friend 6 100 me"]
        );
        assert_eq!(lines("friend 8").await[5..], ["… 7 Friend 8 0 me"]);
        assert_eq!(lines("friend 7").await[5..], ["… 7 Friend 7 -50 me"]);
        ranking::hide(&db, "friend 8", true).await.unwrap();
        assert_eq!(lines("friend 8").await.len(), 5);
    }

    #[tokio::test]
    async fn bets_resolve_and_refund() {
        let (game, db) = game().await;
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
        assert_eq!(
            ranked(&db, "max").await,
            [
                (1, "Max".into(), 225),
                (2, "Jonas".into(), 75),
                (3, "Anna".into(), -300)
            ]
        );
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
        assert!(ranked(&db, "max").await.iter().all(|r| r.2 == 0));
    }

    #[tokio::test]
    async fn cancelling_gives_stakes_back_nobody_on_the_winner_loses_them() {
        let (game, _db) = game().await;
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
        game.cancel(&Actor::Phil, b).unwrap();
        assert_eq!(points(&game, "Max"), 300);
        assert!(game.cancel(&Actor::Phil, b).is_err());
        assert!(game.refund(b).is_err(), "cancelled: nothing to undo");
    }

    #[test]
    fn thousands_separators() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(1234567), "1,234,567");
    }

    #[tokio::test]
    async fn the_asker_can_cancel_their_prediction_others_cant() {
        let (game, _db) = game().await;
        game.create_account("Max", "pass1").unwrap();
        game.create_account("Anna", "pass1").unwrap();
        give(&game, "Max", 1500);
        give(&game, "Anna", 800);
        let q = answers(&["Yes", "No"]);
        let id = game
            .create(&Actor::User("Max".into()), "Rain?", &q, Some(0))
            .unwrap();
        game.bet("Anna", id, 1, 300).unwrap();
        assert!(
            game.cancel(&Actor::User("Anna".into()), id)
                .unwrap_err()
                .contains("Only the friend who asked")
        );
        // Without a stream too; every stake goes back, the buyer's 1,000 ★ included.
        game.set_streaming(false);
        game.cancel(&Actor::User("max".into()), id).unwrap();
        assert_eq!(points(&game, "Max"), 1500);
        assert_eq!(points(&game, "Anna"), 800);
        assert_eq!(game.history()[0].prediction.state, State::Cancelled);
        assert!(game.cancel(&Actor::User("Max".into()), id).is_err(), "once");
    }

    #[tokio::test]
    async fn buying_predictions_and_limits() {
        let (game, _db) = game().await;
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
            buy("Max", Some(0))
                .unwrap_err()
                .contains("one prediction at a time"),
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
    }

    #[tokio::test]
    async fn predictions_survive_a_restart_with_the_whole_history() {
        let (game, db) = game().await;
        for i in 0..60 {
            let id = game
                .create(&Actor::Phil, &format!("Q{i}?"), &answers(&["a", "b"]), None)
                .unwrap();
            game.cancel(&Actor::Phil, id).unwrap();
        }
        drop(game);
        let game = reopen(&db).await;
        game.set_streaming(true);
        let history = game.history();
        assert_eq!(history.len(), 60, "nothing is dropped");
        assert_eq!(history[0].prediction.question, "Q59?");
        let id = game
            .create(&Actor::Phil, "New?", &answers(&["a", "b"]), None)
            .unwrap();
        assert_eq!(id, 61);
    }
}
