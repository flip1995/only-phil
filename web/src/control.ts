import { CalendarSection } from "./calendar-admin";
import { dateTimeText } from "./dates";
import { DOCS } from "./docs";
import { loadGame, predictionsSection, renderGame, usersSection } from "./dashboard-game";
import "./style.css";

const calendar = new CalendarSection("/api");

type SourceSpec = { kind: string; [key: string]: unknown };
type Source = { spec: SourceSpec; title: string };
type Stream = {
  id: number;
  /** What viewers see: the name, or else the window title. */
  title: string;
  name: string | null;
  source_title: string;
  source: SourceSpec;
  monitor: { muted: boolean; volume: number };
  audio?: string;
  /** Null when the stream's sound can't be changed. */
  audio_choice: AudioChoice | null;
  paused?: string;
  quality: StreamQuality;
  /** Viewer pages that have this stream open. */
  viewers: number;
  /** Their names (null: no name given). */
  viewer_names: (string | null)[];
};
type StreamQuality = {
  resolution: "720p" | "1080p" | "1440p" | "source";
  fps: number;
  /** null = automatic from size and frame rate. */
  bitrate_kbps: number | null;
};
type AudioChoice = { kind: "automatic" } | { kind: "process"; pid: number } | { kind: "system" };
type AudioSession = { pid: number; name: string; title?: string; playing: boolean };
type AudioSupport = { audio: { monitor_supported: boolean; vb_cable: boolean }; windows: boolean };
type Settings = {
  password_set: boolean;
  viewer_port: number;
  control_port: number;
  udp_port: number;
  transport: "direct" | "cloudflare";
  web_access: "tunnel" | "dyndns";
  relay_ipv4: boolean;
  tunnel_token_set: boolean;
  https_port: number;
  dyndns: { hostname: string; update_url: string; username: string; password_set: boolean };
  cloudflare: {
    account_id: string;
    sfu_app_id: string;
    sfu_app_secret_set: boolean;
    turn_key_id: string;
    turn_api_token_set: boolean;
    analytics_token_set: boolean;
    monthly_limit_gb: number;
    billing_cycle_day: number;
  };
  wrapped_collect: boolean;
  wrapped_button: boolean;
  notify_live: boolean;
};
type TunnelStatus = {
  state: "off" | "downloading" | "connecting" | "connected" | "error";
  message: string;
  connections: number;
  cloudflared_version: string | null;
  log: string[];
  origin_problem: { message: string; service: string | null; at: number } | null;
};
type DynDnsResult = { at: number; ok: boolean; response: string; message: string; ipv4: string | null; ipv6: string | null };
type DynDnsStatus = { active: boolean; last: DynDnsResult | null };
type UsageStatus = {
  state: "unknown" | "not_configured" | "ok" | "over_limit" | "error";
  used_bytes: number | null;
  limit_bytes: number;
  period_start: string;
  checked_at: number | null;
  message: string;
  datasets: string[];
};
type RelayStatus = { state: "idle" | "starting" | "publishing" | "error"; message: string; viewers: number };
type Network = { tunnel: TunnelStatus; dyndns: DynDnsStatus; usage: UsageStatus; relay: RelayStatus };
type StreamProfile = {
  supported: boolean;
  exists: boolean;
  size_bytes: number;
  modified: number | null;
  in_use: boolean;
};
type Check = { level: "ok" | "warn" | "error" | "info"; title: string; detail: string };

const app = document.getElementById("app")!;

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<HTMLElementTagNameMap[K]> = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
}

/** Shows a message, turning URLs in it into links. */
function showMessage(target: HTMLElement, message: string) {
  const parts = message.split(/(https?:\/\/\S+)/);
  target.replaceChildren(
    ...parts.map((part, i) =>
      i % 2 === 1 ? el("a", { href: part, target: "_blank", rel: "noopener" }, part) : part,
    ),
  );
}

