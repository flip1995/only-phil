// The viewer's "Stats" panel: why does a stream lag?
//
// Everything here is measured in this browser and costs (almost) nothing:
// one RTCPeerConnection.getStats() call per second (the browser keeps these
// counters anyway), plus a few cheap browser APIs. No extra network traffic,
// nothing on Phil's PC. Samples are kept for the last 3 minutes; the panel
// only draws while it is open.
//
// Sources:
// - RTCPeerConnection.getStats() (W3C webrtc-stats): "inbound-rtp" per audio
//   and video track (bytes, packets, loss, jitter, frames, freezes, decode
//   time, jitter buffer), "codec", and the selected "candidate-pair" (round
//   trip time, estimated bandwidth) with its "local-candidate" and
//   "remote-candidate" (type, protocol, address family; addresses are never
//   shown or exported). Counters are cumulative: per-second values are
//   differences between two samples.
// - HTMLVideoElement.getVideoPlaybackQuality(): dropped/total frames, used
//   when inbound-rtp has no framesDropped (some browsers).
// - PerformanceObserver("longtask"): main-thread blocks over 50 ms
//   (Chromium only, "n/a" elsewhere).
// - navigator.connection: network type (Chromium, mostly on phones).
// - document.visibilityState: background tabs get throttled.
//
// Assumptions: one peer connection carries all streams; a track belongs to
// the stream the viewer mapped it to (see StatsHost.streamOfTrack).

/** What the panel needs from the viewer. */
export interface StatsHost {
  pc(): RTCPeerConnection | undefined;
  mode(): "direct" | "relay";
  /** The stream a received track (MediaStreamTrack.id) belongs to. */
  streamOfTrack(trackId: string): number | undefined;
  streamTitle(stream: number): string;
  /** The frame rate Phil set for the stream (sent by only-phil). */
  nominalFps(stream: number): number | undefined;
  /** Streams with an open tile, in display order. */
  openStreams(): number[];
  /** Whether this viewer paused the stream (it then receives nothing). */
  userPaused(stream: number): boolean;
  /** Why Phil's side paused it (e.g. "minimized"), if so. */
  sourcePaused(stream: number): string | undefined;
  video(stream: number): HTMLVideoElement | undefined;
  /** The layer this viewer asked for ("hi"/"lo"). */
  layer(stream: number): string | undefined;
}

const KEEP_SECONDS = 180;
const MAX_EVENTS = 300;
/** Diagnosis looks at this many recent seconds. */
const WINDOW = 10;

// ---------- Samples ----------

/** One second of one stream. `undefined` = not available in this browser. */
type StreamSample = {
  t: number;
  kbps?: number;
  videoKbps?: number;
  fpsReceived?: number;
  fpsDecoded?: number;
  droppedPerSec?: number;
  lossPct?: number;
  jitterMs?: number;
  jitterBufferMs?: number;
  decodeMs?: number;
  nackPerSec?: number;
  pliPerSec?: number;
  audioConcealedPct?: number;
  width?: number;
  height?: number;
};

/** Raw counters of one stream, for the next difference. */
type StreamCounters = {
  at: number;
  bytes: number;
  videoBytes: number;
  framesReceived?: number;
  framesDecoded?: number;
  framesDropped?: number;
  packetsLost: number;
  packetsReceived: number;
  jitterBufferDelay?: number;
  jitterBufferEmitted?: number;
  totalDecodeTime?: number;
  nack?: number;
  pli?: number;
  concealed?: number;
  audioSamples?: number;
  freezeCount?: number;
};

/** Slow-changing facts about a stream (shown under "Details"). */
type StreamInfo = {
  codec?: string;
  profile?: string;
  decoder?: string;
  hardware?: boolean;
  framesDecodedTotal?: number;
  framesDroppedTotal?: number;
  keyFrames?: number;
  freezes?: number;
  freezeSeconds?: number;
  packetsLostTotal?: number;
  nackTotal?: number;
  pliTotal?: number;
  audioCodec?: string;
};

type ConnectionSample = {
  t: number;
  rttMs?: number;
  availableKbps?: number;
  longTaskMs?: number;
};

type ConnectionInfo = {
  state: string;
  localType?: string;
  remoteType?: string;
  protocol?: string;
  family?: string;
};

type LogEvent = { t: number; text: string };

type Hint = {
  level: "info" | "warn" | "bad";
  confidence: "low" | "medium" | "high";
  title: string;
  evidence: string;
};

// ---------- Metric help (tooltips) ----------

