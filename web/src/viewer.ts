import {
  createDockview,
  themeAbyss,
  type DockviewApi,
  type DockviewGroupPanel,
  type GroupPanelPartInitParameters,
  type IContentRenderer,
  type IGroupHeaderProps,
  type IHeaderActionsRenderer,
  type IWatermarkRenderer,
} from "dockview-core";
import "./generated/dockview.css";
import { FriendCalendar } from "./calendar";
import { helpButton } from "./docs";
import { Notifications } from "./notifications";
import { RankingMenu } from "./ranking";
import { GameUi, placeMenu, type AccountView, type PredictionView } from "./game";
import { showLogin as loginForm, showPasswordLink } from "./login";
import { Stats } from "./stats";
import "./style.css";

type Layer = "hi" | "lo";
/** `fps`: the frame rate Phil set for the stream. */
type StreamInfo = { id: number; title: string; fps?: number };
type TrackMapping = { mid: string; stream: number; kind: "audio" | "video" };
type ServerMsg =
  | { type: "streams"; streams: StreamInfo[] }
  | { type: "transport"; kind: "direct" | "relay"; ice_servers: RTCIceServer[] }
  | { type: "offer"; sdp: string; tracks?: TrackMapping[] }
  | { type: "closed"; reason: string }
  | { type: "error"; code: string; message: string }
  | { type: "stream_state"; stream: number; paused: string | null }
  | { type: "account"; account: AccountView | null }
  | { type: "predictions"; predictions: PredictionView[] }
  | { type: "notice"; text: string }
  | { type: "keepalive" };

/** Set (for this tab) once the direct connection failed. */
const DIRECT_FAILED_KEY = "only-phil.directFailed";

/** What viewers see while a stream can't show new pictures. */
const PAUSE_TEXT: Record<string, string> = {
  minimized: "Paused: Phil minimized this window",
};

const LAYOUT_KEY = "only-phil.layout";
const CLOSED_KEY = "only-phil.closed";
const AUDIO_KEY = "only-phil.audio";
const QUALITY_KEY = "only-phil.quality";
/** Overlays (bars, tab headers, tile controls) hide after this long without input. */
const IDLE_MS = 2500;
/** Panels narrower than this get the small version of a stream. */
const LO_WIDTH = 640;
/** A direct connection that isn't up after this long counts as failed. */
const DIRECT_TIMEOUT_MS = 10_000;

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

const panelId = (stream: number) => `s${stream}`;

// ---------- Login ----------

async function main() {
  if (location.pathname === "/password") {
    showPasswordLink(app);
    return;
  }
  const res = await fetch("/api/session");
  const { authenticated, wrapped_button, offline } = await res.json();
  if (authenticated && offline) {
    new OfflineView(!!wrapped_button).start();
  } else if (authenticated) {
    new Viewer(!!wrapped_button).start();
  } else {
    showLogin(offline ? "Phil's PC is off – no stream right now. You can still log in to your account." : "");
  }
}

// ---------- While Phil's PC is off (hosted mode) ----------

/** No streams: the account, gifts, read-only predictions and Wrapped, until
 * the PC is back (then the page reloads into the normal viewer). */
class OfflineView {
  game = new GameUi(true);
  private ranking = new RankingMenu();
  private bell = new Notifications();
  private calendar = new FriendCalendar();
  private timer?: number;

  constructor(private wrappedButton = false) {}

  /** Ends the polling: the page is replaced (login form or reload). */
  private stop() {
    window.clearInterval(this.timer);
    this.timer = undefined;
  }

  start() {
    const wrapped = this.wrappedButton
      ? [el("a", { className: "button", href: "/wrapped", target: "_blank", title: "Phil's year in numbers" }, "Wrapped")]
      : [];
    const toolbar = el(
      "div",
      { className: "toolbar" },
      el("img", { className: "brand", src: "/wordmark.svg", alt: "OnlyPhil" }),
      this.game.menu,
      ...wrapped,
      this.ranking.menu,
      this.bell.menu,
      helpButton(),
    );
    this.game.onAccount = (name) => {
      this.ranking.setAccount(name);
      this.bell.setAccount(name);
      this.calendar.setAccount(name);
    };
    const message = el(
      "div",
      { className: "offline-message" },
      el("h2", {}, "Phil's PC is off – no stream right now."),
      el("p", { className: "hint" }, "Your account, gifts and Wrapped still work. This page switches to the stream when Phil is back."),
      this.calendar.element,
    );
    app.replaceChildren(el("div", { className: "viewer offline" }, toolbar, message, this.game.overlay, this.game.toasts));
    this.calendar.tick();
    this.refresh();
    this.timer = window.setInterval(() => this.refresh(), 30_000);
  }

