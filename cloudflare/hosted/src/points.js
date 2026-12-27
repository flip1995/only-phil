// Gifts, notices, predictions (read-only) and Wrapped.

import { bump, json, now } from "./helpers.js";
import { cleanMessage, fold, giftNotice, giftProblem, MESSAGES } from "./rules.js";

export async function gift(db, site, account, body) {
  const problem = giftProblem(body.amount);
  if (problem) return json({ error: problem }, 400);
  const amount = body.amount;
  const receiver = await db.prepare("SELECT username, name_key FROM accounts WHERE name_key = ?1").bind(fold(body.to ?? "")).first();
  if (!receiver) return json({ error: MESSAGES.noFriend }, 400);
  if (receiver.name_key === account.name_key) return json({ error: MESSAGES.giftSelf }, 400);
  // Taken only if there is enough: never below 0, even with the PC writing too.
  const taken = await db
    .prepare("UPDATE accounts SET points = points - ?1 WHERE name_key = ?2 AND points >= ?1 RETURNING points")
    .bind(amount, account.name_key)
    .first();
  if (!taken) {
    const row = await db.prepare("SELECT points FROM accounts WHERE name_key = ?1").bind(account.name_key).first();
    return json({ error: `You have ${row?.points ?? 0} ★.` }, 400);
  }
  const message = cleanMessage(body.message);
  const t = now();
  const record = { from: account.username, to: receiver.username, amount, at: t };
  if (message) record.message = message;
  const statements = [
    db.prepare("UPDATE accounts SET points = points + ?1 WHERE name_key = ?2").bind(amount, receiver.name_key),
    db.prepare("INSERT INTO gifts (at, data) VALUES (?1, ?2)").bind(t, JSON.stringify(record)),
    db.prepare("INSERT INTO notices (name_key, text, at) VALUES (?1, ?2, ?3)").bind(receiver.name_key, giftNotice(account.username, amount, message), t),
    bump(db),
  ];
  if (site.wrapped_collect !== "0") {
    const tz = Number(site.tz ?? 0);
    const line = { k: "gift", ts: t, tz, f: account.username, t: receiver.username, n: amount };
    statements.push(
      db.prepare("INSERT INTO wrapped_lines (year, line, src) VALUES (?1, ?2, 'worker')").bind(localYear(t, tz), JSON.stringify(line)),
    );
  }
  try {
    await db.batch(statements);
  } catch (e) {
    // The batch is one transaction, so none of it happened: give the points
    // back instead of losing them.
    await db.prepare("UPDATE accounts SET points = points + ?1 WHERE name_key = ?2").bind(amount, account.name_key).run();
    throw e;
  }
  return json({ points: taken.points });
}

function localYear(ts, tz) {
  return new Date((ts + tz * 60) * 1000).getUTCFullYear();
}

export async function takeNotices(db, account) {
  const { results } = await db.prepare("SELECT id, text FROM notices WHERE name_key = ?1 ORDER BY id").bind(account.name_key).all();
  if (results.length) {
    await db.batch([db.prepare("DELETE FROM notices WHERE name_key = ?1 AND id <= ?2").bind(account.name_key, results.at(-1).id), bump(db)]);
  }
  return json({ notices: results.map((r) => r.text) });
}

/** The running predictions, as the PC shows them (read-only here). */
export async function predictionViews(db, account) {
  if (account.opted_out) return [];
  const { results } = await db.prepare("SELECT data FROM predictions ORDER BY id").all();
  return results
    .map((r) => JSON.parse(r.data))
    .filter((p) => p.state === "open" || p.state === "locked")
    .map((p) => {
      const bets = p.bets ?? [];
      const pot = bets.reduce((sum, b) => sum + b.amount, 0);
      const answers = p.answers.map((text, i) => {
        const on = bets.filter((b) => b.answer === i);
        const points = on.reduce((sum, b) => sum + b.amount, 0);
        return { text, points, bettors: on.length, percent: pot ? Math.floor((points * 100) / pot) : 0 };
      });
      const mine = bets.find((b) => b.user === account.username);
      return {
        id: p.id,
        question: p.question,
        creator: p.creator ?? null,
        state: p.state,
        answers,
        pot,
        bettors: bets.length,
        mine: mine ? { answer: mine.answer, amount: mine.amount } : null,
        manage: p.creator === account.username,
      };
    });
}

export async function wrapped(db, site, url, account) {
  const tz = Number(site.tz ?? 0);
  const current = localYear(now(), tz);
  const { results } = await db.prepare("SELECT DISTINCT year FROM wrapped_cache WHERE who = '' ORDER BY year DESC").all();
  const years = results.map((r) => r.year);
  if (!years.includes(current)) years.unshift(current);
  const button = site.wrapped_button === "1";
  const cached = (year, who) =>
    db
      .prepare("SELECT data FROM wrapped_cache WHERE year = ?1 AND who = ?2")
      .bind(year, who)
      .first()
      .then((r) => (r ? JSON.parse(r.data) : null));
  if (url.searchParams.get("sample") && url.searchParams.get("sample") !== "0") {
    const sample = await cached(current, "#sample");
    if (sample) return json({ summary: sample.summary, you: sample.you, years, button });
  }
  let year = Number(url.searchParams.get("year")) || current;
  let summary = await cached(year, "");
  if (!summary && results.length) {
    year = results[0].year;
    summary = await cached(year, "");
  }
  if (!summary) return json({ error: "Wrapped isn't ready yet. It is, once Phil's PC was on for a while." }, 404);
  const you = account ? await cached(year, account.name_key) : null;
  return json({ summary, you, years, button });
}