const HELP: Record<string, string> = {
  path: "How the stream reaches you: straight from Phil's PC (direct), or through the Cloudflare relay.",
  rtt: "Round trip time to Phil's PC or the relay. Below 100 ms is good; above 250 ms adds delay and makes recovering lost packets slow.",
  available:
    "How much download speed the browser thinks it has for this connection. If it is close to or below the stream's bitrate, the picture will stutter.",
  kbps: "Data received for this stream (video and sound). It depends on the quality and how much moves in the picture.",
  fps: "Frames per second that arrive (received) and that this device turns into pictures (decoded). “of N” is the frame rate Phil set. If both are well below it, Phil's side sends fewer; if only decoded is low, this device is too slow.",
  dropped:
    "Frames this device threw away because it couldn't show them in time. More than a few per second means this device (CPU/GPU) is overloaded.",
  loss: "Share of network packets that never arrived. Above 1% causes artifacts or short freezes; above 5% is a bad network (often Wi-Fi).",
  jitter: "How unevenly packets arrive. Above 30 ms usually means a busy or wireless network.",
  jitterBuffer:
    "How long the browser holds pictures back to smooth out uneven arrival. It grows when the network is shaky; above 200 ms is a lot.",
  decode: "Time this device needs to decode one frame. It should stay well below 33 ms (30 fps) or 16 ms (60 fps).",
  freezes: "How often the picture stopped for a moment (the browser's own count).",
  resolution: "Size of the picture you receive. Small tiles get the smaller version when quality is Auto.",
  layer: "Which version of the stream you asked for: High (full) or Low (small, fewer bits).",
  codec: "Video format. H.264 is decoded by graphics hardware on almost every device.",
  decoder: "Which decoder this browser uses. Hardware decoders are fast and save power; software decoders need much more CPU.",
  nack: "Requests to send lost packets again. Many of them mean packet loss on the way.",
  pli: "Requests for a fresh full picture, after too many losses. Each one costs a burst of data.",
  concealed: "Share of sound this browser had to fill in because audio arrived late or not at all.",
  longTasks:
    "Time per second the browser's main thread was blocked for more than 50 ms (other tabs or extensions, a slow device). Only Chromium browsers report this.",
  network: "Network type the browser reports (mostly on phones).",
  visibility: "Background tabs are slowed down by the browser, which can make the stream stutter.",
};

// ---------- Collector ----------

class StreamTrack {
  samples: StreamSample[] = [];
  info: StreamInfo = {};
  prev?: StreamCounters;
}

export class Stats {
  readonly element: HTMLDivElement;
  private open = false;
  private streams = new Map<number, StreamTrack>();
  private connection: ConnectionSample[] = [];
  private connInfo: ConnectionInfo = { state: "new" };
  private events: LogEvent[] = [];
  private watchedPc?: RTCPeerConnection;
  private longTaskMs = 0;
  private readonly longTasksSupported: boolean;
  private timer?: number;
  private body: HTMLDivElement;
  private openDetails = new Set<string>();

  constructor(private host: StatsHost) {
    this.body = el("div", { className: "stats-body" });
    const close = el("button", { className: "stats-close", title: "Close (D)" }, "✕");
    close.addEventListener("click", () => this.toggle(false));
    this.element = el(
      "div",
      { className: "stats-panel", hidden: true },
      el("div", { className: "stats-head" }, el("strong", {}, "Stats"), close),
      this.body,
    );

    this.longTasksSupported = observeLongTasks((ms) => (this.longTaskMs += ms));
    document.addEventListener("visibilitychange", () =>
      this.log(document.hidden ? "Tab went to the background" : "Tab is visible again"),
    );
    const net = networkInfo();
    net?.addEventListener?.("change", () => this.log(`Network changed: ${describeNetwork(net)}`));
    this.timer = window.setInterval(() => void this.sample(), 1000);
  }

  /** Adds a line to the event log. */
  log(text: string) {
    this.events.push({ t: Date.now(), text });
    if (this.events.length > MAX_EVENTS) this.events.shift();
    if (this.open) this.render();
  }

  toggle(open = !this.open) {
    this.open = open;
    this.element.hidden = !open;
    if (open) this.render();
  }

  get isOpen() {
    return this.open;
  }

  dispose() {
    clearInterval(this.timer);
  }

  // ---- sampling ----

  private async sample() {
    const pc = this.host.pc();
    this.watch(pc);
    const now = Date.now();
    const longTaskMs = this.longTaskMs;
    this.longTaskMs = 0;
    if (!pc) {
      this.pushConnection({ t: now, longTaskMs: this.longTasksSupported ? longTaskMs : undefined });
      if (this.open) this.render();
      return;
    }
    let report: RTCStatsReport;
    try {
      report = await pc.getStats();
    } catch {
      return; // closed meanwhile
    }
    this.readConnection(report, now, longTaskMs);
    this.readStreams(report, now);
    if (this.open) this.render();
  }

  /** Logs connection state changes of the current peer connection. */
  private watch(pc: RTCPeerConnection | undefined) {
    if (pc === this.watchedPc) return;
    this.watchedPc = pc;
    if (!pc) return;
    this.log(`New media connection (${this.host.mode() === "relay" ? "Cloudflare relay" : "direct"})`);
    // Sampling starts up to a second late: report the state it is in now.
    if (pc.connectionState !== "new") this.log(`Connection ${pc.connectionState}`);
    pc.addEventListener("connectionstatechange", () => {
      if (pc === this.watchedPc) this.log(`Connection ${pc.connectionState}`);
    });
  }