async function api<T>(method: string, path: string, body?: unknown): Promise<T> {
  const res = await fetch(path, {
    method,
    // Every request is JSON: the server rejects anything else that changes state.
    headers: { "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error ?? `${res.status} ${res.statusText}`);
  return data as T;
}

const streamsList = el("div");
const sourceSelect = el("select");
const urlInput = el("input", {
  type: "text",
  placeholder: "Start page (optional; empty: New Tab page), e.g. https://www.twitch.tv",
  hidden: true,
});
const PROXY_CHOICE_KEY = "only-phil.useProxy";
const useProxyBox = el("input", { type: "checkbox", checked: localStorage.getItem(PROXY_CHOICE_KEY) === "1" });
useProxyBox.addEventListener("change", () =>
  localStorage.setItem(PROXY_CHOICE_KEY, useProxyBox.checked ? "1" : "0"),
);
const useProxyLabel = el("label", { className: "row", hidden: true }, useProxyBox, "Use the proxy in this window");
/** Whether a stream browser proxy is set (the checkbox only shows then). */
let proxyConfigured = false;
const addError = el("p", { className: "error" });
const audioHint = el("p", { className: "hint" });
let monitorSupported = false;
let audioSessions: AudioSession[] = [];
const passwordInput = el("input", {
  type: "password",
  placeholder: "New password (at least 4 characters)",
});
const passwordStatus = el("p", { className: "hint" });
const statusText = el("span");
const onlineText = el("span");
const statusLine = el("p", { className: "hint" }, statusText, onlineText);
/** "👁 N watching" per stream, updated in place on every poll. */
const viewerCounts = new Map<number, HTMLElement>();
const quitButton = el(
  "button",
  { className: "danger", title: "Stops all streams and ends only-phil" },
  "Quit only-phil",
);
quitButton.addEventListener("click", async () => {
  if (!confirm("Quit only-phil? All streams stop for everyone, and the page goes offline.")) return;
  quitButton.disabled = true;
  try {
    await api("POST", "/api/quit", {});
  } catch {
    // It may already be gone; that's fine.
  }
  document.body.replaceChildren(
    el(
      "main",
      { className: "control" },
      el("h1", {}, "only-phil has stopped"),
      el("p", { className: "hint" }, "You can close this tab. Start only-phil.exe again to host."),
    ),
  );
});
const profileSection = el("section", { hidden: true });
const wrappedSection = el("section");
const notifyLine = el("div");
const hostingSection = el("section");
// "Start with Windows" (only shown where it exists).
const appSection = el("section", { hidden: true });
const autostartBox = el("input", { type: "checkbox" });
const autostartStatus = el("p", { className: "hint" });
const profileStatus = el("p");
const profileError = el("p", { className: "error" });
const profileSetupButton = el("button", { className: "primary" }, "Set up stream browser");
const profileResetButton = el("button", {}, "Reset stream profile");

function render() {
  const addButton = el("button", { className: "primary" }, "Add stream");
  addButton.addEventListener("click", () => addStream(addButton));
  sourceSelect.addEventListener("change", showUrlInput);
  const refreshButton = el("button", { title: "Refresh the list" }, "↻");
  refreshButton.addEventListener("click", loadSources);

  const passwordForm = el(
    "form",
    { className: "row" },
    passwordInput,
    el("button", { className: "primary", type: "submit" }, "Save password"),
  );
  passwordForm.addEventListener("submit", async (e) => {
    e.preventDefault();
    try {
      await api("POST", "/api/password", { password: passwordInput.value });
      passwordInput.value = "";
      passwordStatus.textContent = "Saved. Friends have to log in again with the new password.";
    } catch (err) {
      passwordStatus.textContent = String((err as Error).message);
    }
  });

  renderGame();
  app.replaceChildren(
    el(
      "div",
      { className: "control" },
      el(
        "div",
        { className: "row title-row" },
        el("h1", { className: "logo" }, el("img", { src: "/wordmark.svg", alt: "OnlyPhil" })),
        quitButton,
      ),
      statusLine,
      el(
        "section",
        {},
        el("h2", {}, "Streams"),
        streamsList,
        el("div", { className: "row add-row" }, sourceSelect, refreshButton, addButton),
        el("div", { className: "row" }, urlInput),
        useProxyLabel,
        addError,
        audioHint,
        notifyLine,
      ),
      predictionsSection,
      calendar.element,
      usersSection,
      profileSection,
      el("section", {}, el("h2", {}, "Viewer password"), passwordForm, passwordStatus),
      appSection,
      wrappedSection,
      el("section", {}, el("h2", {}, "Web access"), webForm, webStatus, webSaved),
      hostingSection,
      el("section", {}, el("h2", {}, "Streaming"), streamingForm, streamingSaved),
      el("section", {}, el("h2", {}, "Cloudflare"), cloudflareForm, usageCard, cloudflareSaved),
      el(
        "section",
        {},
        el("h2", {}, "Test connection"),
        el(
          "p",
          { className: "hint" },
          "Shows how your friends reach this PC and what has to be open in your router.",
        ),
        testButton,
        testResults,
      ),
    ),
  );
}

const ago = (unix: number | null) => {
  if (!unix) return "never";
  const s = Math.max(0, Math.round(Date.now() / 1000 - unix));
  if (s < 60) return `${s} s ago`;
  if (s < 3600) return `${Math.round(s / 60)} min ago`;
  return dateTimeText(unix * 1000);
};
const gb = (bytes: number | null) => (bytes === null ? "?" : (bytes / 1e9).toFixed(2));

function badge(text: string, kind: "ok" | "warn" | "error" | "info") {
  return el("span", { className: `badge ${kind}` }, text);
}

function field(label: string, input: HTMLElement, hint?: string | Node) {
  return el(
    "label",
    { className: "field" },
    el("span", {}, label),
    hint ? el("span", { className: "stack" }, input, el("small", { className: "hint" }, hint)) : input,
  );
}

function select(name: string, value: string, options: [string, string][]) {
  return el(
    "select",
    { name },
    ...options.map(([v, label]) => el("option", { value: v, selected: v === value }, label)),
  );
}

function text(name: string, value: string, placeholder = "") {
  return el("input", { type: "text", name, value, placeholder, autocomplete: "off", spellcheck: false });
}

/** A write-only secret: shows whether one is saved; empty input keeps it. */
function secret(name: string, isSet: boolean, placeholder: string) {
  const input = el("input", {
    type: "password",
    name,
    placeholder: isSet ? "Saved. Type to replace." : placeholder,
    autocomplete: "new-password",
  });
  const wrap = el("span", { className: "row secret" }, input);
  if (isSet) {
    const clear = el("button", { type: "button", title: "Remove the saved value" }, "Remove");
    clear.addEventListener("click", () => {
      input.value = "";
      input.dataset.clear = "1";
      input.placeholder = "Will be removed when you save.";
    });
    wrap.append(badge("saved", "ok"), clear);
  } else {
    wrap.append(badge("not set", "warn"));
  }
  return wrap;
}

/** Secret values to send: typed ones, or "" for removal; untouched ones are left out. */
function secretValue(form: HTMLFormElement, name: string): string | undefined {
  const input = form.elements.namedItem(name) as HTMLInputElement | null;
  if (!input) return undefined;
  if (input.value) return input.value;
  return input.dataset.clear ? "" : undefined;
}

const webForm = el("form");
const webStatus = el("div");
const webSaved = el("p", { className: "hint" });
const streamingForm = el("form");
const streamingSaved = el("p", { className: "hint" });
const cloudflareForm = el("form");
const cloudflareSaved = el("p", { className: "hint" });
const usageCard = el("div", { className: "card" });
const testButton = el("button", { className: "primary" }, "Run test");
const testResults = el("div");
testButton.addEventListener("click", runTest);

async function saveSettings(update: object, status: HTMLElement, message: string) {
  try {
    await api("POST", "/api/settings", update);
    status.textContent = message;
    await loadSettings();
    await loadNetwork();
  } catch (err) {
    status.textContent = String((err as Error).message);
  }
}

async function loadStatus() {
  const status = await api<{ version: string; viewer_url: string; media_addresses: string[] }>(
    "GET",
    "/api/status",
  );
  statusText.textContent = `Version ${status.version} · viewer page ${status.viewer_url} · media on ${status.media_addresses.join(", ")}`;
}

async function loadSources() {
  const { sources } = await api<{ sources: Source[] }>("GET", "/api/sources");
  sourceSelect.replaceChildren(
    ...sources.map((s, i) => el("option", { value: String(i), title: s.title }, shorten(s.title, 70))),
  );
  sourceSelect.dataset.sources = JSON.stringify(sources);
  if (sources.length === 0) sourceSelect.append(el("option", { disabled: true }, "Nothing to stream"));
  showUrlInput();
}

/** A page in Cloudflare's dashboard. `/?to=/:account/…` links let the
 * dashboard fill in the account; the bare URL opens the account overview. */
function cloudflareLink(text: string, path = "") {
  return el(
    "a",
    { href: `https://dash.cloudflare.com/${path}`, target: "_blank", rel: "noopener" },
    text,
  );
}

/** A hint made of text and links, e.g. hint("Go to ", link, ".") */
function hint(...parts: (string | Node)[]) {
  return el("span", {}, ...parts);
}

const CF = {
  tunnels: "?to=/:account/tunnels",
  sfu: "?to=/:account/realtime/sfu",
  turn: "?to=/:account/realtime/turn",
  apiTokens: "profile/api-tokens",
};

/** Window titles can be very long; the full title stays in the tooltip. */
function shorten(text: string, max: number): string {
  return text.length > max ? `${text.slice(0, max - 1)}…` : text;
}

function selectedSource(): Source | undefined {
  const sources: Source[] = JSON.parse(sourceSelect.dataset.sources ?? "[]");
  return sources[Number(sourceSelect.value)];
}

/** Browser streams can start on a page of the streamer's choice. */
function showUrlInput() {
  const browser = selectedSource()?.spec.kind === "browser";
  urlInput.hidden = !browser;
  useProxyLabel.hidden = !browser || !proxyConfigured;
}

async function addStream(button: HTMLButtonElement) {
  addError.textContent = "";
  const source = selectedSource();
  if (!source) return;
  const spec = { ...source.spec };
  if (spec.kind === "browser" && urlInput.value.trim()) spec.url = urlInput.value.trim();
  if (spec.kind === "browser" && proxyConfigured && useProxyBox.checked) spec.proxy = true;
  const name = await askStreamName(source.title);
  if (name === null) return;
  button.disabled = true;
  button.textContent = "Starting…";
  try {
    await api("POST", "/api/streams", { source: spec, name });
    urlInput.value = "";
    loadGame();
    await loadStreams();
    await loadSources();
  } catch (err) {
    showMessage(addError, String((err as Error).message));
  } finally {
    button.disabled = false;
    button.textContent = "Add stream";
  }
}

/**
 * Asks what the new stream is called (offering earlier names), so the same
 * show keeps one name in Wrapped. Resolves to "" to skip, null to cancel.
 */
function askStreamName(sourceTitle: string): Promise<string | null> {
  return new Promise((resolve) => {
    const input = el("input", {
      className: "stream-name",
      placeholder: "e.g. Darts, Bundesliga, Movie night",
      maxLength: 60,
    });
    const combo = nameCombo(input, () => {});
    const cancel = el("button", { type: "button" }, "Cancel");
    const form = el(
      "form",
      { className: "dialog-box" },
      el("h3", {}, "What are you streaming?"),
      el(
        "p",
        { className: "hint" },
        `Your friends see this name, and Wrapped counts it. Pick an earlier name to keep it the same. Empty: "${shorten(sourceTitle, 40)}".`,
      ),
      combo,
      el(
        "div",
        { className: "row dialog-actions" },
        cancel,
        el("button", { className: "primary", type: "submit" }, "Add stream"),
      ),
    );
    const dialog = el("div", { className: "dialog" }, form);
    const done = (value: string | null) => {
      dialog.remove();
      document.removeEventListener("keydown", onKey);
      resolve(value);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") done(null);
    };
    cancel.addEventListener("click", () => done(null));
    // Close on a click on the backdrop, but only if the press started there:
    // picking a name that hangs below the box hides the list on mousedown,
    // so the mouseup (and the click) land on the backdrop.
    let pressedBackdrop = false;
    dialog.addEventListener("mousedown", (e) => {
      pressedBackdrop = e.target === dialog;
    });
    dialog.addEventListener("click", (e) => {
      if (e.target === dialog && pressedBackdrop) done(null);
    });
    document.addEventListener("keydown", onKey);
    form.addEventListener("submit", (e) => {
      e.preventDefault();
      done(input.value.trim());
    });
    document.body.append(dialog);
    input.focus();
    // Show the earlier names right away (also if the focus event didn't fire).
    input.dispatchEvent(new Event("focus"));
  });
}

async function loadAudioSessions() {
  const { sessions } = await api<{ sessions: AudioSession[] }>("GET", "/api/audio-sessions");
  audioSessions = sessions;
  await loadStreams();
}

const choiceKey = (c: AudioChoice) => (c.kind === "process" ? `process:${c.pid}` : c.kind);

function parseChoice(key: string): AudioChoice {
  if (key.startsWith("process:")) return { kind: "process", pid: Number(key.slice(8)) };
  return { kind: key as "automatic" | "system" };
}

/** The "Sound from" picker of one stream. */
function soundPicker(stream: Stream) {
  const status = el("small", { className: "hint" });
  const select = el("select", { title: "Where this stream's sound comes from" });
  const choice = stream.audio_choice;
  const options: [string, string][] = [["automatic", "Automatic (the window's app)"]];
  if (choice) {
    for (const s of audioSessions) {
      const label = `${s.name}${s.title ? ` — ${s.title}` : ""}${s.playing ? " ♪" : ""}`;
      options.push([`process:${s.pid}`, label]);
    }
    if (choice.kind === "process" && !audioSessions.some((s) => s.pid === choice.pid)) {
      options.push([choiceKey(choice), `App with process id ${choice.pid}`]);
    }
    options.push(["system", "All PC sound"]);
  }
  const current = choice ? choiceKey(choice) : "automatic";
  select.append(
    ...options.map(([value, label]) => el("option", { value, selected: value === current }, label)),
  );
  select.disabled = !choice;
  select.addEventListener("change", async () => {
    select.disabled = true;
    status.textContent = "Switching…";
    try {
      await api("POST", `/api/streams/${stream.id}/audio-source`, { source: parseChoice(select.value) });
      shownStreams = "";
      await loadStreams();
    } catch (err) {
      status.textContent = String((err as Error).message);
      select.value = current;
      select.disabled = false;
    }
  });
  const refresh = el("button", { title: "Refresh the list of apps with sound", disabled: !choice }, "↻");
  refresh.addEventListener("click", loadAudioSessions);
  return el(
    "div",
    { className: "sound-from" },
    el("label", { className: "hint" }, "Sound from", select),
    refresh,
    status,
  );
}

profileSetupButton.addEventListener("click", () =>
  profileAction("/api/stream-profile/setup", profileSetupButton),
);
profileResetButton.addEventListener("click", () => {
  if (
    confirm(
      "Delete the stream profile? Extensions and logins in it are lost; new browser streams start with an empty Chrome.",
    )
  ) {
    profileAction("/api/stream-profile/reset", profileResetButton);
  }
});

async function profileAction(path: string, button: HTMLButtonElement) {
  profileError.textContent = "";
  button.disabled = true;
  try {
    await api("POST", path, {});
  } catch (err) {
    showMessage(profileError, String((err as Error).message));
  } finally {
    button.disabled = false;
    await loadStreamProfile();
  }
}

let profileTimer: number | undefined;

type BrowserProxy = { server: string; scope: "all" | "only"; bypass: string; only: string };
const proxyServer = el("input", {
  type: "text",
  placeholder: "e.g. socks5://127.0.0.1:1080 (empty = no proxy)",
});
const proxyScope = select("scope", "all", [
  ["all", "All sites"],
  ["only", "Only these sites"],
]);
const proxyOnly = el("input", {
  type: "text",
  placeholder: "e.g. *.example.com; *.example-cdn.com",
});
const proxyBypass = el("input", {
  type: "text",
  placeholder: "Optional: hosts without proxy, e.g. localhost;*.example.com",
});
const proxyStatus = el("p", { className: "hint" });
const proxyForm = el(
  "form",
  {},
  field(
    "Proxy",
    proxyServer,
    "socks5://, socks4://, http:// or https://. DNS goes through the proxy too. " +
      "Chrome can't log in to SOCKS proxies with a username and password.",
  ),
  field("Use it for", proxyScope),
  field(
    "Sites",
    proxyOnly,
    "Separated by ;. *.example.com also covers example.com. Sites often load video from other domains too: add them if needed.",
  ),
  field("No proxy for", proxyBypass),
  el("div", { className: "row" }, el("button", { className: "primary", type: "submit" }, "Save proxy")),
  proxyStatus,
);
let proxyLoaded = false;
/** Shows the site list or the bypass list, depending on the scope. */
function showProxyScope() {
  const only = proxyScope.value === "only";
  proxyOnly.closest("label")!.hidden = !only;
  proxyBypass.closest("label")!.hidden = only;
}
proxyScope.addEventListener("change", showProxyScope);
function fillProxy(proxy: BrowserProxy) {
  proxyServer.value = proxy.server;
  proxyScope.value = proxy.scope;
  proxyOnly.value = proxy.only;
  proxyBypass.value = proxy.bypass;
  proxyConfigured = proxy.server !== "";
  showProxyScope();
  showUrlInput();
}
proxyForm.addEventListener("submit", async (e) => {
  e.preventDefault();
  try {
    const { proxy } = await api<{ proxy: BrowserProxy }>("POST", "/api/stream-profile/proxy", {
      server: proxyServer.value,
      scope: proxyScope.value,
      bypass: proxyBypass.value,
      only: proxyOnly.value,
    });
    fillProxy(proxy);
    proxyStatus.className = "hint";
    proxyStatus.textContent = proxy.server
      ? "Saved. Tick \"Use the proxy in this window\" when you add a Chrome window. The setup window always uses it."
      : "Saved. Browser streams don't use a proxy.";
  } catch (err) {
    proxyStatus.className = "error";
    proxyStatus.textContent = String((err as Error).message);
  }
});

/** The stream browser section; polls faster while the setup window is open. */
async function loadStreamProfile() {
  clearTimeout(profileTimer);
  let profile: StreamProfile | null = null;
  try {
    let proxy: BrowserProxy | undefined;
    ({ profile, proxy } = await api<{ profile: StreamProfile | null; proxy: BrowserProxy }>(
      "GET",
      "/api/stream-profile",
    ));
    // Fill the form once; don't overwrite what the user is typing.
    if (proxy && !proxyLoaded) {
      fillProxy(proxy);
      proxyLoaded = true;
    }
  } catch {
    // Shown again on the next poll.
  }
  profileTimer = setTimeout(loadStreamProfile, profile?.in_use ? 3000 : 30000);
  if (!profile?.supported) {
    profileSection.hidden = true;
    return;
  }
  profileSection.hidden = false;
  const mb = Math.max(1, Math.round(profile.size_bytes / 1e6));
  if (profile.in_use) {
    profileStatus.replaceChildren(
      badge("setup window open", "warn"),
      " Install extensions and log in, then close the window. Browser streams can start once it's closed.",
    );
  } else if (profile.exists) {
    profileStatus.replaceChildren(
      badge("ready", "ok"),
      ` ${mb} MB, last changed ${ago(profile.modified)}. Every new browser stream starts with this profile.`,
    );
  } else {
    profileStatus.replaceChildren(
      badge("not set up", "info"),
      " Browser streams start with an empty Chrome: no extensions, not logged in anywhere.",
    );
  }
  profileSetupButton.textContent = profile.exists ? "Open stream browser" : "Set up stream browser";
  profileSetupButton.disabled = profile.in_use;
  profileResetButton.hidden = !profile.exists;
  profileResetButton.disabled = profile.in_use;
}

async function loadAutostart() {
  const state = await api<{ supported: boolean; enabled: boolean }>("GET", "/api/autostart").catch(
    (e: Error) => {
      autostartStatus.textContent = e.message;
      return undefined;
    },
  );
  if (!state?.supported) return;
  appSection.hidden = false;
  autostartBox.checked = state.enabled;
}

appSection.append(
  el("h2", {}, "App"),
  el("label", { className: "row" }, autostartBox, "Start with Windows"),
  el(
    "p",
    { className: "hint" },
    "only-phil then starts in the tray when you log in to Windows: the page is up for your friends, " +
      "but nothing is streamed until you add a stream here.",
  ),
  autostartStatus,
);
autostartBox.addEventListener("change", async () => {
  const enabled = autostartBox.checked;
  autostartBox.disabled = true;
  try {
    await api("POST", "/api/autostart", { enabled });
    autostartStatus.textContent = enabled
      ? "On. only-phil starts with Windows (tray icon only)."
      : "Off. Start only-phil yourself when you want to host.";
  } catch (err) {
    autostartBox.checked = !enabled;
    autostartStatus.textContent = String((err as Error).message);
  }
  autostartBox.disabled = false;
});

async function loadAudioSupport() {
  const support = await api<AudioSupport>("GET", "/api/audio");
  monitorSupported = support.audio.monitor_supported;
  audioHint.textContent =
    support.windows && !support.audio.vb_cable
      ? "To mute streams for yourself only, install VB-CABLE (step 2 of \"Install on your PC\" in the documentation) and restart only-phil. " +
        "Until then you hear every streamed app normally, and the 🔈 buttons have no effect."
      : "";
  shownStreams = "";
  await loadStreams();
}

let shownStreams = "";

async function loadStreams() {
  const { streams, online, names: usedNames } = await api<{
    streams: Stream[];
    online: (string | null)[];
    names: string[];
  }>("GET", "/api/streams");
  // Earlier stream names, offered by every name field (A–Z).
  knownNames = [...usedNames].sort((a, b) => a.localeCompare(b, undefined, { sensitivity: "base" }));
  const count = online.length === 1 ? "1 friend" : `${online.length} friends`;
  onlineText.textContent = ` · ${count} online${online.length ? `: ${names(online)}` : ""}`;
  showViewerCounts(streams);
  // Don't throw away a name that is being typed.
  if (document.activeElement?.classList.contains("stream-name")) return;
  // Only re-render when the list changed, so sliders aren't reset mid-drag.
  const key = JSON.stringify([
    streams.map((s) => [s.id, s.title, s.audio, s.audio_choice, s.paused, s.quality]),
    audioSessions,
  ]);
  if (key === shownStreams) return;
  shownStreams = key;
  viewerCounts.clear();
  if (streams.length === 0) {
    streamsList.replaceChildren(el("p", { className: "hint" }, "Nothing is being streamed."));
    return;
  }
  streamsList.replaceChildren(...streams.map(streamRow));
  showViewerCounts(streams);
}

/** "Max, Anna, someone": guests (no account) are "someone"; a friend on two tabs counts once. */
function names(list: (string | null)[]): string {
  const named = [...new Set(list.filter((n): n is string => !!n))];
  const unnamed = list.filter((n) => !n).length;
  const rest = unnamed === 0 ? [] : [unnamed === 1 ? "someone" : `${unnamed} others`];
  return [...named, ...rest].join(", ");
}

/** Viewer counts change often: they don't re-render the rows. */
function showViewerCounts(streams: Stream[]) {
  for (const s of streams) {
    const count = viewerCounts.get(s.id);
    if (count) count.textContent = `👁 ${s.viewers} watching${s.viewers ? `: ${names(s.viewer_names)}` : ""}`;
  }
}

function streamRow(stream: Stream) {
  let monitor = { ...stream.monitor };
  const unsupported = "Needs VB-CABLE: you hear this app directly, at its own volume.";
  const mute = el("button", {
    title: monitorSupported ? "Mute for you only (your friends still hear it)" : unsupported,
    disabled: !monitorSupported,
  });
  const volume = el("input", {
    type: "range",
    min: "0",
    max: "1",
    step: "0.01",
    value: String(monitor.volume),
    title: monitorSupported ? "Your volume for this stream" : unsupported,
    disabled: !monitorSupported,
  });
  const showMute = () => (mute.textContent = monitor.muted ? "🔇" : "🔈");
  showMute();
  const save = () => api("POST", `/api/streams/${stream.id}/monitor`, monitor);
  mute.addEventListener("click", () => {
    monitor = { ...monitor, muted: !monitor.muted };
    showMute();
    save();
  });
  volume.addEventListener("change", () => {
    monitor = { ...monitor, volume: Number(volume.value) };
    save();
  });
  const remove = el("button", { className: "danger" }, "Stop");
  remove.addEventListener("click", async () => {
    await api("DELETE", `/api/streams/${stream.id}`);
    loadGame();
    await loadStreams();
  });
  const watching = el("small", {
    className: "hint viewers",
    title: "Friends who have this stream open (paused or closed tiles don't count)",
  });
  viewerCounts.set(stream.id, watching);
  const title = el("span", { className: "title" }, stream.title, watching);
  if (stream.audio) title.append(el("small", { className: "hint" }, stream.audio));
  if (stream.paused === "minimized") {
    title.append(
      el(
        "small",
        { className: "badge warning" },
        "Minimized: viewers see a pause screen. Cover the window instead of minimizing it.",
      ),
    );
  }
  return el(
    "div",
    { className: "stream-item" },
    el("div", { className: "stream-row" }, title, mute, volume, remove),
    namePicker(stream),
    soundPicker(stream),
    qualityPicker(stream),
  );
}

/** The stream's name on the viewers' tabs. Empty: the window title. */
/** The names given to streams before (A–Z), for the name fields. */
let knownNames: string[] = [];

/**
 * A text field with a dropdown (▾) of earlier stream names: click the arrow
 * or the field to see them all, type to filter, arrow keys + Enter or a click
 * to pick. Built by hand: the browser's own <datalist> shows no dropdown in
 * Firefox. `onPick` runs after a name was picked from the list.
 */
function nameCombo(input: HTMLInputElement, onPick: () => void): HTMLElement {
  input.autocomplete = "off";
  const list = el("ul", { className: "combo-list", hidden: true });
  const toggle = el("button", { type: "button", className: "combo-toggle", title: "Earlier names", tabIndex: -1 }, "▾");
  let items: HTMLLIElement[] = [];
  let active = -1;
  const highlight = (i: number) => {
    active = i;
    items.forEach((li, n) => li.classList.toggle("active", n === i));
    items[i]?.scrollIntoView({ block: "nearest" });
  };
  const pick = (name: string) => {
    input.value = name;
    close();
    onPick();
  };
  const open = (all: boolean) => {
    const text = input.value.trim().toLowerCase();
    const names = all || !text ? knownNames : knownNames.filter((n) => n.toLowerCase().includes(text));
    items = names.map((name) => {
      const li = el("li", {}, name);
      // mousedown, not click: runs before the field loses focus.
      li.addEventListener("mousedown", (e) => {
        e.preventDefault();
        pick(name);
      });
      return li;
    });
    list.replaceChildren(
      ...(items.length
        ? items
        : [el("li", { className: "combo-empty" }, knownNames.length ? "No earlier name matches." : "No earlier names yet.")]),
    );
    list.hidden = false;
    highlight(-1);
  };
  const close = () => {
    list.hidden = true;
    active = -1;
  };
  toggle.addEventListener("mousedown", (e) => {
    e.preventDefault();
    if (list.hidden) {
      input.focus();
      open(true);
    } else close();
  });
  input.addEventListener("focus", () => open(true));
  input.addEventListener("input", () => open(false));
  input.addEventListener("blur", close);
  input.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (list.hidden) open(true);
      const n = items.length;
      if (n) highlight(e.key === "ArrowDown" ? (active + 1) % n : (active - 1 + n) % n);
    } else if (e.key === "Enter" && !list.hidden && active >= 0) {
      e.preventDefault();
      e.stopImmediatePropagation();
      pick(items[active].textContent ?? "");
    } else if (e.key === "Escape" && !list.hidden) {
      e.stopPropagation();
      e.stopImmediatePropagation();
      close();
    }
  });
  return el("div", { className: "combo" }, input, toggle, list);
}

