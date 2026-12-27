// only-phil's site while the PC is off (hosted mode).
//
// only-phil uploads this Worker itself ("Set up hosting" in the control
// panel): one module per file here, with the web pages in `build.js` and the
// D1 database bound as `DB`. It runs on the site's address (route `host/*`;
// `host/api/ws*` goes straight to the PC). While the PC answers, every request
// passes through unchanged. While it doesn't, the Worker answers from D1:
// logging in, accounts, gifts, notices, predictions (read-only), the calendar
// and Wrapped. No streams.
//
// Two schedules run it by itself: the nightly calendar update (sportsdb.js) and
// the reminders before calendar entries (push.js).
//
// `/admin` is always answered here, with the PC on or off (admin.js), and so
// are the calendar's questions to TheSportsDB (sportsdb.js).

import { admin } from "./admin.js";
import { friendsCalendar, myCalendar, runForPc } from "./calendar.js";
import { bump, cookie, cookieHeaders, json, parseCookies, sha256Hex, siteValues } from "./helpers.js";
import {
  ACCOUNT_COOKIE,
  accountLogin,
  accountOf,
  createAccount,
  IDLE_SECS,
  linkAccount,
  SESSION_COOKIE,
  useLink,
  validViewer,
  view,
  viewerLogin,
} from "./logins.js";
import { asset, offlineOnly, page } from "./pages.js";
import { gift, predictionViews, takeNotices, wrapped } from "./points.js";
import { pushApi, remind } from "./push.js";
import { MESSAGES } from "./rules.js";
import { nightly } from "./sportsdb.js";

const PASS_THROUGH_FAILED = [502, 503, 504, 530];

export default {
  async fetch(request, env, ctx) {
    const { pathname } = new URL(request.url);
    if (pathname === "/admin" || pathname.startsWith("/admin/")) return admin(request, env, ctx);
    if (pathname === "/api/calendar/run") return runForPc(request, env, ctx);
    // Keep the body for answering here if the PC can't.
    const spare = request.method === "GET" || request.method === "HEAD" ? request : request.clone();
    try {
      const response = await fetch(request);
      // 530: the tunnel is down; 502-504: only-phil isn't answering.
      if (!PASS_THROUGH_FAILED.includes(response.status)) return response;
    } catch {
      // Unreachable: answer here.
    }
    return handle(spare, env);
  },
  async scheduled(controller, env) {
    // Every minute: reminders. The other schedule is the nightly update.
    if (controller.cron === "* * * * *") await remind(env.DB);
    else await nightly(controller.scheduledTime, env);
  },
};

/** Answers as the PC would, from D1. */
async function handle(request, env) {
  const url = new URL(request.url);
  const db = env.DB;
  let site;
  try {
    site = await siteValues(db);
  } catch {
    site = {};
  }
  if (site.active !== "1") return offlineOnly(url);
  const path = url.pathname;
  if (path.startsWith("/api/")) {
    try {
      return await api(request, url, db, site);
    } catch (e) {
      console.error(e);
      return json({ error: `Something went wrong: ${e.message ?? e}` }, 500);
    }
  }
  if (path === "/" || path === "/index.html" || path === "/password") return page("/index.html", url);
  if (path === "/wrapped" || path === "/wrapped/") return page("/wrapped.html", url);
  return asset(path);
}

async function api(request, url, db, site) {
  const path = url.pathname;
  const method = request.method;
  const cookies = parseCookies(request.headers.get("cookie") ?? "");
  const ip = request.headers.get("cf-connecting-ip") ?? "unknown";
  const viewer = await validViewer(db, cookies[SESSION_COOKIE]);
  const account = viewer ? await accountOf(db, cookies[ACCOUNT_COOKIE]) : null;
  const body = method === "POST" ? await request.json().catch(() => ({})) : {};

  if (method === "GET" && path === "/api/session") {
    const headers = new Headers();
    if (viewer) headers.append("set-cookie", cookie(SESSION_COOKIE, cookies[SESSION_COOKIE], IDLE_SECS));
    if (account) headers.append("set-cookie", cookie(ACCOUNT_COOKIE, cookies[ACCOUNT_COOKIE], IDLE_SECS));
    return json({ authenticated: !!viewer, wrapped_button: site.wrapped_button === "1", offline: true }, 200, headers);
  }
  if (method === "POST" && path === "/api/login") return viewerLogin(db, site, ip, body);
  if (method === "POST" && path === "/api/password-link") {
    const name = await linkAccount(db, body.token);
    return name ? json({ username: name }) : json({ error: MESSAGES.linkInvalid }, 400);
  }
  if (method === "POST" && path === "/api/password-link/use") return useLink(db, body);
  if (method === "POST" && path === "/api/account/logout") {
    if (cookies[ACCOUNT_COOKIE]) {
      await db.batch([db.prepare("DELETE FROM logins WHERE token_hash = ?1").bind(await sha256Hex(cookies[ACCOUNT_COOKIE])), bump(db)]);
    }
    return json({ ok: true }, 200, cookieHeaders(cookie(ACCOUNT_COOKIE, "", 0)));
  }

  if (!viewer) return new Response(null, { status: 401 });
  if (method === "GET" && path === "/api/calendar") return json(await friendsCalendar(db));
  if (method === "GET" && path === "/api/account") return json({ account: account && view(account) });
  if (method === "POST" && path === "/api/account/create") return createAccount(db, ip, body);
  if (method === "POST" && path === "/api/account/login") return accountLogin(db, ip, body);
  if (method === "GET" && path === "/api/wrapped") return wrapped(db, site, url, account);

  if (!account) return json({ error: MESSAGES.logInFirst }, 401);
  if (path === "/api/calendar/mine") {
    const answer = await myCalendar(db, method, body, account.name_key);
    if (answer) return answer;
  }
  if (path === "/api/push" || path.startsWith("/api/push/")) {
    const answer = await pushApi(db, method, path.slice("/api/push".length), body, cookies[SESSION_COOKIE], account);
    if (answer) return answer;
  }
  if (method === "POST" && path === "/api/account/gift") return gift(db, site, account, body);
  if (method === "GET" && path === "/api/accounts/names") {
    const { results } = await db.prepare("SELECT username FROM accounts WHERE name_key <> ?1 ORDER BY name_key").bind(account.name_key).all();
    return json({ names: results.map((r) => r.username) });
  }
  if (method === "POST" && path === "/api/account/notices") return takeNotices(db, account);
  if (method === "GET" && path === "/api/predictions") return json({ predictions: await predictionViews(db, account) });
  return json({ error: MESSAGES.offline }, 503);
}