  private pushConnection(s: ConnectionSample) {
    this.connection.push(s);
    if (this.connection.length > KEEP_SECONDS) this.connection.shift();
  }

  private readConnection(report: RTCStatsReport, now: number, longTaskMs: number) {
    const pair = selectedPair(report);
    const local = pair ? report.get(pair.localCandidateId) : undefined;
    const remote = pair ? report.get(pair.remoteCandidateId) : undefined;
    this.connInfo = {
      state: this.host.pc()?.connectionState ?? "closed",
      localType: local?.candidateType,
      remoteType: remote?.candidateType,
      protocol: local?.protocol ?? remote?.protocol,
      family: addressFamily(remote?.address ?? remote?.ip),
    };
    this.pushConnection({
      t: now,
      rttMs: pair?.currentRoundTripTime !== undefined ? pair.currentRoundTripTime * 1000 : undefined,
      availableKbps:
        pair?.availableIncomingBitrate !== undefined ? pair.availableIncomingBitrate / 1000 : undefined,
      longTaskMs: this.longTasksSupported ? longTaskMs : undefined,
    });
  }

  private readStreams(report: RTCStatsReport, now: number) {
    // Sum each stream's audio and video inbound-rtp entries.
    const counters = new Map<number, StreamCounters>();
    const infos = new Map<number, StreamInfo>();
    report.forEach((s) => {
      if (s.type !== "inbound-rtp" || !s.trackIdentifier) return;
      const stream = this.host.streamOfTrack(s.trackIdentifier);
      if (stream === undefined) return;
      const c = counters.get(stream) ?? { at: now, bytes: 0, videoBytes: 0, packetsLost: 0, packetsReceived: 0 };
      const info = infos.get(stream) ?? {};
      c.bytes += s.bytesReceived ?? 0;
      if (s.kind === "video") readVideo(s, c, info, report, this.host.video(stream));
      else readAudio(s, c, info, report);
      counters.set(stream, c);
      infos.set(stream, info);
    });
    for (const [stream, c] of counters) {
      const track = this.track(stream);
      const info = infos.get(stream)!;
      this.noteChanges(stream, track, c, info);
      track.info = info;
      if (track.prev && c.at > track.prev.at) {
        track.samples.push(difference(track.prev, c, info));
        if (track.samples.length > KEEP_SECONDS) track.samples.shift();
      }
      track.prev = c;
    }
  }

  private track(stream: number): StreamTrack {
    let track = this.streams.get(stream);
    if (!track) {
      track = new StreamTrack();
      this.streams.set(stream, track);
    }
    return track;
  }

  /** Logs freezes and resolution changes. */
  private noteChanges(stream: number, track: StreamTrack, c: StreamCounters, info: StreamInfo) {
    const name = this.host.streamTitle(stream);
    const prev = track.prev;
    if (prev?.freezeCount !== undefined && c.freezeCount !== undefined && c.freezeCount > prev.freezeCount) {
      this.log(`${name}: picture froze`);
    }
    const before = track.info as AnyStats;
    const after = info as AnyStats;
    if (before.width && after.width && (before.width !== after.width || before.height !== after.height)) {
      this.log(`${name}: picture size ${before.width}×${before.height} → ${after.width}×${after.height}`);
    }
  }

  // ---- diagnosis ----

  private hints(): Hint[] {
    const hints: Hint[] = [];
    const conn = recent(this.connection);
    const rtt = avg(conn.map((s) => s.rttMs));
    const longTasks = avg(conn.map((s) => s.longTaskMs));
    if (document.hidden) {
      hints.push({
        level: "warn",
        confidence: "high",
        title: "This tab is in the background: the browser slows the video down.",
        evidence: "Tab hidden",
      });
    }
    if (rtt !== undefined && rtt > 250) {
      hints.push({
        level: rtt > 500 ? "bad" : "warn",
        confidence: "medium",
        title: "Slow connection to Phil's PC (high round trip time).",
        evidence: `RTT ${fmt(rtt, 0)} ms`,
      });
    }
    if (longTasks !== undefined && longTasks > 200) {
      hints.push({
        level: "warn",
        confidence: "medium",
        title: "This browser is busy (other tabs, extensions or a slow device).",
        evidence: `main thread blocked ${fmt(longTasks, 0)} ms per second`,
      });
    }
    for (const stream of this.host.openStreams()) {
      if (this.host.userPaused(stream)) continue;
      const samples = recent(this.streams.get(stream)?.samples ?? []);
      if (samples.length < 3) continue;
      hints.push(...streamHints(this.host.streamTitle(stream), samples, this.streams.get(stream)!.info, {
        sourcePaused: this.host.sourcePaused(stream),
        rtt,
        nominalFps: this.host.nominalFps(stream),
      }));
    }
    if (this.host.mode() === "relay") {
      hints.push({
        level: "info",
        confidence: "high",
        title: "You watch through the Cloudflare relay (your network can't reach Phil's PC directly). It adds a little delay.",
        evidence: "Connection: relay",
      });
    }
    return hints;
  }