  async refresh() {
    const session = await fetch("/api/session")
      .then((r) => r.json())
      .catch(() => undefined);
    if (this.timer === undefined) return;
    if (session && !session.offline) {
      this.stop();
      location.reload();
      return;
    }
    if (session && !session.authenticated) {
      this.stop();
      showLogin();
      return;
    }
    const account = await fetch("/api/account")
      .then((r) => r.json())
      .catch(() => undefined);
    if (account) this.game.setAccount(account.account);
    if (account?.account) {
      const views = await fetch("/api/predictions")
        .then((r) => r.json())
        .catch(() => undefined);
      if (views?.predictions) this.game.setPredictions(views.predictions);
    }
  }
}

/** `notice`: why the viewer has to log in (again), e.g. a new password. */
function showLogin(notice = "") {
  loginForm(app, () => main(), notice);
}

// ---------- Per-stream audio settings, remembered by stream title ----------

type AudioPref = { volume: number; muted: boolean };

function loadAudio(title: string): AudioPref {
  const all = JSON.parse(localStorage.getItem(AUDIO_KEY) ?? "{}");
  return all[title] ?? { volume: 1, muted: false };
}

function saveAudio(title: string, pref: AudioPref) {
  const all = JSON.parse(localStorage.getItem(AUDIO_KEY) ?? "{}");
  all[title] = pref;
  localStorage.setItem(AUDIO_KEY, JSON.stringify(all));
}

// ---------- Per-stream quality choice, remembered by stream title ----------

/** "auto": full quality in big tiles, the small version in small ones. */
type QualityChoice = "auto" | Layer;

function loadQuality(title: string): QualityChoice {
  const all = JSON.parse(localStorage.getItem(QUALITY_KEY) ?? "{}");
  const choice = all[title];
  return choice === "hi" || choice === "lo" ? choice : "auto";
}

function saveQuality(title: string, choice: QualityChoice) {
  const all = JSON.parse(localStorage.getItem(QUALITY_KEY) ?? "{}");
  if (choice === "auto") delete all[title];
  else all[title] = choice;
  localStorage.setItem(QUALITY_KEY, JSON.stringify(all));
}

// ---------- Viewer ----------

class Viewer {
  /** `wrappedButton`: Phil shows friends the yearly Wrapped. */
  constructor(private wrappedButton = false) {}

  api!: DockviewApi;
  ws?: WebSocket;
  pc?: RTCPeerConnection;
  mode: "direct" | "relay" = "direct";
  /** Relay: which stream each m-line carries. */
  trackMap = new Map<string, TrackMapping>();
  /** Why the server closed the connection (shown on the login screen). */
  closeReason = "";
  directWatch?: number;
  directFailedSent = false;
  errorBanner?: HTMLDivElement;
  streams = new Map<number, StreamInfo>();
  media = new Map<number, MediaStream>();
  panels = new Map<number, StreamPanel>();
  /** Why a stream is paused (e.g. "minimized"), from the server. */
  paused = new Map<number, string>();
  /** The layer last requested from the server, per stream. */
  layers = new Map<number, Layer>();
  /** Last known tile width, for the automatic quality choice. */
  panelWidths = new Map<number, number>();
  /** Streams this viewer paused: unsubscribed, the tile keeps its last picture. */
  userPaused = new Set<number>();
  root!: HTMLDivElement;
  idleTimer?: number;
  closed = new Set<number>(JSON.parse(localStorage.getItem(CLOSED_KEY) ?? "[]"));
  restored = false;
  removingProgrammatically = false;
  signaling: Promise<void> = Promise.resolve();
  sizeTimers = new Map<number, number>();
  streamsMenu = el("div");
  /** The "no panel open" messages dockview currently shows. */
  watermarks = new Set<HTMLElement>();
  soundBanner?: HTMLButtonElement;
  /** Received track (MediaStreamTrack.id) → stream, for the Stats panel. */
  trackStreams = new Map<string, number>();
  stats?: Stats;
  /** Account, points and predictions. */
  game = new GameUi();
  /** Turning notifications on and off. */
  ranking = new RankingMenu();
  bell = new Notifications();
  /** In the empty dock, or beside the streams when opened from the bar. */
  calendar = new FriendCalendar();
  calendarPanel = el("aside", { className: "calendar-panel", hidden: true });
  calendarButton = el("button", { title: "What Phil streams this week and next week" }, "Calendar");

