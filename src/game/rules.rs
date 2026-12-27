//! Accounts, gifts and predictions: the limits and texts. The Worker is built
//! with this file too.

/// What buying a prediction costs (and becomes the buyer's stake).
pub const BUY_COST: u64 = 1000;
/// How long a password link works.
pub const LINK_VALID_SECS: u64 = 7 * 24 * 3600;
/// The longest gift message, in characters.
pub const MAX_GIFT_MESSAGE: usize = 60;
/// The most Phil can give or take in one go.
pub const MAX_GIVEN: i64 = 1_000_000;

pub const NO_PASSWORD_YET: &str = "Phil hasn't set a password yet.";
pub const WRONG_PASSWORD: &str = "Wrong password.";
pub const WRONG_LOGIN: &str = "Wrong name or password.";
pub const LINK_INVALID: &str = "This link doesn't work (any more). Ask Phil for a new one.";
pub const NO_STREAM_ASK: &str = "You can start a prediction while Phil streams.";
pub const LOG_IN_FIRST: &str = "Log in to your account first.";
pub const NO_ACCOUNT: &str = "No such account.";
pub const NO_FRIEND: &str = "There's no friend with that name.";
pub const GIFT_NOT_WHOLE: &str = "Enter a whole number of points, 1 or more.";
pub const GIFT_NOTHING: &str = "Gift at least 1 ★.";
pub const GIFT_SELF: &str = "You can't gift points to yourself.";

pub fn short_password() -> String {
    format!(
        "Use at least {} characters for the password.",
        crate::auth::MIN_PASSWORD_CHARS
    )
}

/// After too many failed logins.
pub fn too_many_attempts(seconds: u64) -> String {
    format!("Too many attempts. Try again in {} s.", seconds.max(1))
}

pub fn name_taken(name: &str) -> String {
    format!("\"{name}\" is taken. Pick another name or log in.")
}

pub fn bad_given() -> String {
    format!("Enter a number from -{MAX_GIVEN} to {MAX_GIVEN}, not 0.")
}

pub fn gift_too_much(balance: u64) -> String {
    format!("You have {balance} ★.")
}

pub fn gift_notice(giver: &str, amount: u64, message: Option<&str>) -> String {
    match message {
        Some(m) => format!("{giver} gave you {amount} ★: {m}"),
        None => format!("{giver} gave you {amount} ★."),
    }
}

/// A gift message as typed: control characters removed, trimmed, at most
/// [`MAX_GIFT_MESSAGE`] characters; empty means none.
pub fn clean_message(raw: &str) -> Option<String> {
    let text: String = raw.chars().filter(|c| !c.is_control()).collect();
    let text: String = text.trim().chars().take(MAX_GIFT_MESSAGE).collect();
    let text = text.trim_end().to_owned();
    (!text.is_empty()).then_some(text)
}