  // ---- rendering ----

  private render() {
    // <details> elements get rebuilt every second: keep them open.
    for (const d of this.body.querySelectorAll<HTMLDetailsElement>("details[data-key]")) {
      if (d.open) this.openDetails.add(d.dataset.key!);
      else this.openDetails.delete(d.dataset.key!);
    }
    const hints = this.hints();
    this.body.replaceChildren(
      this.renderSummary(hints),
      ...this.host.openStreams().map((s) => this.renderStream(s)),
      this.renderDiagnosis(hints),
      this.renderLog(),
      this.renderTools(),
    );
  }

  private renderSummary(hints: Hint[]): HTMLElement {
    const conn = this.connection.at(-1);
    const level = hints.some((h) => h.level === "bad") ? "bad" : hints.some((h) => h.level === "warn") ? "warn" : "good";
    const verdict = { good: "Looks good", warn: "Some problems", bad: "Problems" }[level];
    const path =
      this.host.mode() === "relay"
        ? "Cloudflare relay"
        : this.connInfo.remoteType
          ? "Direct to Phil's PC"
          : "Connecting…";
    const rtts = this.connection.map((s) => s.rttMs);
    return el(
      "section",
      { className: "stats-card" },
      el("div", { className: `stats-verdict ${level}` }, verdict),
      grid([
        ["Connection", `${path}${this.connInfo.family ? ` · ${this.connInfo.family}` : ""}`, "path"],
        ["Round trip", unit(conn?.rttMs, 0, "ms"), "rtt"],
        ["Tab", document.hidden ? "in background" : "visible", "visibility"],
      ]),
      sparkline("Round trip (ms)", [rtts], HELP.rtt),
    );
  }

  private renderStream(stream: number): HTMLElement {
    const title = this.host.streamTitle(stream);
    const track = this.streams.get(stream);
    const samples = track?.samples ?? [];
    const last = samples.at(-1);
    const info = track?.info ?? {};
    const head = el("div", { className: "stats-title" }, title);
    if (this.host.userPaused(stream)) {
      return el("section", { className: "stats-card" }, head, el("p", { className: "hint" }, "Paused by you: nothing is received."));
    }
    const note = this.host.sourcePaused(stream);
    const card = el(
      "section",
      { className: "stats-card" },
      head,
      ...(note ? [el("p", { className: "hint" }, `Phil's side: ${note === "minimized" ? "window minimized" : note}`)] : []),
      grid([
        ["Bitrate", kbpsText(last?.kbps), "kbps"],
        ["Frames", framesText(last, this.host.nominalFps(stream)), "fps"],
        ["Dropped", unit(last?.droppedPerSec, 1, "/s"), "dropped"],
        ["Packet loss", unit(last?.lossPct, 1, "%"), "loss"],
        ["Jitter buffer", unit(last?.jitterBufferMs, 0, "ms"), "jitterBuffer"],
        ["Picture", last?.width ? `${last.width}×${last.height}` : "n/a", "resolution"],
      ]),
      sparkline("Bitrate (kbit/s)", [samples.map((s) => s.kbps)], HELP.kbps),
      sparkline("Frames per second: in / shown", [samples.map((s) => s.fpsReceived), samples.map((s) => s.fpsDecoded)], HELP.fps),
      sparkline("Packet loss (%)", [samples.map((s) => s.lossPct)], HELP.loss, 0, 5),
      sparkline("Jitter buffer (ms)", [samples.map((s) => s.jitterBufferMs)], HELP.jitterBuffer),
      this.details(`stream-${stream}`, "Details", [
        ["Quality asked for", this.host.layer(stream) === "lo" ? "Low" : this.host.layer(stream) === "hi" ? "High" : "n/a", "layer"],
        ["Video codec", [info.codec, info.profile].filter(Boolean).join(" · ") || "n/a", "codec"],
        ["Decoder", decoderText(info), "decoder"],
        ["Decode time", unit(last?.decodeMs, 1, "ms/frame"), "decode"],
        ["Jitter", unit(last?.jitterMs, 1, "ms"), "jitter"],
        ["Freezes", info.freezes !== undefined ? `${info.freezes} (${fmt(info.freezeSeconds ?? 0, 1)} s)` : "n/a", "freezes"],
        ["Frames shown / dropped", info.framesDecodedTotal !== undefined ? `${info.framesDecodedTotal} / ${info.framesDroppedTotal ?? "n/a"}` : "n/a", "dropped"],
        ["Packets lost", info.packetsLostTotal !== undefined ? String(info.packetsLostTotal) : "n/a", "loss"],
        ["Resend requests (NACK)", info.nackTotal !== undefined ? `${info.nackTotal} (${unit(last?.nackPerSec, 1, "/s")})` : "n/a", "nack"],
        ["Full-picture requests (PLI)", info.pliTotal !== undefined ? String(info.pliTotal) : "n/a", "pli"],
        ["Keyframes", info.keyFrames !== undefined ? String(info.keyFrames) : "n/a", "pli"],
        ["Sound filled in", unit(last?.audioConcealedPct, 1, "%"), "concealed"],
        ["Audio codec", info.audioCodec ?? "n/a", "codec"],
      ]),
    );
    return card;
  }