  start() {
    const dock = el("div", { className: "dock" });
    const presets = (["grid", "focus", "pip"] as const).map((kind) => {
      const button = el("button", {}, { grid: "Grid", focus: "Focus", pip: "PiP" }[kind]);
      button.title = {
        grid: "All streams side by side",
        focus: "One big stream, the others small",
        pip: "One stream full size, another floating on top",
      }[kind];
      button.addEventListener("click", () => this.applyPreset(kind));
      return button;
    });
    const fullscreen = el("button", { title: "Fullscreen" }, "⛶");
    const stats = this.createStats();
    const statsButton = el("button", { title: "Stats: why does it lag? (D)" }, "Stats");
    statsButton.addEventListener("click", () => stats.toggle());
    document.addEventListener("keydown", (e) => {
      const target = e.target as HTMLElement | null;
      const typing = target?.closest("input, textarea, select, [contenteditable]");
      if (e.key.toLowerCase() === "d" && !typing && !e.ctrlKey && !e.metaKey && !e.altKey) stats.toggle();
    });
    fullscreen.addEventListener("click", () => {
      if (document.fullscreenElement) document.exitFullscreen();
      else document.documentElement.requestFullscreen();
    });
    // Bars and tile controls float over the video and hide when the mouse rests.
    const wrapped = this.wrappedButton
      ? [el("a", { className: "button", href: "/wrapped", target: "_blank", title: "Phil's year in numbers" }, "Wrapped")]
      : [];
    this.calendarButton.addEventListener("click", () => this.openCalendar(!!this.calendarPanel.hidden));
    const closeCalendar = el("button", { title: "Close the calendar" }, "✕");
    closeCalendar.addEventListener("click", () => {
      this.openCalendar(false);
      this.calendarButton.focus();
    });
    this.calendarPanel.setAttribute("aria-label", "Calendar");
    this.calendarPanel.append(el("div", { className: "row" }, el("h2", {}, "Calendar"), closeCalendar));
    const toolbar = el(
      "div",
      { className: "toolbar overlay" },
      el("img", { className: "brand", src: "/wordmark.svg", alt: "OnlyPhil" }),
      ...presets,
      el(
        "details",
        { className: "menu" },
        el("summary", {}, "Streams ▾"),
        el("div", { className: "menu-body" }, this.streamsMenu),
      ),
      this.calendarButton,
      this.game.menu,
      statsButton,
      ...wrapped,
      this.ranking.menu,
      this.bell.menu,
      helpButton(),
      fullscreen,
    );
    this.game.onAccount = (name) => {
      this.ranking.setAccount(name);
      this.bell.setAccount(name);
      this.calendar.setAccount(name);
    };
    this.root = el(
      "div",
      { className: "viewer" },
      dock,
      this.calendarPanel,
      toolbar,
      stats.element,
      this.game.overlay,
      this.game.toasts,
    );
    app.replaceChildren(this.root);
    this.setupAutoHide();

    this.api = createDockview(dock, {
      theme: themeAbyss,
      createComponent: () => new StreamPanel(this),
      createRightHeaderActionComponent: () => new HeaderActions(),
      createWatermarkComponent: () => new Watermark(this),
    });
    this.api.onDidRemovePanel((panel) => {
      const stream = Number(panel.params?.stream);
      if (!this.removingProgrammatically && this.streams.has(stream)) {
        this.closed.add(stream);
        this.saveClosed();
      }
      this.afterPanelsChanged();
    });
    this.api.onDidAddPanel(() => this.afterPanelsChanged());
    this.api.onDidLayoutChange(() => {
      if (this.restored) localStorage.setItem(LAYOUT_KEY, JSON.stringify(this.api.toJSON()));
    });

    this.connect();
    (window as unknown as { onlyPhil: Viewer }).onlyPhil = this;
  }

  /** The Stats panel, reading this viewer's connection and tiles. */
  createStats(): Stats {
    this.stats = new Stats({
      pc: () => this.pc,
      mode: () => this.mode,
      streamOfTrack: (id) => this.trackStreams.get(id),
      streamTitle: (s) => this.streams.get(s)?.title ?? `Stream ${s}`,
      nominalFps: (s) => this.streams.get(s)?.fps,
      openStreams: () => this.openStreams(),
      userPaused: (s) => this.userPaused.has(s),
      sourcePaused: (s) => this.paused.get(s),
      video: (s) => this.panels.get(s)?.videoElement,
      layer: (s) => this.layers.get(s),
    });
    return this.stats;
  }

  /** Shows the overlays on any input; hides them (and the cursor) after IDLE_MS. */
  setupAutoHide() {
    const wake = () => {
      this.root.classList.remove("idle");
      clearTimeout(this.idleTimer);
      this.idleTimer = window.setTimeout(tryHide, IDLE_MS);
    };
    const tryHide = () => {
      if (this.keepOverlays()) {
        this.idleTimer = window.setTimeout(tryHide, IDLE_MS);
      } else {
        this.root.classList.add("idle");
      }
    };
    for (const type of ["pointermove", "pointerdown", "touchstart", "keydown", "wheel", "focusin"]) {
      document.addEventListener(type, wake, { passive: true, capture: true });
    }
    wake();
  }

  /** Overlays stay while a menu is open, a dropdown is focused or the pointer is on a control. */
  keepOverlays(): boolean {
    if (this.root.querySelector("details[open]") || document.querySelector(".dialog")) return true;
    const active = document.activeElement;
    if (active instanceof HTMLSelectElement && this.root.contains(active)) return true;
    return !!this.root.querySelector(
      ".toolbar:hover, .dv-tabs-and-actions-container:hover, .stream .controls:hover, .stream .resume:hover",
    );
  }