function namePicker(stream: Stream) {
  const input = el("input", {
    className: "stream-name",
    value: stream.name ?? "",
    placeholder: stream.source_title,
    maxLength: 60,
    title:
      "The name your friends see on this stream's tab (and in Wrapped). Pick an earlier name to keep it consistent. Leave empty to use the window title.",
  });
  const status = el("span", { className: "hint" });
  let saved = stream.name ?? "";
  const save = async () => {
    const name = input.value.trim();
    if (name === saved) return;
    status.textContent = "Saving…";
    try {
      await api("POST", `/api/streams/${stream.id}/name`, { name });
      saved = name;
      status.textContent = "";
      input.blur();
      await loadStreams();
    } catch (err) {
      status.textContent = String((err as Error).message);
    }
  };
  // Picking an earlier name from the list saves it right away.
  const combo = nameCombo(input, () => void save());
  input.addEventListener("change", save);
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") save();
    if (e.key === "Escape") {
      input.value = saved;
      input.blur();
    }
  });
  return el(
    "div",
    { className: "sound-from name" },
    el("span", { className: "hint" }, "Name"),
    combo,
    status,
  );
}

/** How a stream is sent: max resolution, frame rate, bitrate. Applies live. */
function qualityPicker(stream: Stream) {
  let quality = { ...stream.quality };
  const pick = (options: [string, string][], value: string, title: string) =>
    el(
      "select",
      { title },
      ...options.map(([v, label]) => el("option", { value: v, selected: v === value }, label)),
    );
  const resolution = pick(
    [
      ["720p", "720p"],
      ["1080p", "1080p"],
      ["1440p", "1440p"],
      ["source", "Window size"],
    ],
    quality.resolution,
    "Largest resolution friends get (never more than the window itself)",
  );
  const fps = pick(
    [
      ["30", "30 fps"],
      ["60", "60 fps"],
    ],
    String(quality.fps),
    "Frame rate. 60 fps is smoother for games but needs more upload and CPU/GPU.",
  );
  const bitrates = [2, 4, 6, 8, 10, 15, 20, 25];
  const current = quality.bitrate_kbps;
  if (current != null && !bitrates.includes(current / 1000)) bitrates.push(current / 1000);
  bitrates.sort((a, b) => a - b);
  const bitrate = pick(
    [["auto", "Auto bitrate"], ...bitrates.map((b): [string, string] => [String(b * 1000), `${b} Mbit/s`])],
    current == null ? "auto" : String(current),
    "Upload per friend for this stream at full quality. Auto: about 6 Mbit/s at 1080p 30 fps.",
  );
  const status = el("span", { className: "hint" });
  const save = async () => {
    quality = {
      resolution: resolution.value as StreamQuality["resolution"],
      fps: Number(fps.value),
      bitrate_kbps: bitrate.value === "auto" ? null : Number(bitrate.value),
    };
    status.textContent = "Applying…";
    try {
      await api("POST", `/api/streams/${stream.id}/quality`, quality);
      status.textContent = "";
    } catch (err) {
      status.textContent = String((err as Error).message);
    }
  };
  for (const s of [resolution, fps, bitrate]) s.addEventListener("change", save);
  return el(
    "div",
    { className: "sound-from quality" },
    el("span", { className: "hint" }, "Quality"),
    resolution,
    fps,
    bitrate,
    status,
  );
}