  private renderDiagnosis(hints: Hint[]): HTMLElement {
    const conn = this.connection.at(-1);
    const net = networkInfo();
    const items = hints.length
      ? hints.map((h) =>
          el(
            "li",
            { className: `stats-hint ${h.level}` },
            el("span", {}, h.title),
            el("small", { className: "hint" }, `${h.evidence} · confidence ${h.confidence}`),
          ),
        )
      : [el("li", { className: "stats-hint good" }, el("span", {}, "No problems found in the last 10 seconds."))];
    return el(
      "section",
      { className: "stats-card" },
      el("div", { className: "stats-title" }, "Diagnosis"),
      el("ul", { className: "stats-hints" }, ...items),
      this.details("environment", "This device", [
        ["Connection type", this.connInfo.localType ? `${this.connInfo.localType} → ${this.connInfo.remoteType ?? "?"} (${this.connInfo.protocol ?? "?"})` : "n/a", "path"],
        ["Bandwidth estimate", kbpsText(conn?.availableKbps), "available"],
        ["Main thread blocked", unit(conn?.longTaskMs, 0, "ms/s"), "longTasks"],
        ["Network", net ? describeNetwork(net) : "n/a", "network"],
        ["CPU cores", navigator.hardwareConcurrency ? String(navigator.hardwareConcurrency) : "n/a", "decode"],
      ]),
    );
  }

  private renderLog(): HTMLElement {
    const lines = this.events
      .slice(-60)
      .reverse()
      .map((e) => el("li", {}, el("time", {}, clock(e.t)), e.text));
    return el(
      "section",
      { className: "stats-card" },
      el("div", { className: "stats-title" }, "Events"),
      lines.length ? el("ul", { className: "stats-log" }, ...lines) : el("p", { className: "hint" }, "Nothing yet."),
    );
  }

  private renderTools(): HTMLElement {
    const exportButton = el("button", { title: "Download the last 3 minutes of numbers and events (no addresses)" }, "Export JSON");
    exportButton.addEventListener("click", () => this.download());
    return el("section", { className: "stats-card stats-tools" }, exportButton);
  }

  private details(key: string, summary: string, rows: [string, string, string][]): HTMLElement {
    const d = el("details", { open: this.openDetails.has(key) }, el("summary", {}, summary), grid(rows));
    d.dataset.key = key;
    return d;
  }

  // ---- export ----

  /** Everything collected, without addresses. */
  exportData(): object {
    const net = networkInfo();
    return {
      exportedAt: new Date().toISOString(),
      userAgent: navigator.userAgent,
      mode: this.host.mode(),
      connection: this.connInfo,
      device: {
        cpuCores: navigator.hardwareConcurrency,
        screen: `${screen.width}x${screen.height}@${devicePixelRatio}`,
        network: net ? describeNetwork(net) : null,
        tabHidden: document.hidden,
      },
      connectionSamples: this.connection,
      streams: [...this.streams].map(([id, t]) => ({
        id,
        title: this.host.streamTitle(id),
        info: t.info,
        samples: t.samples,
      })),
      events: this.events.map((e) => ({ time: new Date(e.t).toISOString(), text: e.text })),
      diagnosis: this.hints(),
    };
  }

  private download() {
    const blob = new Blob([JSON.stringify(this.exportData(), null, 2)], { type: "application/json" });
    const a = el("a", { href: URL.createObjectURL(blob), download: `onlyphil-stats-${Date.now()}.json` });
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 1000);
  }
}

// ---------- Reading stats ----------

/* eslint-disable @typescript-eslint/no-explicit-any */
type AnyStats = Record<string, any>;