  connect() {
    const proto = location.protocol === "https:" ? "wss" : "ws";
    // After a failed direct connection, reconnects go to the relay right away.
    const relay = sessionStorage.getItem(DIRECT_FAILED_KEY) === "1" ? "?relay=1" : "";
    const ws = new WebSocket(`${proto}://${location.host}/api/ws${relay}`);
    this.ws = ws;

    ws.onmessage = (event) => {
      const msg: ServerMsg = JSON.parse(event.data);
      switch (msg.type) {
        case "streams":
          this.onStreams(msg.streams);
          break;
        case "transport":
          this.newPeer(msg.kind, msg.ice_servers);
          break;
        case "offer": {
          const pc = this.pc ?? this.newPeer("direct", []);
          for (const t of msg.tracks ?? []) this.trackMap.set(t.mid, t);
          // Handle offers strictly one after another.
          this.signaling = this.signaling.then(() => this.onOffer(pc, msg.sdp)).catch(console.error);
          break;
        }
        case "error":
          this.showError(msg.message);
          break;
        case "closed":
          this.closeReason = msg.reason;
          ws.close();
          break;
        case "stream_state":
          if (msg.paused) this.paused.set(msg.stream, msg.paused);
          else this.paused.delete(msg.stream);
          this.panels.get(msg.stream)?.showPaused(msg.paused);
          break;
        case "account":
          this.game.setAccount(msg.account);
          break;
        case "predictions":
          this.game.setPredictions(msg.predictions);
          break;
        case "notice":
          this.game.notice(msg.text);
          break;
      }
    };
    ws.onclose = async () => {
      this.closePeer();
      if (this.ws !== ws) return;
      this.media.clear();
      // The server re-sends the states of paused streams on reconnect.
      this.paused.clear();
      for (const panel of this.panels.values()) panel.showPaused(null);
      const res = await fetch("/api/session").catch(() => undefined);
      const body = await res?.json().catch(() => undefined);
      if (body && !body.authenticated) {
        showLogin(this.closeReason);
        return;
      }
      // Phil's PC went off and the hosted site answers now.
      if (body?.offline) {
        location.reload();
        return;
      }
      setTimeout(() => this.connect(), 2000);
    };
  }

  closePeer() {
    clearTimeout(this.directWatch);
    this.directWatch = undefined;
    this.pc?.close();
    this.pc = undefined;
  }

  /** Starts a fresh media connection (direct to the PC, or via the relay). */
  newPeer(kind: "direct" | "relay", iceServers: RTCIceServer[]): RTCPeerConnection {
    this.closePeer();
    this.mode = kind;
    this.trackMap.clear();
    this.trackStreams.clear();
    this.media.clear();
    this.directFailedSent = false;
    if (kind === "relay") this.hideError();
    const pc = new RTCPeerConnection({ iceServers });
    this.pc = pc;

    pc.ontrack = (event) => {
      const mapped = this.trackMap.get(event.transceiver.mid ?? "");
      if (mapped) {
        // Relay: the SFU picks its own stream ids; group tracks ourselves.
        const old = this.media.get(mapped.stream)?.getTracks() ?? [];
        const ms = new MediaStream([...old.filter((t) => t.kind !== event.track.kind), event.track]);
        this.trackStreams.set(event.track.id, mapped.stream);
        this.media.set(mapped.stream, ms);
        this.panels.get(mapped.stream)?.attach(ms);
        return;
      }
      const ms = event.streams[0];
      if (!ms) return;
      const stream = Number(ms.id.replace(/^s/, ""));
      this.trackStreams.set(event.track.id, stream);
      this.media.set(stream, ms);
      this.panels.get(stream)?.attach(ms);
    };
    pc.onconnectionstatechange = () => {
      if (pc !== this.pc) return;
      if (pc.connectionState === "connected") {
        clearTimeout(this.directWatch);
        this.hideError();
      } else if (pc.connectionState === "failed") {
        this.directFailed();
      }
    };
    return pc;
  }

  /** Direct mode: the PC couldn't be reached (e.g. this network has IPv4 only). */
  directFailed() {
    if (this.mode !== "direct" || this.directFailedSent) return;
    this.directFailedSent = true;
    this.stats?.log("Direct connection failed; asking for the Cloudflare relay");
    this.send({ type: "direct_failed" });
    sessionStorage.setItem(DIRECT_FAILED_KEY, "1");
  }

  showError(message: string) {
    this.stats?.log(`Error: ${message}`);
    if (!this.errorBanner) {
      this.errorBanner = el("div", { className: "error-banner" });
      app.querySelector(".viewer")?.prepend(this.errorBanner);
    }
    this.errorBanner.textContent = message;
  }

  hideError() {
    this.errorBanner?.remove();
    this.errorBanner = undefined;
  }