let settings: Settings | undefined;

async function loadSettings() {
  ({ settings } = await api<{ settings: Settings }>("GET", "/api/settings"));
  const st = settings;
  if (!st.password_set && !passwordStatus.textContent) {
    passwordStatus.textContent =
      "No viewer password yet: friends can't log in.";
  }

  // ---- Web access ----
  const mode = select("web_access", st.web_access, [
    ["tunnel", "Cloudflare Tunnel (recommended, works with DS-Lite)"],
    ["dyndns", "DynDNS + port forwarding"],
  ]);
  const tunnelFields = el(
    "div",
    {},
    field(
      "Tunnel token",
      secret("tunnel_token", st.tunnel_token_set, "eyJhIjoi…"),
      hint(
        "In ",
        cloudflareLink("Networking → Tunnels", CF.tunnels),
        ", open your tunnel's setup. Copy the long code after \"service install\". Its route's Service URL must be ",
        el("code", {}, `http://127.0.0.1:${st.viewer_port}`),
        ".",
      ),
    ),
  );
  const dyndnsFields = el(
    "div",
    {},
    field("Address", text("hostname", st.dyndns.hostname, "stream.example.com"), "What your friends type in the browser."),
    field(
      "Update URL",
      text("update_url", st.dyndns.update_url, "https://dyndns.example.com/update"),
      "From your DNS provider. {ip}, {ip6} and {hostname} are filled in automatically.",
    ),
    field("Username", text("username", st.dyndns.username)),
    field("Password", secret("dyndns_password", st.dyndns.password_set, "DynDNS password")),
    field("HTTPS port", el("input", { type: "number", name: "https_port", min: "1", max: "65535", value: String(st.https_port) })),
  );
  const showMode = () => {
    tunnelFields.hidden = mode.value !== "tunnel";
    dyndnsFields.hidden = mode.value !== "dyndns";
  };
  mode.addEventListener("change", showMode);
  showMode();
  webForm.replaceChildren(
    field("How friends reach the page", mode),
    tunnelFields,
    dyndnsFields,
    el("button", { className: "primary", type: "submit" }, "Save"),
  );
  webForm.onsubmit = (e) => {
    e.preventDefault();
    const data = new FormData(webForm);
    const update: Record<string, unknown> = {
      web_access: data.get("web_access"),
      dyndns: {
        hostname: data.get("hostname"),
        update_url: data.get("update_url"),
        username: data.get("username"),
        password: secretValue(webForm, "dyndns_password"),
      },
      https_port: Number(data.get("https_port")),
      tunnel_token: secretValue(webForm, "tunnel_token"),
    };
    const restart =
      data.get("web_access") !== st.web_access ||
      (data.get("web_access") === "dyndns" &&
        (data.get("hostname") !== st.dyndns.hostname || Number(data.get("https_port")) !== st.https_port));
    saveSettings(
      update,
      webSaved,
      restart && data.get("web_access") === "dyndns"
        ? "Saved. Restart only-phil to start the HTTPS page with the new address."
        : "Saved.",
    );
  };

  // ---- Streaming ----
  const transport = select("transport", st.transport, [
    ["direct", "Direct from this PC (free)"],
    ["cloudflare", "Through Cloudflare (upload once, counts toward the limit)"],
  ]);
  const relay = el("input", { type: "checkbox", name: "relay_ipv4", checked: st.relay_ipv4 });
  const relayField = field(
    "Relay IPv4-only friends",
    relay,
    "If a friend's direct connection fails (e.g. their internet has IPv4 only), relay them through Cloudflare.",
  );
  const showTransport = () => (relayField.hidden = transport.value !== "direct");
  transport.addEventListener("change", showTransport);
  showTransport();
  streamingForm.replaceChildren(
    field("Streams go", transport),
    relayField,
    field(
      "UDP port",
      el("input", { type: "number", name: "udp_port", min: "1", max: "65535", value: String(st.udp_port) }),
      "For direct streams. Takes effect after a restart.",
    ),
    el("button", { className: "primary", type: "submit" }, "Save"),
  );
  streamingForm.onsubmit = (e) => {
    e.preventDefault();
    const data = new FormData(streamingForm);
    saveSettings(
      {
        transport: data.get("transport"),
        relay_ipv4: data.get("relay_ipv4") === "on",
        udp_port: Number(data.get("udp_port")),
      },
      streamingSaved,
      Number(data.get("udp_port")) !== st.udp_port
        ? "Saved. Restart only-phil to use the new UDP port."
        : "Saved. Applies to friends who open the page from now on.",
    );
  };

  // ---- Cloudflare ----
  const cf = st.cloudflare;
  cloudflareForm.replaceChildren(
    el(
      "p",
      { className: "hint" },
      "Needed for \"Through Cloudflare\" and for relaying IPv4-only friends. ",
      el("a", { href: `${DOCS}options/relay`, target: "_blank", rel: "noopener" }, "Where to find these values"),
      " · ",
      cloudflareLink("Open your Cloudflare account overview"),
    ),
    field(
      "Account ID",
      text("account_id", cf.account_id),
      el(
        "span",
        {},
        "Open the ",
        cloudflareLink("Cloudflare dashboard"),
        ": the Account ID is the 32-character code in the address bar right after dash.cloudflare.com/. It's also in the API box on your domain's Overview page.",
      ),
    ),
    field(
      "Realtime SFU app ID",
      text("sfu_app_id", cf.sfu_app_id),
      hint("In ", cloudflareLink("Realtime → Serverless SFU", CF.sfu), ", create an app and copy its App ID."),
    ),
    field(
      "Realtime SFU app secret",
      secret("sfu_app_secret", cf.sfu_app_secret_set, "App secret"),
      "Shown only once, when you create the app. Lost it? Create a new app.",
    ),
    field(
      "TURN key ID",
      text("turn_key_id", cf.turn_key_id),
      hint(
        "Optional, helps friends behind strict firewalls. In ",
        cloudflareLink("Realtime → TURN Server", CF.turn),
        ", create a key and copy its ID.",
      ),
    ),
    field(
      "TURN key secret",
      secret("turn_api_token", cf.turn_api_token_set, "Starts with k1…"),
      "Shown only once, when you create the key.",
    ),
    field(
      "Analytics API token",
      secret("analytics_token", cf.analytics_token_set, "API token"),
      hint(
        "In ",
        cloudflareLink("My Profile → API Tokens", CF.apiTokens),
        ": Create Token → Create Custom Token, permission Account → Account Analytics → Read, your account under Account Resources. Without it, nothing is relayed (the limit can't be checked).",
      ),
    ),
    field(
      "Monthly limit (GB)",
      el("input", { type: "number", name: "monthly_limit_gb", min: "0", step: "1", value: String(cf.monthly_limit_gb) }),
      "Cloudflare's first 1,000 GB per month are free. Relaying stops when this is reached.",
    ),
    field(
      "Billing period starts on day",
      el("input", { type: "number", name: "billing_cycle_day", min: "1", max: "28", value: String(cf.billing_cycle_day) }),
    ),
    el("button", { className: "primary", type: "submit" }, "Save"),
  );
  cloudflareForm.onsubmit = (e) => {
    e.preventDefault();
    const data = new FormData(cloudflareForm);
    saveSettings(
      {
        cloudflare: {
          account_id: data.get("account_id"),
          sfu_app_id: data.get("sfu_app_id"),
          sfu_app_secret: secretValue(cloudflareForm, "sfu_app_secret"),
          turn_key_id: data.get("turn_key_id"),
          turn_api_token: secretValue(cloudflareForm, "turn_api_token"),
          analytics_token: secretValue(cloudflareForm, "analytics_token"),
          monthly_limit_gb: Number(data.get("monthly_limit_gb")),
          billing_cycle_day: Number(data.get("billing_cycle_day")),
        },
      },
      cloudflareSaved,
      "Saved.",
    ).then(() => api("POST", "/api/cloudflare/check-usage").then(loadNetwork, () => {}));
  };
}

