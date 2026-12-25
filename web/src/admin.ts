// The online admin page (/admin on the site): calendar, accounts, points, gifts,
// predictions (to read) and the viewer password, with the PC on or off. Only
// the hosted-mode Worker serves it, behind Cloudflare Access.
import {
  api,
  el,
  type Gift,
  historyRow,
  type Prediction,
  showGifts,
  showUsers,
  type User,
} from "./game-lists";
import { CalendarSection } from "./calendar-admin";
import "./style.css";

type Data = {
  email: string | null;
  viewer_password: boolean;
  users: User[];
  gifts: Gift[];
  gift_count: number;
  predictions: Prediction[];
};

const ROOT = "/admin/api";
const REFRESH_MS = 30_000;

const status = el("p", { className: "error" });
const who = el("span", { className: "hint" });
const usersList = el("div", { className: "wide" });
const usersStatus = el("p", { className: "error" });
const giftsList = el("div", { className: "wide" });
const predictionsList = el("div", { className: "game-history" });
const passwordState = el("p", { className: "hint" });
const calendar = new CalendarSection(ROOT);
let shown = "";

/** `force`: redraw even while the cursor is in a list (after an action there). */
async function load(force = false) {
  let data: Data;
  try {
    data = await api<Data>("GET", `${ROOT}/data`);
  } catch (err) {
    // A login that ran out leads to Access's login page, which a script
    // can't follow: that looks like a network error.
    status.textContent =
      err instanceof TypeError
        ? "Can't reach the site, or your login ran out. Reload the page."
        : (err as Error).message;
    return;
  }
  status.textContent = "";
  const key = JSON.stringify(data);
  const typing = usersList.contains(document.activeElement) || predictionsList.contains(document.activeElement);
  if (key === shown || (typing && !force)) return;
  shown = key;
  who.textContent = data.email ?? "";
  passwordState.textContent = data.viewer_password ? "" : "No viewer password is set: nobody can log in.";
  showUsers(usersList, data.users, {
    root: ROOT,
    done: (error, changed) => {
      usersStatus.textContent = error;
      if (!changed) return;
      shown = "";
      load(true);
    },
  });
  showGifts(giftsList, data.gifts, data.gift_count);
  const open = new Set([...predictionsList.querySelectorAll<HTMLElement>("details[open]")].map((d) => d.dataset.id));
  predictionsList.replaceChildren(
    ...(data.predictions.length
      ? data.predictions.map((p) => historyRow(p, open.has(String(p.id))))
      : [el("p", { className: "hint" }, "Nothing yet.")]),
  );
}

function passwordForm(): HTMLElement {
  const input = el("input", { type: "password", placeholder: "New viewer password", autocomplete: "new-password" });
  const result = el("p", { className: "hint" });
  const form = el(
    "form",
    { className: "row" },
    input,
    el("button", { className: "primary", type: "submit" }, "Save password"),
  );
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    if (!confirm("Change the viewer password? Everybody has to log in again with the new one.")) return;
    try {
      await api("POST", `${ROOT}/viewer-password`, { password: input.value });
      input.value = "";
      result.className = "hint";
      result.textContent = "Saved. Friends have to log in again with the new password.";
      load();
    } catch (err) {
      result.className = "error";
      result.textContent = (err as Error).message;
    }
  });
  return el("div", {}, form, passwordState, result);
}

document.querySelector("#app")!.replaceChildren(
  el(
    "div",
    { className: "control admin" },
    el(
      "div",
      { className: "row title-row" },
      el("h1", { className: "logo" }, el("img", { src: "/wordmark.svg", alt: "OnlyPhil" })),
      who,
    ),
    el("p", { className: "hint" }, "Works with the PC on or off. A running PC takes over changes within about 30 seconds."),
    status,
    calendar.element,
    el("section", {}, el("h2", {}, "Users"), usersList, usersStatus),
    el("section", {}, el("h2", {}, "Viewer password"), passwordForm()),
    el("section", {}, el("h2", {}, "Gifts"), giftsList),
    el(
      "section",
      {},
      el("h2", {}, "Predictions"),
      el("p", { className: "hint" }, "Only to read: start and settle them in the control panel on the PC."),
      predictionsList,
    ),
  ),
);
load();
calendar.load();
setInterval(() => {
  if (document.hidden) return;
  load();
  calendar.load();
}, REFRESH_MS);