  async onOffer(pc: RTCPeerConnection, sdp: string) {
    await pc.setRemoteDescription({ type: "offer", sdp });
    const answer = await pc.createAnswer();
    await pc.setLocalDescription(answer);
    let answerSdp = answer.sdp;
    if (this.mode === "relay") {
      // Cloudflare needs our network candidates inside the answer.
      await gatherCandidates(pc, 3000);
      answerSdp = pc.localDescription?.sdp ?? answerSdp;
    } else if (this.directWatch === undefined && pc.connectionState !== "connected") {
      this.directWatch = window.setTimeout(() => {
        if (pc === this.pc && pc.connectionState !== "connected") this.directFailed();
      }, DIRECT_TIMEOUT_MS);
    }
    this.send({ type: "answer", sdp: answerSdp });
    // The server forgets nothing, but a new connection starts from scratch.
    this.sendSubscribe();
    for (const [stream, layer] of this.layers) this.send({ type: "quality", stream, layer });
  }

  send(msg: object) {
    if (this.ws?.readyState === WebSocket.OPEN) this.ws.send(JSON.stringify(msg));
  }

  onStreams(list: StreamInfo[]) {
    this.streams = new Map(list.map((s) => [s.id, s]));
    if (!this.restored) {
      this.restoreLayout();
      this.restored = true;
    }
    // Remove panels of streams that ended.
    this.removingProgrammatically = true;
    for (const panel of [...this.api.panels]) {
      if (!this.streams.has(Number(panel.params?.stream))) this.api.removePanel(panel);
    }
    this.removingProgrammatically = false;
    // Phil may rename streams; a restored layout may also hold old titles.
    for (const panel of this.api.panels) {
      const s = this.streams.get(Number(panel.params?.stream));
      if (s && panel.title !== s.title) panel.api.setTitle(s.title);
    }
    // Add panels for new streams.
    for (const s of list) {
      if (!this.closed.has(s.id) && !this.api.getPanel(panelId(s.id))) this.addPanel(s);
    }
    this.afterPanelsChanged();
  }

  restoreLayout() {
    const saved = localStorage.getItem(LAYOUT_KEY);
    if (!saved) return;
    try {
      this.api.fromJSON(JSON.parse(saved));
    } catch (e) {
      console.warn("could not restore layout", e);
      this.api.clear();
    }
  }

  addPanel(s: StreamInfo) {
    const reference = this.api.activePanel ?? this.api.panels[this.api.panels.length - 1];
    this.api.addPanel({
      id: panelId(s.id),
      component: "stream",
      title: s.title,
      params: { stream: s.id },
      ...(reference ? { position: { referencePanel: reference, direction: "right" } } : {}),
    });
  }

  afterPanelsChanged() {
    this.sendSubscribe();
    this.renderStreamsMenu();
    this.showWatermarks();
  }

  /** The message in the empty dock, with the calendar while nothing streams. */
  showWatermarks() {
    const text = this.watermarkText();
    const [first] = this.watermarks;
    const idle = this.streams.size === 0;
    this.calendarButton.hidden = idle;
    if (idle) this.openCalendar(false);
    for (const watermark of this.watermarks) {
      const calendar = idle && watermark === first ? [this.calendar.element] : [];
      const message = watermark.querySelector("p");
      if (message?.textContent === text && watermark.childElementCount === 1 + calendar.length) continue;
      watermark.replaceChildren(el("p", {}, text), ...calendar);
    }
    if (!idle && !this.calendarPanel.hidden) this.openCalendar(true);
    this.calendar.tick();
  }

  /** Beside the streams: they get smaller instead of being covered. */
  openCalendar(open: boolean) {
    this.calendarPanel.hidden = !open;
    this.root.classList.toggle("with-calendar", open);
    this.calendarButton.setAttribute("aria-expanded", String(open));
    if (!open) return;
    this.calendarPanel.append(this.calendar.element);
    this.calendar.tick();
  }

  /** Why the dock is empty. */
  watermarkText(): string {
    return this.streams.size === 0
      ? "Phil isn't streaming yet. Streams appear here automatically."
      : "All streams are closed. Open them again from the Streams menu.";
  }

  openStreams(): number[] {
    return this.api.panels.map((p) => Number(p.params?.stream)).filter((s) => this.streams.has(s));
  }

  /** Open tiles get media, except the ones this viewer paused. */
  sendSubscribe() {
    const streams = this.openStreams().filter((s) => !this.userPaused.has(s));
    this.send({ type: "subscribe", streams });
  }

  saveClosed() {
    localStorage.setItem(CLOSED_KEY, JSON.stringify([...this.closed]));
  }