const TUNNEL_LABEL: Record<TunnelStatus["state"], [string, "ok" | "warn" | "error" | "info"]> = {
  off: ["off", "info"],
  downloading: ["downloading", "warn"],
  connecting: ["connecting", "warn"],
  connected: ["connected", "ok"],
  error: ["error", "error"],
};
const USAGE_LABEL: Record<UsageStatus["state"], [string, "ok" | "warn" | "error" | "info"]> = {
  unknown: ["not checked", "info"],
  not_configured: ["not set up", "warn"],
  ok: ["within limit", "ok"],
  over_limit: ["limit reached", "error"],
  error: ["can't check", "error"],
};

async function loadNetwork() {
  if (!settings) return;
  const net = await api<Network>("GET", "/api/network").catch(() => undefined);
  if (!net) return;

  if (settings.web_access === "tunnel") {
    const [label, kind] = TUNNEL_LABEL[net.tunnel.state];
    const update = el("button", { type: "button", title: "cloudflared doesn't update itself on Windows" }, "Update cloudflared");
    update.addEventListener("click", () => api("POST", "/api/tunnel/reinstall").then(loadNetwork));
    const log = el("pre", { className: "log" }, net.tunnel.log.join("\n") || "(no output yet)");
    webStatus.replaceChildren(
      el(
        "div",
        { className: "card" },
        el("div", { className: "row" }, el("strong", {}, "Tunnel"), badge(label, kind), el("span", { className: "hint" }, net.tunnel.message)),
        ...(net.tunnel.origin_problem
          ? [
              el(
                "div",
                { className: "notice" },
                net.tunnel.origin_problem.message,
                " ",
                cloudflareLink("Open Networking → Tunnels", CF.tunnels),
              ),
            ]
          : []),
        el("div", { className: "hint" }, net.tunnel.cloudflared_version ?? "cloudflared not downloaded yet"),
        el("details", {}, el("summary", {}, "cloudflared log"), log),
        el("div", { className: "row" }, update),
      ),
    );
  } else {
    const last = net.dyndns.last;
    const test = el("button", { type: "button" }, "Test");
    test.addEventListener("click", async () => {
      test.disabled = true;
      await api("POST", "/api/dyndns/test").catch((e) => (webSaved.textContent = String(e.message)));
      test.disabled = false;
      loadNetwork();
    });
    webStatus.replaceChildren(
      el(
        "div",
        { className: "card" },
        el(
          "div",
          { className: "row" },
          el("strong", {}, "DynDNS"),
          last ? badge(last.ok ? "ok" : "failed", last.ok ? "ok" : "error") : badge("not sent yet", "info"),
          el("span", { className: "hint" }, last ? `${last.message} (${ago(last.at)})` : ""),
        ),
        last
          ? el(
              "div",
              { className: "hint" },
              `Provider said: ${last.response || "—"} · IPv4 ${last.ipv4 ?? "unknown"} · IPv6 ${last.ipv6 ?? "none"}`,
            )
          : el("span"),
        el("div", { className: "row" }, test),
      ),
    );
  }

  const u = net.usage;
  const [label, kind] = USAGE_LABEL[u.state];
  const percent = u.used_bytes !== null && u.limit_bytes > 0 ? Math.min(100, (u.used_bytes / u.limit_bytes) * 100) : 0;
  const meterFill = el("div", { className: `meter-fill ${kind}` });
  meterFill.style.width = `${percent}%`;
  const check = el("button", { type: "button" }, "Check now");
  check.addEventListener("click", async () => {
    check.disabled = true;
    await api("POST", "/api/cloudflare/check-usage").catch(() => {});
    check.disabled = false;
    loadNetwork();
  });
  usageCard.replaceChildren(
    el("div", { className: "row" }, el("strong", {}, "Traffic this month"), badge(label, kind)),
    el("div", { className: "meter" }, meterFill),
    el(
      "div",
      { className: "hint" },
      u.used_bytes == null
        ? `Limit ${gb(u.limit_bytes)} GB · period since ${u.period_start || "?"} · usage not read yet`
        : `${gb(u.used_bytes)} GB of ${gb(u.limit_bytes)} GB since ${u.period_start || "?"} · checked ${ago(u.checked_at)}`,
    ),
    el("div", { className: "hint" }, u.message),
    el(
      "div",
      { className: "hint" },
      "Cloudflare reports usage with a few minutes' delay, so a little more than the limit can be used before relaying stops.",
    ),
    el(
      "div",
      { className: "row" },
      check,
      el("span", { className: "hint" }, `Relay: ${net.relay.message} (${net.relay.viewers} friend(s) relayed)`),
    ),
  );
}

