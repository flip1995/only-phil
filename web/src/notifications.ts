// The bell in the top bar: notifications on this device (Web Push), also
// while the page is closed. Only for friends logged in to an account: what
// they want is kept there, for all their devices. This browser only remembers
// that they are on here.
import { post } from "./login";
import { el } from "./game-lists";
import { placeMenu } from "./game";

/** Set while notifications are on here: the site's key this browser signed up with. */
const KEY = "push";
const OWN = "own";

type League = { id: string; name: string };
type Choices = {
  live: boolean;
  /** Before Phil's streams, without these leagues (and OWN). */
  reminders: boolean;
  muted: string[];
  /** Before the games in "My calendar", without these leagues. */
  mine: boolean;
  mine_muted: string[];
};
/** `my_leagues`: those with games in "My calendar". */
type Info = { key: string; leagues: League[]; my_leagues: League[]; choices: Choices };

const BELL =
  '<svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M6 9a6 6 0 0 1 12 0c0 6 2.5 7 2.5 7h-17S6 15 6 9M10 20a2 2 0 0 0 4 0"/></svg>';

const supported = () => "serviceWorker" in navigator && "PushManager" in window && "Notification" in window;
/** iPhones and iPads (which call themselves Macs) only do it from the home screen. */
const isApplePhone = () => /iPhone|iPad|iPod/.test(navigator.userAgent) || (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1);

function keyBytes(key: string): Uint8Array<ArrayBuffer> {
  const text = atob(key.replaceAll("-", "+").replaceAll("_", "/"));
  return Uint8Array.from(text, (c) => c.charCodeAt(0));
}

export class Notifications {
  readonly menu = el("details", { className: "menu icon-menu bell-menu", hidden: true });
  private body = el("div", { className: "menu-body account-body" });
  private account = "";
  private info?: Info;
  private message = "";
  private failed = false;
  private busy = false;

  constructor() {
    const summary = el("summary", { title: "Notifications" });
    summary.innerHTML = BELL;
    summary.setAttribute("aria-label", "Notifications");
    this.menu.append(summary, this.body);
    this.menu.addEventListener("toggle", () => {
      if (!this.menu.open) return;
      this.message = "";
      this.render();
      // The choices may have changed on another device.
      this.loadInfo().catch((err) => this.show((err as Error).message, true));
    });
  }

  /** Who is logged in on this page (empty: nobody, then there is no bell). */
  setAccount(name: string) {
    if (name === this.account) return;
    this.account = name;
    this.info = undefined;
    this.menu.hidden = !name;
    if (!name) this.menu.open = false;
    this.render();
    // Again on every page load and after logging in: only-phil knows a browser
    // by its login. Not worth a message: the next page load tries again.
    if (name && this.isOn()) this.signUp().catch(() => undefined);
  }

  private isOn = () => !!localStorage.getItem(KEY) && supported() && Notification.permission === "granted";

  private show(message: string, failed = false) {
    this.message = message;
    this.failed = failed;
    this.render();
  }

  private async loadInfo(): Promise<Info> {
    const { account, info: before } = this;
    const choices = before?.choices;
    const response = await fetch("/api/push");
    const data = await response.json().catch(() => ({}));
    if (!response.ok) throw new Error(data.error ?? "Notifications aren't available right now.");
    // Meanwhile somebody else logged in, or a choice was changed here.
    if (account !== this.account || (before && before.choices !== choices)) return data as Info;
    this.info = data as Info;
    if (!this.busy) this.render();
    return this.info;
  }