  renderStreamsMenu() {
    const open = new Set(this.openStreams());
    const items = [...this.streams.values()].map((s) => {
      const box = el("input", { type: "checkbox", checked: open.has(s.id) });
      box.addEventListener("change", () => {
        if (box.checked) {
          this.closed.delete(s.id);
          this.addPanel(s);
        } else {
          const panel = this.api.getPanel(panelId(s.id));
          if (panel) this.api.removePanel(panel);
        }
        this.saveClosed();
      });
      return el("label", {}, box, s.title);
    });
    this.streamsMenu.replaceChildren(
      ...(items.length ? items : [el("div", { className: "hint" }, "No streams right now.")]),
    );
  }

  /** Arranges the open streams (or all, if none are open) in a preset layout. */
  applyPreset(kind: "grid" | "focus" | "pip") {
    let ids = this.openStreams();
    if (ids.length === 0) ids = [...this.streams.keys()];
    if (ids.length === 0) return;
    const active = Number(this.api.activePanel?.params?.stream);
    if (ids.includes(active)) ids = [active, ...ids.filter((i) => i !== active)];

    this.removingProgrammatically = true;
    this.api.clear();
    this.removingProgrammatically = false;
    for (const id of ids) this.closed.delete(id);
    this.saveClosed();

    const add = (id: number, extra: object = {}) =>
      this.api.addPanel({
        id: panelId(id),
        component: "stream",
        title: this.streams.get(id)?.title ?? `Stream ${id}`,
        params: { stream: id },
        ...extra,
      });

    if (kind === "grid") {
      const cols = Math.ceil(Math.sqrt(ids.length));
      ids.forEach((id, i) => {
        if (i === 0) add(id);
        else if (i < cols)
          add(id, { position: { referencePanel: panelId(ids[i - 1]), direction: "right" } });
        else add(id, { position: { referencePanel: panelId(ids[i - cols]), direction: "below" } });
      });
    } else if (kind === "focus") {
      const [main, ...rest] = ids;
      add(main);
      rest.forEach((id, i) => {
        const position =
          i === 0
            ? { referencePanel: panelId(main), direction: "right" }
            : { referencePanel: panelId(rest[i - 1]), direction: "below" };
        add(id, { position });
      });
      if (rest.length) {
        this.api.getPanel(panelId(main))?.group.api.setSize({ width: this.api.width * 0.75 });
      }
    } else {
      const [main, floating, ...rest] = ids;
      add(main);
      for (const id of rest) add(id, { position: { referencePanel: panelId(main), direction: "within" } });
      this.api.getPanel(panelId(main))?.api.setActive();
      if (floating !== undefined) {
        const width = Math.min(420, this.api.width * 0.35);
        add(floating, {
          floating: { width, height: (width * 9) / 16 + 36, position: { bottom: 24, right: 24 } },
        });
      }
    }
    this.afterPanelsChanged();
  }

  /** Remembers a tile's width; with "Auto" quality it picks the layer once it settles. */
  onPanelWidth(stream: number, width: number) {
    this.panelWidths.set(stream, width);
    clearTimeout(this.sizeTimers.get(stream));
    this.sizeTimers.set(
      stream,
      window.setTimeout(() => this.applyLayer(stream), 400),
    );
  }

  qualityChoice(stream: number): QualityChoice {
    return loadQuality(this.streams.get(stream)?.title ?? "");
  }

  setQualityChoice(stream: number, choice: QualityChoice) {
    saveQuality(this.streams.get(stream)?.title ?? "", choice);
    clearTimeout(this.sizeTimers.get(stream));
    this.applyLayer(stream);
  }

  /** Asks the server for the layer this viewer wants: a manual choice wins. */
  applyLayer(stream: number) {
    const choice = this.qualityChoice(stream);
    const width = this.panelWidths.get(stream);
    const layer: Layer =
      choice !== "auto" ? choice : width !== undefined && width < LO_WIDTH ? "lo" : "hi";
    if (this.layers.get(stream) === layer) return;
    this.stats?.log(`${this.streams.get(stream)?.title ?? `Stream ${stream}`}: quality ${layer === "hi" ? "High" : "Low"}`);
    this.layers.set(stream, layer);
    this.send({ type: "quality", stream, layer });
  }

  /** Browsers only play sound after a click; offer one if they refused. */
  needGesture() {
    if (this.soundBanner) return;
    const banner = el("button", { className: "primary banner" }, "🔊 Click to start the sound");
    banner.addEventListener("click", () => {
      for (const panel of this.panels.values()) panel.play();
      banner.remove();
      this.soundBanner = undefined;
    });
    this.soundBanner = banner;
    document.body.append(banner);
  }
}

/** Waits until ICE gathering finishes, or `timeoutMs` passes. */
function gatherCandidates(pc: RTCPeerConnection, timeoutMs: number): Promise<void> {
  if (pc.iceGatheringState === "complete") return Promise.resolve();
  return new Promise((resolve) => {
    const done = () => {
      pc.removeEventListener("icegatheringstatechange", check);
      clearTimeout(timer);
      resolve();
    };
    const check = () => {
      if (pc.iceGatheringState === "complete") done();
    };
    const timer = setTimeout(done, timeoutMs);
    pc.addEventListener("icegatheringstatechange", check);
  });
}