async function runTest() {
  testButton.disabled = true;
  try {
    const { checks } = await api<{ checks: Check[] }>("GET", "/api/connection-test");
    testResults.replaceChildren(
      ...checks.map((c) =>
        el(
          "div",
          { className: "check" },
          badge({ ok: "OK", warn: "Check", error: "Problem", info: "Info" }[c.level], c.level),
          el("div", {}, el("strong", {}, c.title), el("div", { className: "hint" }, c.detail)),
        ),
      ),
    );
  } catch (err) {
    testResults.replaceChildren(el("p", { className: "error" }, String((err as Error).message)));
  } finally {
    testButton.disabled = false;
  }
}

profileSection.append(
  el("h2", {}, "Stream browser"),
  el(
    "p",
    { className: "hint" },
    "Browser streams start from a copy of this Chrome profile. Set it up once: install extensions " +
      "and log in to your sites, then close the window. Your normal browser is not affected.",
  ),
  profileStatus,
  el("div", { className: "row" }, profileSetupButton, profileResetButton),
  profileError,
  el("h3", {}, "Proxy"),
  el(
    "p",
    { className: "hint" },
    "Instead of a proxy extension. Choose per Chrome window whether it uses the proxy (when you add the stream).",
  ),
  proxyForm,
);
render();
loadWrapped();
loadNotify();
loadHosting();
loadStatus();
loadStreamProfile();
loadAutostart();
loadSources();
loadAudioSupport();
loadAudioSessions();
loadSettings().then(loadNetwork);
setInterval(loadStreams, 5000);
loadGame();
setInterval(loadGame, 5000);
calendar.load();
setInterval(() => {
  if (!document.hidden) calendar.load();
}, 30_000);
setInterval(loadNetwork, 3000);