function readVideo(s: AnyStats, c: StreamCounters, info: StreamInfo, report: RTCStatsReport, video?: HTMLVideoElement) {
  c.videoBytes += s.bytesReceived ?? 0;
  c.packetsLost += s.packetsLost ?? 0;
  c.packetsReceived += s.packetsReceived ?? 0;
  c.framesReceived = s.framesReceived;
  c.framesDecoded = s.framesDecoded;
  c.framesDropped = s.framesDropped;
  // Fallback: the <video> element's own count.
  const quality = video?.getVideoPlaybackQuality?.();
  if (c.framesDropped === undefined && quality) c.framesDropped = quality.droppedVideoFrames;
  c.jitterBufferDelay = s.jitterBufferDelay;
  c.jitterBufferEmitted = s.jitterBufferEmittedCount;
  c.totalDecodeTime = s.totalDecodeTime;
  c.nack = s.nackCount;
  c.pli = s.pliCount;
  c.freezeCount = s.freezeCount;
  const codec = s.codecId ? report.get(s.codecId) : undefined;
  info.codec = codec?.mimeType?.replace(/^video\//, "");
  info.profile = h264Profile(codec?.sdpFmtpLine);
  info.decoder = s.decoderImplementation;
  info.hardware = s.powerEfficientDecoder;
  info.framesDecodedTotal = s.framesDecoded;
  info.framesDroppedTotal = c.framesDropped;
  info.keyFrames = s.keyFramesDecoded;
  info.freezes = s.freezeCount;
  info.freezeSeconds = s.totalFreezesDuration;
  info.packetsLostTotal = s.packetsLost;
  info.nackTotal = s.nackCount;
  info.pliTotal = s.pliCount;
  (info as AnyStats).jitterMs = s.jitter !== undefined ? s.jitter * 1000 : undefined;
  (info as AnyStats).width = s.frameWidth;
  (info as AnyStats).height = s.frameHeight;
}

function readAudio(s: AnyStats, c: StreamCounters, info: StreamInfo, report: RTCStatsReport) {
  c.concealed = s.concealedSamples;
  c.audioSamples = s.totalSamplesReceived;
  const codec = s.codecId ? report.get(s.codecId) : undefined;
  info.audioCodec = codec?.mimeType?.replace(/^audio\//, "");
}

/** Per-second values from two counter snapshots. */
function difference(a: StreamCounters, b: StreamCounters, info: StreamInfo): StreamSample {
  const dt = (b.at - a.at) / 1000;
  const rate = (x?: number, y?: number) => (x !== undefined && y !== undefined && y >= x ? (y - x) / dt : undefined);
  const lost = b.packetsLost - a.packetsLost;
  const got = b.packetsReceived - a.packetsReceived;
  const emitted = delta(a.jitterBufferEmitted, b.jitterBufferEmitted);
  const decoded = delta(a.framesDecoded, b.framesDecoded);
  const samples = delta(a.audioSamples, b.audioSamples);
  const extra = info as AnyStats;
  return {
    t: b.at,
    kbps: ((b.bytes - a.bytes) * 8) / 1000 / dt,
    videoKbps: ((b.videoBytes - a.videoBytes) * 8) / 1000 / dt,
    fpsReceived: rate(a.framesReceived, b.framesReceived),
    fpsDecoded: rate(a.framesDecoded, b.framesDecoded),
    droppedPerSec: rate(a.framesDropped, b.framesDropped),
    lossPct: lost + got > 0 ? (Math.max(0, lost) / (Math.max(0, lost) + got)) * 100 : 0,
    jitterMs: extra.jitterMs,
    jitterBufferMs: emitted ? ((delta(a.jitterBufferDelay, b.jitterBufferDelay) ?? 0) / emitted) * 1000 : undefined,
    decodeMs: decoded ? ((delta(a.totalDecodeTime, b.totalDecodeTime) ?? 0) / decoded) * 1000 : undefined,
    nackPerSec: rate(a.nack, b.nack),
    pliPerSec: rate(a.pli, b.pli),
    audioConcealedPct: samples ? ((delta(a.concealed, b.concealed) ?? 0) / samples) * 100 : undefined,
    width: extra.width,
    height: extra.height,
  };
}

function delta(a?: number, b?: number): number | undefined {
  return a !== undefined && b !== undefined && b >= a ? b - a : undefined;
}

/** The candidate pair the connection uses. */
function selectedPair(report: RTCStatsReport): AnyStats | undefined {
  let pair: AnyStats | undefined;
  report.forEach((s) => {
    if (s.type === "transport" && s.selectedCandidatePairId) pair = report.get(s.selectedCandidatePairId);
  });
  if (pair) return pair;
  // Firefox: no transport stats; the nominated, working pair.
  report.forEach((s) => {
    if (s.type === "candidate-pair" && s.state === "succeeded" && (s.nominated || s.selected)) pair = s;
  });
  return pair;
}

/** IPv4/IPv6 from an address, without keeping the address. */
function addressFamily(address?: string): string | undefined {
  if (!address) return undefined;
  if (address.endsWith(".local")) return undefined;
  return address.includes(":") ? "IPv6" : "IPv4";
}

/** "Constrained Baseline 3.1" from an H.264 fmtp line. */
function h264Profile(fmtp?: string): string | undefined {
  const id = fmtp?.match(/profile-level-id=([0-9a-fA-F]{6})/)?.[1];
  if (!id) return undefined;
  const profile = parseInt(id.slice(0, 2), 16);
  const constraints = parseInt(id.slice(2, 4), 16);
  const level = parseInt(id.slice(4, 6), 16) / 10;
  const name =
    profile === 0x42 ? ((constraints & 0x40) !== 0 ? "Constrained Baseline" : "Baseline") : profile === 0x4d ? "Main" : profile === 0x64 ? "High" : `profile ${profile}`;
  return `${name} ${level}`;
}

function decoderText(info: StreamInfo): string {
  if (!info.decoder && info.hardware === undefined) return "n/a";
  const kind = info.hardware === undefined ? "" : info.hardware ? "hardware" : "software";
  return [info.decoder, kind].filter(Boolean).join(" · ");
}

/** "13 in · 13 shown of 30 fps". */
function framesText(last: StreamSample | undefined, nominal: number | undefined): string {
  const of = nominal ? ` of ${nominal}` : "";
  return `${unit(last?.fpsReceived, 0)} in · ${unit(last?.fpsDecoded, 0)} shown${of} fps`;
}

// ---------- Diagnosis rules ----------

function streamHints(
  name: string,
  s: StreamSample[],
  info: StreamInfo,
  ctx: { sourcePaused?: string; rtt?: number; nominalFps?: number },
): Hint[] {
  const hints: Hint[] = [];
  const loss = avg(s.map((x) => x.lossPct)) ?? 0;
  const jitterBuffer = avg(s.map((x) => x.jitterBufferMs));
  const jitter = avg(s.map((x) => x.jitterMs));
  const dropped = avg(s.map((x) => x.droppedPerSec));
  const fpsIn = avg(s.map((x) => x.fpsReceived));
  const fpsShown = avg(s.map((x) => x.fpsDecoded));
  const decode = avg(s.map((x) => x.decodeMs));
  const kbps = avg(s.map((x) => x.kbps)) ?? 0;
  const networkClean = loss < 1 && (jitter ?? 0) < 30;

  if (loss >= 1) {
    hints.push({
      level: loss >= 5 ? "bad" : "warn",
      confidence: loss >= 3 ? "high" : "medium",
      title: `${name}: packets get lost on the way (often Wi-Fi or a busy line).`,
      evidence: `loss ${fmt(loss, 1)}%`,
    });
  }
  if ((jitter ?? 0) >= 30 || (jitterBuffer ?? 0) >= 200) {
    hints.push({
      level: "warn",
      confidence: "medium",
      title: `${name}: packets arrive unevenly (busy or wireless network).`,
      evidence: `jitter ${fmt(jitter, 0)} ms, jitter buffer ${fmt(jitterBuffer, 0)} ms`,
    });
  }
  if (dropped !== undefined && dropped >= 2 && networkClean) {
    hints.push({
      level: dropped >= 5 ? "bad" : "warn",
      confidence: "high",
      title: `${name}: this device can't show all frames (CPU/GPU too busy).`,
      evidence: `${fmt(dropped, 1)} dropped frames/s, loss ${fmt(loss, 1)}%`,
    });
  }
  // Time per frame at the frame rate Phil set (else at what arrives).
  const budget = 1000 / (ctx.nominalFps || (fpsIn && fpsIn > 0 ? fpsIn : 30));
  if (decode !== undefined && decode > budget * 0.7) {
    hints.push({
      level: "warn",
      confidence: info.hardware === false ? "high" : "medium",
      title: `${name}: decoding is slow on this device${info.hardware === false ? " (software decoder)" : ""}.`,
      evidence: `${fmt(decode, 1)} ms per frame`,
    });
  }
  if (ctx.sourcePaused) {
    hints.push({
      level: "info",
      confidence: "high",
      title: `${name}: Phil's window is ${ctx.sourcePaused}; the picture can't change.`,
      evidence: `source: ${ctx.sourcePaused}`,
    });
  } else if (
    fpsIn !== undefined &&
    // Below 60 % of the rate Phil set (or below 15 fps if unknown).
    fpsIn < (ctx.nominalFps ? ctx.nominalFps * 0.6 : 15) &&
    networkClean &&
    (dropped ?? 0) < 1 &&
    kbps > 0
  ) {
    const of = ctx.nominalFps ? ` of ${ctx.nominalFps}` : "";
    hints.push({
      level: "info",
      confidence: "low",
      title: `${name}: only ${fmt(fpsIn, 0)}${of} fps arrive. Phil's PC sends fewer frames (a still picture, a covered or minimized window, or a busy PC).`,
      evidence: `${fmt(fpsIn, 0)} fps in${of ? ` (set: ${ctx.nominalFps})` : ""}, ${fmt(fpsShown, 0)} fps shown, loss ${fmt(loss, 1)}%`,
    });
  }
  return hints;
}

// ---------- Small helpers ----------

function recent<T extends { t: number }>(samples: T[]): T[] {
  return samples.slice(-WINDOW);
}

function avg(values: (number | undefined)[]): number | undefined {
  let sum = 0;
  let n = 0;
  for (const v of values) {
    if (v !== undefined && Number.isFinite(v)) {
      sum += v;
      n++;
    }
  }
  return n ? sum / n : undefined;
}

function fmt(v: number | undefined, digits: number): string {
  return v === undefined || !Number.isFinite(v) ? "n/a" : v.toFixed(digits);
}

function unit(v: number | undefined, digits: number, u = ""): string {
  const text = fmt(v, digits);
  return text === "n/a" || !u ? text : `${text} ${u}`;
}

function kbpsText(kbps?: number): string {
  if (kbps === undefined || !Number.isFinite(kbps)) return "n/a";
  return kbps >= 1000 ? `${(kbps / 1000).toFixed(1)} Mbit/s` : `${kbps.toFixed(0)} kbit/s`;
}

function clock(t: number): string {
  return new Date(t).toLocaleTimeString([], { hour12: false });
}

type NetworkInformation = EventTarget & { type?: string; effectiveType?: string; downlink?: number; rtt?: number };

function networkInfo(): NetworkInformation | undefined {
  return (navigator as unknown as { connection?: NetworkInformation }).connection;
}

function describeNetwork(n: NetworkInformation): string {
  const parts = [n.type, n.effectiveType && `~${n.effectiveType}`, n.downlink && `${n.downlink} Mbit/s`].filter(Boolean);
  return parts.length ? parts.join(" · ") : "n/a";
}

/** Calls `onBlocked` with the duration of each main-thread block over 50 ms. */
function observeLongTasks(onBlocked: (ms: number) => void): boolean {
  if (!PerformanceObserver.supportedEntryTypes?.includes("longtask")) return false;
  try {
    new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) onBlocked(entry.duration);
    }).observe({ type: "longtask", buffered: false });
    return true;
  } catch {
    return false;
  }
}

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<HTMLElementTagNameMap[K]> = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
}

