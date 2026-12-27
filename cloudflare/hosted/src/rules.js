// The account rules and texts, the same as in Rust (src/game, src/auth);
// test-vectors.json is checked by the tests of both.

const MIN_PASSWORD_CHARS = 4;
const MIN_NAME = 2;
const MAX_NAME = 24;
const MAX_GIFT_MESSAGE = 60;
export const BUY_COST = 1000;

export const LINK_VALID_SECS = 7 * 24 * 3600;
/** The most Phil can give or take in one go. */
export const MAX_GIVEN = 1000000;
/** The admin page lists this many gifts (the newest). */
export const ADMIN_GIFTS = 50;

export const MESSAGES = {
  offline: "Phil's PC is off. This works again when it's on.",
  wrongPassword: "Wrong password.",
  noViewerPassword: "Phil hasn't set a password yet.",
  wrongLogin: "Wrong name or password.",
  linkInvalid: "This link doesn't work (any more). Ask Phil for a new one.",
  shortPassword: `Use at least ${MIN_PASSWORD_CHARS} characters for the password.`,
  logInFirst: "Log in to your account first.",
  wholeNumber: "Enter a whole number of points, 1 or more.",
  giftAtLeastOne: "Gift at least 1 ★.",
  noFriend: "There's no friend with that name.",
  giftSelf: "You can't gift points to yourself.",
  shortViewerPassword: `The password needs at least ${MIN_PASSWORD_CHARS} characters.`,
  noAccount: "No such account.",
  givenPoints: `Enter a number from -${MAX_GIVEN} to ${MAX_GIVEN}, not 0.`,
};

/** Names compare without case. */
export function fold(name) {
  return String(name).trim().toLowerCase();
}

/** A username as typed: trimmed, 2–24 letters, digits, spaces, - or _, single spaces. */
export function cleanUsername(raw) {
  const name = String(raw ?? "").split(/\s+/u).filter(Boolean).join(" ");
  const count = [...name].length;
  if (count < MIN_NAME || count > MAX_NAME) return { error: `Names have ${MIN_NAME} to ${MAX_NAME} characters.` };
  if (!/^[\p{Alphabetic}\p{N} _-]+$/u.test(name)) return { error: "Use letters, digits, spaces, - or _ only." };
  return { name };
}

/** A gift message: control characters removed, trimmed, at most 60 characters; "" means none. */
export function cleanMessage(raw) {
  const text = [...String(raw ?? "")].filter((c) => !/\p{Cc}/u.test(c)).join("").trim();
  return [...text].slice(0, MAX_GIFT_MESSAGE).join("").trimEnd();
}

export function giftNotice(giver, amount, message) {
  return message ? `${giver} gave you ${amount} ★: ${message}` : `${giver} gave you ${amount} ★.`;
}

/** Why a gift can't happen, before looking at balances (null: fine). */
export function giftProblem(amount) {
  if (typeof amount !== "number" || !Number.isSafeInteger(amount) || amount < 0) return MESSAGES.wholeNumber;
  if (amount === 0) return MESSAGES.giftAtLeastOne;
  return null;
}

export function passwordProblem(password) {
  return [...String(password ?? "")].length < MIN_PASSWORD_CHARS ? MESSAGES.shortPassword : null;
}