// ---------- Wrapped ----------

/** "Notify friends when I go live", and how many would get it. */
async function loadNotify() {
  const { settings } = await api<{ settings: Settings }>("GET", "/api/settings");
  const status = el("small", { className: "hint" });
  const box = el("input", { type: "checkbox", checked: settings.notify_live });
  const showDevices = async () => {
    const { devices } = await api<{ devices: number }>("GET", "/api/notifications");
    status.textContent = `${devices === 1 ? "1 device gets" : `${devices} devices get`} notifications. Sent two minutes after your first stream starts, once per evening.`;
  };
  box.addEventListener("change", async () => {
    box.disabled = true;
    try {
      await api("POST", "/api/settings", { notify_live: box.checked });
      await showDevices();
    } catch (err) {
      box.checked = !box.checked;
      status.textContent = (err as Error).message;
    } finally {
      box.disabled = false;
    }
  });
  notifyLine.replaceChildren(el("label", { className: "row" }, box, "Notify friends when I go live"), status);
  await showDevices().catch((e: Error) => (status.textContent = e.message));
}

/** The yearly look back: what is collected, the friends' button, the data. */
async function loadWrapped() {
  const [{ settings: st }, data] = await Promise.all([
    api<{ settings: Settings }>("GET", "/api/settings"),
    api<{ years: { year: number; lines: number; bytes: number }[]; folder: string }>("GET", "/api/wrapped"),
  ]).catch((e: Error) => {
    wrappedSection.replaceChildren(el("h2", {}, "Wrapped"), el("p", { className: "error" }, e.message));
    throw e;
  });
  const status = el("p", { className: "hint" });
  const toggle = (key: "wrapped_collect" | "wrapped_button", label: string) => {
    const box = el("input", { type: "checkbox", checked: st[key] });
    box.addEventListener("change", async () => {
      box.disabled = true;
      try {
        await api("POST", "/api/settings", { [key]: box.checked });
        status.textContent = "Saved.";
      } catch (err) {
        box.checked = !box.checked;
        status.textContent = String((err as Error).message);
      } finally {
        box.disabled = false;
      }
    });
    return el("label", { className: "row" }, box, label);
  };
  const base = `http://127.0.0.1:${st.viewer_port}/wrapped`;
  const link = (href: string, text: string) => el("a", { href, target: "_blank", rel: "noopener" }, text);
  const years = data.years.map(({ year, lines, bytes }) => {
    const remove = el("button", { className: "danger", title: `Delete everything collected in ${year}` }, "Delete");
    remove.addEventListener("click", async () => {
      if (!confirm(`Delete all Wrapped stats of ${year}? This can't be undone.`)) return;
      await api("DELETE", `/api/wrapped/${year}`).catch((e: Error) => (status.textContent = e.message));
      loadWrapped();
    });
    return el(
      "div",
      { className: "row wrapped-year" },
      el("span", {}, `${year}`),
      el("small", { className: "hint" }, `${Math.max(1, Math.round(bytes / 1024))} KB · ${lines.toLocaleString("en-US")} lines`),
      link(`${base}?year=${year}`, "Open"),
      remove,
    );
  });
  wrappedSection.replaceChildren(
    el("h2", {}, "Wrapped"),
    el(
      "p",
      { className: "hint" },
      "A look back at the year: hours streamed, top streams, peak night, your most loyal friends. " +
        "It stays in only-phil's data (this PC, or D1 in hosted mode); friends see it on the viewer page at /wrapped.",
    ),
    toggle("wrapped_collect", "Collect stats on this PC (one small line per minute while streaming)"),
    toggle("wrapped_button", "Show friends a Wrapped button on the viewer page"),
    el(
      "p",
      { className: "row" },
      link(base, "Open Wrapped"),
      el("span", { className: "hint" }, " · "),
      link(`${base}?sample=1`, "Preview with made-up data"),
    ),
    ...(years.length ? years : [el("p", { className: "hint" }, "Nothing collected yet.")]),
    el("p", { className: "hint" }, `Stored in ${data.folder}`),
    status,
  );
}