/** Label/value rows; each label explains itself in a tooltip. */
function grid(rows: [string, string, string][]): HTMLElement {
  return el(
    "dl",
    { className: "stats-grid" },
    ...rows.flatMap(([label, value, help]) => [
      el("dt", { title: HELP[help] ?? "" }, label),
      el("dd", { title: HELP[help] ?? "", className: value === "n/a" ? "na" : "" }, value),
    ]),
  );
}

// ---------- Sparklines ----------

const SERIES_COLORS = ["#00aff0", "#f0c050"];

/** A small line chart of the last 3 minutes (one value per second). */
function sparkline(label: string, series: (number | undefined)[][], help: string, min?: number, minMax?: number): HTMLElement {
  const canvas = el("canvas", { className: "stats-spark" });
  const last = series.map((s) => s.at(-1));
  const legend = el(
    "div",
    { className: "stats-spark-label" },
    el("span", {}, label),
    el(
      "span",
      {},
      ...last.flatMap((v, i) => [
        colored(SERIES_COLORS[i], fmt(v, v !== undefined && v < 10 ? 1 : 0)),
        i < last.length - 1 ? " / " : "",
      ]),
    ),
  );
  const wrap = el("div", { className: "stats-spark-wrap", title: help }, legend, canvas);
  // Draw once laid out (width known).
  requestAnimationFrame(() => draw(canvas, series, min, minMax));
  return wrap;
}