class StreamPanel implements IContentRenderer {
  readonly element = el("div", { className: "stream" });
  private video = el("video", { autoplay: true, playsInline: true });
  /** The last picture, shown while this viewer paused the stream. */
  private still = el("canvas", { className: "still", hidden: true });
  private waiting = el("div", { className: "waiting" }, "Connecting…");
  private pausedNote = el("div", { className: "paused", hidden: true });
  private resumeButton = el("button", { className: "resume", title: "Continue watching" }, "▶");
  private resume = el(
    "div",
    { className: "user-paused", hidden: true },
    this.resumeButton,
    el("span", {}, "Paused: you don't receive this stream right now."),
  );
  private pauseButton = el("button", { title: "Pause (stops receiving this stream)" }, "⏸");
  private muteButton = el("button", { title: "Mute" });
  private volume = el("input", { type: "range", min: "0", max: "1", step: "0.01" });
  private quality = el(
    "select",
    { title: "Quality: Auto picks full quality for big tiles, the small version for small ones" },
    el("option", { value: "auto" }, "Auto"),
    el("option", { value: "hi" }, "High"),
    el("option", { value: "lo" }, "Low"),
  );
  private fullscreenButton = el("button", { title: "Fullscreen (Esc to leave)" }, "⛶");
  private stream = 0;
  private title = "";
  private onFullscreenChange = () => this.showFullscreen();

  get videoElement(): HTMLVideoElement {
    return this.video;
  }

  constructor(private viewer: Viewer) {
    this.element.append(
      this.video,
      this.still,
      this.waiting,
      this.pausedNote,
      this.resume,
      el(
        "div",
        { className: "controls" },
        this.pauseButton,
        this.muteButton,
        this.volume,
        this.quality,
        this.fullscreenButton,
      ),
    );
    this.video.addEventListener("playing", () => {
      this.waiting.remove();
      if (!this.isPaused()) this.still.hidden = true;
    });
    this.pauseButton.addEventListener("click", () => (this.isPaused() ? this.unpause() : this.pause()));
    this.resumeButton.addEventListener("click", () => this.unpause());
    this.fullscreenButton.addEventListener("click", () => {
      if (document.fullscreenElement === this.element) document.exitFullscreen();
      else this.element.requestFullscreen().catch(console.warn);
    });
    document.addEventListener("fullscreenchange", this.onFullscreenChange);
  }

  init(params: GroupPanelPartInitParameters) {
    this.stream = Number(params.params.stream);
    this.title = params.title ?? "";
    // A rebuilt layout can create a new tile before the old one is disposed:
    // silence the old one, or both would play the stream's sound (an echo).
    const previous = this.viewer.panels.get(this.stream);
    if (previous && previous !== this) previous.stopMedia();
    this.viewer.panels.set(this.stream, this);

    const pref = loadAudio(this.title);
    this.applyAudio(pref);
    this.muteButton.addEventListener("click", () => {
      const next = { volume: this.video.volume, muted: !this.video.muted };
      this.applyAudio(next);
      saveAudio(this.title, next);
    });
    this.volume.addEventListener("input", () => {
      const next = { volume: Number(this.volume.value), muted: false };
      this.applyAudio(next);
      saveAudio(this.title, next);
    });

    this.quality.value = this.viewer.qualityChoice(this.stream);
    this.quality.addEventListener("change", () => {
      this.viewer.setQualityChoice(this.stream, this.quality.value as QualityChoice);
      // Don't keep the overlays pinned by a focused dropdown.
      this.quality.blur();
    });

    params.api.onDidDimensionsChange((e) => this.viewer.onPanelWidth(this.stream, e.width));
    this.viewer.applyLayer(this.stream);
    this.showPaused(this.viewer.paused.get(this.stream) ?? null);
    const media = this.viewer.media.get(this.stream);
    if (media) this.attach(media);
  }

  private applyAudio(pref: AudioPref) {
    this.video.volume = pref.volume;
    this.video.muted = pref.muted;
    this.volume.value = String(pref.volume);
    this.muteButton.textContent = pref.muted || pref.volume === 0 ? "🔇" : "🔊";
  }

  attach(media: MediaStream) {
    if (this.video.srcObject !== media) {
      this.video.srcObject = media;
      if (!this.isPaused()) this.play();
    }
  }

  play() {
    if (this.isPaused()) return;
    this.video.play().catch(() => this.viewer.needGesture());
  }

  isPaused(): boolean {
    return this.viewer.userPaused.has(this.stream);
  }