// ---------- Hosting ----------

type Hosting = {
  enabled: boolean;
  account_id: string;
  database_id: string;
  hostname: string;
  token_set: boolean;
  worker_version: string;
  version: string;
  sync: { last_ok: number | null; last_error: string | null; pending: number } | null;
  local_file: string;
};

/** Optional hosted mode: data in Cloudflare D1, a Worker serves the site while the PC is off. */
async function loadHosting(keepLog: Element[] = []) {
  let h: Hosting;
  try {
    h = await api<Hosting>("GET", "/api/hosting");
  } catch (e) {
    hostingSection.replaceChildren(el("h2", {}, "Hosting"), el("p", { className: "error" }, (e as Error).message));
    return;
  }
  const log = el("ul", { className: "hint" }, ...keepLog);
  const error = el("p", { className: "error" });
  const run = async (button: HTMLButtonElement, path: string, body: unknown = {}) => {
    button.disabled = true;
    error.textContent = "";
    log.replaceChildren(el("li", {}, "Working… (this can take a minute)"));
    let lines: Element[] = [];
    try {
      const r = await api<{ log: string[] }>("POST", path, body);
      lines = r.log.map((line) => el("li", {}, line));
    } catch (e) {
      log.replaceChildren();
      error.textContent = (e as Error).message;
      button.disabled = false;
      return;
    }
    loadStatus().catch(() => undefined);
    loadWrapped().catch(() => undefined);
    calendar.load();
    await loadHosting(lines);
  };
  const intro = el(
    "p",
    { className: "hint" },
    "Optional: keeps the site up while this PC is off. only-phil then keeps its data in Cloudflare D1 (free plan) " +
      "and puts a small Worker on your site's address: while the PC is off, friends can still log in, create accounts, " +
      "gift points and see their points, predictions and Wrapped. Streams always need this PC.",
  );
  if (h.enabled) {
    const s = h.sync;
    const state = !s
      ? badge("starting", "info")
      : s.last_error
        ? badge(`can't reach D1: ${s.last_error}`, "warn")
        : badge("in sync", "ok");
    const redeploy = el("button", {}, "Update the site Worker");
    redeploy.addEventListener("click", () => run(redeploy, "/api/hosting/deploy"));
    const back = el("button", { className: "danger" }, "Back to local");
    back.addEventListener("click", () => {
      if (
        confirm(
          'Copy everything from D1 to this PC and keep the data here again? While the PC is off, the site then only shows the "PC is off" page.',
        )
      ) {
        run(back, "/api/hosting/local");
      }
    });
    hostingSection.replaceChildren(
      el("h2", {}, "Hosting"),
      intro,
      el("p", { className: "row" }, badge("on", "ok"), el("span", {}, ` ${h.hostname} · data in Cloudflare D1 · `), state),
      el(
        "p",
        { className: "hint" },
        `Site Worker from only-phil ${h.worker_version || "?"}` +
          (h.worker_version !== h.version ? ` (this is ${h.version}: it updates on the next start, or now)` : "") +
          (s?.last_ok ? ` · last contact with D1 ${ago(s.last_ok)}` : "") +
          (s?.pending ? ` · ${s.pending} changes waiting to be sent` : ""),
      ),
      el("div", { className: "row" }, redeploy, back),
      error,
      log,
    );
    return;
  }
  const form = el("form");
  const host = text("hostname", h.hostname, "stream.example.com");
  const account = text("account_id", h.account_id, "Account ID");
  const token = secret("api_token", h.token_set, "API token");
  const setup = el("button", { className: "primary", type: "submit" }, "Set up hosting");
  form.replaceChildren(
    field("Site address", host, "The address friends open (your Tunnel's public hostname)."),
    field("Account ID", account, hint("In the ", cloudflareLink("Cloudflare dashboard"), ", under Account details.")),
    field(
      "API token",
      token,
      hint(
        "Create one under ",
        cloudflareLink("My Profile → API Tokens", CF.apiTokens),
        " with: Account · D1 · Edit, Account · Workers Scripts · Edit, Zone · Workers Routes · Edit, Zone · Zone · Read (your domain).",
      ),
    ),
    el("div", { className: "row" }, setup),
  );
  form.addEventListener("submit", (e) => {
    e.preventDefault();
    run(setup, "/api/hosting/setup", {
      hostname: host.value,
      account_id: account.value,
      api_token: secretValue(form, "api_token") ?? "",
    });
  });
  hostingSection.replaceChildren(
    el("h2", {}, "Hosting"),
    intro,
    el(
      "p",
      { className: "hint" },
      `Now: everything is on this PC (${h.local_file}). Setting up copies it to D1, uploads the Worker and points ` +
        'your site\'s address at it (a "PC is off" Worker there is replaced). You can go back any time.',
    ),
    form,
    error,
    log,
  );
}