function colored(color: string, text: string): HTMLElement {
  const b = el("b", {}, text);
  b.style.color = color;
  return b;
}

function draw(canvas: HTMLCanvasElement, series: (number | undefined)[][], min = 0, minMax = 1) {
  const width = canvas.clientWidth;
  const height = canvas.clientHeight;
  if (!width || !height) return;
  const ratio = window.devicePixelRatio || 1;
  canvas.width = Math.round(width * ratio);
  canvas.height = Math.round(height * ratio);
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  ctx.scale(ratio, ratio);
  let max = minMax;
  for (const s of series) for (const v of s) if (v !== undefined && Number.isFinite(v) && v > max) max = v;
  max *= 1.1;
  const x = (i: number) => width - ((KEEP_SECONDS - 1 - i) / (KEEP_SECONDS - 1)) * width;
  const y = (v: number) => height - 2 - ((v - min) / (max - min)) * (height - 4);
  // Baseline.
  ctx.strokeStyle = "rgba(255,255,255,0.08)";
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(0, height - 0.5);
  ctx.lineTo(width, height - 0.5);
  ctx.stroke();
  series.forEach((values, n) => {
    const offset = KEEP_SECONDS - values.length;
    ctx.strokeStyle = SERIES_COLORS[n % SERIES_COLORS.length];
    ctx.lineWidth = 1.5;
    ctx.lineJoin = "round";
    ctx.beginPath();
    let drawing = false;
    values.forEach((v, i) => {
      if (v === undefined || !Number.isFinite(v)) {
        drawing = false;
        return;
      }
      const px = x(i + offset);
      const py = y(v);
      if (drawing) ctx.lineTo(px, py);
      else ctx.moveTo(px, py);
      drawing = true;
    });
    ctx.stroke();
  });
}