  /** Stops receiving the stream (saves Phil's upload), keeping the last picture. */
  pause() {
    const { videoWidth: w, videoHeight: h } = this.video;
    if (w > 0 && h > 0) {
      this.still.width = w;
      this.still.height = h;
      this.still.getContext("2d")?.drawImage(this.video, 0, 0, w, h);
      this.still.hidden = false;
    }
    this.video.pause();
    this.viewer.stats?.log(`${this.title}: paused by you`);
    this.viewer.userPaused.add(this.stream);
    this.viewer.sendSubscribe();
    this.showUserPaused();
  }

  unpause() {
    this.viewer.stats?.log(`${this.title}: resumed`);
    this.viewer.userPaused.delete(this.stream);
    // Subscribing again makes the server start with a keyframe.
    this.viewer.sendSubscribe();
    this.showUserPaused();
    this.play();
  }

  private showUserPaused() {
    const paused = this.isPaused();
    this.resume.hidden = !paused;
    this.pauseButton.textContent = paused ? "▶" : "⏸";
    this.pauseButton.title = paused ? "Continue watching" : "Pause (stops receiving this stream)";
    this.element.classList.toggle("is-paused", paused);
  }

  private showFullscreen() {
    const full = document.fullscreenElement === this.element;
    this.fullscreenButton.textContent = full ? "✕" : "⛶";
    this.fullscreenButton.title = full ? "Leave fullscreen (Esc)" : "Fullscreen (Esc to leave)";
  }

  /** Explains a still picture, e.g. while Phil has the window minimized. */
  showPaused(reason: string | null) {
    this.pausedNote.hidden = !reason;
    this.pausedNote.textContent = reason ? (PAUSE_TEXT[reason] ?? "Paused") : "";
  }

  /** Stops playback for good. A <video> removed from the page keeps playing
   * its sound otherwise, so every rebuilt tile added another copy (echo). */
  stopMedia() {
    this.video.pause();
    this.video.srcObject = null;
  }

  dispose() {
    this.stopMedia();
    document.removeEventListener("fullscreenchange", this.onFullscreenChange);
    if (this.viewer.panels.get(this.stream) === this) {
      this.viewer.panels.delete(this.stream);
      // A closed and re-opened tile starts playing again.
      this.viewer.userPaused.delete(this.stream);
    }
  }
}

class HeaderActions implements IHeaderActionsRenderer {
  readonly element = el("div", { className: "header-actions" });
  private disposers: (() => void)[] = [];

  init(props: IGroupHeaderProps) {
    const button = (label: string, title: string, action: () => void) => {
      const b = el("button", { title }, label);
      b.addEventListener("click", action);
      return b;
    };
    const float = button("⧉", "Float on top (picture-in-picture)", () => {
      if (props.api.location.type === "grid") props.containerApi.addFloatingGroup(props.group as DockviewGroupPanel);
    });
    const popout = button("⇱", "Open in its own window", () => {
      props.containerApi.addPopoutGroup(props.group as DockviewGroupPanel);
    });
    const maximize = button("⤢", "Maximize", () => {
      if (props.api.isMaximized()) props.api.exitMaximized();
      else props.api.maximize();
    });
    const update = () => {
      float.style.display = props.api.location.type === "grid" ? "" : "none";
      maximize.style.display = props.api.location.type === "grid" ? "" : "none";
    };
    update();
    const sub = props.api.onDidLocationChange(update);
    this.disposers.push(() => sub.dispose());
    this.element.append(float, popout, maximize);
  }

  dispose() {
    for (const d of this.disposers) d();
  }
}

/** Shown by dockview when no panel is open. */
class Watermark implements IWatermarkRenderer {
  readonly element = el("div", { className: "watermark" });
  constructor(private viewer: Viewer) {
    viewer.watermarks.add(this.element);
    viewer.showWatermarks();
  }
  init() {}
  dispose() {
    this.viewer.watermarks.delete(this.element);
  }
}

/** The top bar's menus: one open at a time, inside the window (see
 * `placeMenu`), and closed by a click or touch elsewhere or Escape. */
function setUpMenus() {
  const closeMenus = (keep: (menu: HTMLDetailsElement) => boolean) => {
    for (const menu of document.querySelectorAll<HTMLDetailsElement>("details.menu[open]")) {
      if (!keep(menu)) menu.open = false;
    }
  };
  document.addEventListener(
    "toggle",
    ({ target }) => {
      if (!(target instanceof HTMLDetailsElement)) return;
      placeMenu(target);
      if (target.open && target.matches(".menu")) closeMenus((menu) => menu === target);
    },
    true,
  );
  document.addEventListener("pointerdown", (e) => closeMenus((menu) => menu.contains(e.target as Node)), {
    passive: true,
    capture: true,
  });
  document.addEventListener("keydown", (e) => {
    if (e.key !== "Escape") return;
    const menu = document.activeElement?.closest<HTMLDetailsElement>("details.menu[open]");
    closeMenus(() => false);
    // The focus must not stay on something that is hidden now.
    menu?.querySelector("summary")?.focus();
  });
}

setUpMenus();
main();