  /** Signs this browser up at its push service if it isn't yet, and sends in its address. */
  private async signUp() {
    const { key } = this.info ?? (await this.loadInfo());
    await navigator.serviceWorker.register("/sw.js");
    const { pushManager } = await navigator.serviceWorker.ready;
    let subscription = await pushManager.getSubscription();
    // Compared with the key remembered here: Firefox on Android doesn't tell.
    if (subscription && localStorage.getItem(KEY) !== key) {
      await subscription.unsubscribe();
      subscription = null;
    }
    subscription ??= await pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: keyBytes(key) });
    const { endpoint, keys } = subscription.toJSON();
    await post("/api/push", { endpoint, p256dh: keys?.p256dh, auth: keys?.auth });
    localStorage.setItem(KEY, key);
  }

  private async choose(choices: Choices) {
    await post("/api/push/choices", choices);
    if (this.info) this.info.choices = choices;
  }

  private async turnOff() {
    // Off here whatever happens next.
    localStorage.removeItem(KEY);
    const registration = await navigator.serviceWorker.getRegistration();
    const subscription = await registration?.pushManager.getSubscription();
    await subscription?.unsubscribe();
    await post("/api/push/off");
  }

  /** Runs `work`, then shows `done` or what went wrong. */
  private async run(work: () => Promise<unknown>, done = "") {
    this.busy = true;
    this.show("One moment… The first time can take half a minute.");
    try {
      await work();
      this.message = done;
    } catch (err) {
      this.message = (err as Error).message;
      this.failed = true;
    }
    this.busy = false;
    this.render();
  }

  private async turnOn() {
    // Has to be the first thing after the click.
    const permission = await Notification.requestPermission();
    if (permission === "granted") await this.signUp();
    else if (permission === "default") throw new Error("The browser needs your permission first.");
  }

  // ---------- The menu ----------

  private render() {
    const on = this.isOn();
    this.menu.classList.toggle("on", on);
    const status = this.message ? [el("p", { className: this.failed ? "error" : "hint" }, this.message)] : [];
    this.body.replaceChildren(el("strong", {}, "Notifications"), ...(on ? this.switches() : this.offBody()), ...status);
    placeMenu(this.menu);
  }

  private hint = (text: string) => el("p", { className: "hint" }, text);

  private offBody(): HTMLElement[] {
    if (!supported()) {
      return isApplePhone()
        ? [
            this.hint("On an iPhone or iPad this works from the home screen:"),
            el(
              "ol",
              { className: "hint" },
              el("li", {}, "Tap Share, then “Add to Home Screen”."),
              el("li", {}, "Open OnlyPhil from there and log in."),
              el("li", {}, "Tap the bell again."),
            ),
          ]
        : [this.hint("This browser can't show notifications.")];
    }
    if (Notification.permission === "denied") {
      return [this.hint("Your browser blocks notifications, for this site or for all sites. Allow them in its settings, then reload. The ? shows how.")];
    }
    const button = el("button", { className: "primary", disabled: this.busy }, "Turn on");
    button.addEventListener("click", () => this.run(() => this.turnOn()));
    return [this.hint("Get a message on this device when Phil goes live and before planned streams, even while this page is closed."), button];
  }

  private switches(): HTMLElement[] {
    const test = el("button", { disabled: this.busy }, "Send a test");
    test.addEventListener("click", () =>
      this.run(async () => {
        await this.signUp();
        await post("/api/push/test");
      }, "Sent. It should arrive in a few seconds."),
    );
    const off = el("button", { disabled: this.busy }, "Turn off here");
    off.addEventListener("click", () => this.run(() => this.turnOff()));
    return [...(this.info ? this.choiceBoxes(this.info) : []), el("div", { className: "row" }, test, off)];
  }

  private choiceBoxes({ choices, leagues, my_leagues }: Info): HTMLElement[] {
    const box = (label: string, checked: boolean, change: (on: boolean) => Partial<Choices>, className = "") => {
      const input = el("input", { type: "checkbox", checked, disabled: this.busy });
      input.addEventListener("change", () => this.run(() => this.choose({ ...choices, ...change(input.checked) })));
      return el("label", { className }, input, label);
    };
    /** The leagues below a ticked box, to leave some out. */
    const sources = (list: League[], key: "muted" | "mine_muted") =>
      list.map(({ id, name }) =>
        box(
          name,
          !choices[key].includes(id),
          (on) => ({ [key]: on ? choices[key].filter((m) => m !== id) : [...choices[key], id] }),
          "sub",
        ),
      );
    const none = el("p", { className: "hint sub" }, "Pick games under “My calendar” in the calendar first.");
    return [
      box("Phil is live", choices.live, (live) => ({ live })),
      el("p", { className: "bell-group" }, "30 minutes before:"),
      box("Phil's streams", choices.reminders, (reminders) => ({ reminders })),
      ...(choices.reminders ? sources([...leagues, { id: OWN, name: "Everything else" }], "muted") : []),
      box("My calendar", choices.mine, (mine) => ({ mine })),
      ...(choices.mine ? (my_leagues.length ? sources(my_leagues, "mine_muted") : [none]) : []),
      this.hint("These apply to all your devices."),
    ];
  }
}
