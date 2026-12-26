import {
  ifaceTitle,
  isSynthetic,
  isTunnelDevice,
  moreText,
  splitDevice,
  type IfaceItem,
} from "../../data/iface-choices";
import type {
  Tunnel,
  TunnelNodeCheck,
  TunnelNodeSpeed,
  TunnelProbeRow,
  TunnelUplink,
} from "../../types";
import { dnsReason } from "../../utils/dns-reason";
import { intervalLabel } from "../groups/intervals";

type T = (key: string) => string;

export type UplinkOption = {
  value: string;
  label: string;
  description?: string;
  disabled?: boolean;
  hint?: string;
  mono?: boolean;
  tag?: string;
  hidden?: boolean;
  separator?: boolean;
  expanded?: boolean;
  missing?: boolean;
  toggle?: () => void;
};

export const UPLINK_MORE = "__more__";

export type NodeDnD = { scope: string; key: string; edge?: "before" | "after" };

export function selectOrder(tunnel: Tunnel): void {
  tunnel.select = "order";
  tunnel.failback = true;
  if (tunnel.advanced.timeout === 5) tunnel.advanced.timeout = 8;
  tunnel.selectedCheckInterval = 0;
  tunnel.tolerance = 50;
  delete tunnel.idleTimeout;
}

export function selectLatency(tunnel: Tunnel): void {
  if (tunnel.select === "latency") return;
  tunnel.select = "latency";
  tunnel.failback = false;
  if (tunnel.advanced.timeout === 8) tunnel.advanced.timeout = 5;
}

export function orderAfterDrop(
  visible: string[],
  moved: string,
  target: string,
  edge: "before" | "after",
): string[] {
  if (moved === target || !visible.includes(moved) || !visible.includes(target)) {
    return [...visible];
  }
  const rest = visible.filter((key) => key !== moved);
  const at = rest.indexOf(target) + (edge === "after" ? 1 : 0);
  rest.splice(at, 0, moved);
  return rest;
}

export function keepHidden(newVisible: string[], order: string[]): string[] {
  return [...newVisible, ...order.filter((key) => !newVisible.includes(key))];
}

export function latencyOf(row: TunnelProbeRow | undefined): number | null {
  return row && row.ok && row.firstByteMs !== null
    ? (row.handshakeMs ?? 0) + row.firstByteMs
    : null;
}

export type ProbeSeen = TunnelProbeRow & { after: number };

export function probeWins(
  probe: ProbeSeen | undefined,
  check: TunnelNodeCheck | null | undefined,
): boolean {
  return probe !== undefined && (!check || check.at <= probe.after);
}

export type CheckView = { main: string; sub: string; reason: string; tip: string; fail: boolean };

function preciseText(code: string, t: T): string | null {
  switch (code) {
    case "dns":
      return t("the node's name does not resolve");
    case "tcp_refused":
      return t("the node refused the TCP connection: nothing listens on the port");
    case "tcp_unreachable":
      return t("no route to the node");
    case "tcp_timeout":
      return t("the node did not answer the TCP connection");
    case "tls_timeout":
      return t("the node did not answer the ClientHello");
    case "tls_closed":
      return t("the node closed the connection during TLS");
    case "cert_chain":
      return t("the node's certificate is not trusted or names another host");
    case "cert_pin":
      return t("the certificate does not match the pin in the link");
    case "decoy":
      return t("the REALITY key was not accepted: the cover site answered (check pbk, sid, sni)");
    case "upgrade_status":
      return t("the node answered {n} instead of 101: check path and host");
    case "upgrade_timeout":
      return t("the node did not answer the Upgrade request");
    case "upgrade":
      return t("the answer to the Upgrade request breaks the protocol (WebSocket/httpupgrade)");
    case "h2_refused":
      return t("the node did not agree to HTTP/2 (needed for grpc)");
    case "h2_status":
      return t("the node answered {n} instead of 200");
    case "venc_keys":
      return t("the VLESS encryption keys do not match the server's");
    case "vless_no_data":
      return t("the node accepted the connection but did not answer the VLESS request");
    case "hy2_no_answer":
      return t("the node did not answer over QUIC on port {n}");
    case "hy2_auth":
      return t("Hysteria2 refused the password (code {n})");
    case "hy2_auth_timeout":
      return t("Hysteria2 did not answer the authentication");
    case "quic_closed":
      return t("the node closed the QUIC connection: {n}");
    case "tt_auth":
      return t("TrustTunnel refused the login or the connection limit is reached (407)");
    case "tt_connect_timeout":
      return t("TrustTunnel did not answer the CONNECT");
    case "target_unreachable":
      return t("the node could not reach the target");
    case "target_no_data":
      return t("the node connected, but the target sent no data");
    case "check_url":
      return t("the check URL answered {n}, not 204");
    case "check_url_not_http":
      return t("the check URL did not answer over HTTP");
    case "check_url_no_tls":
      return t("the check URL did not answer over TLS");
    case "closed":
      return t("the node closed the connection");
    case "bad_link":
      return t("error in the link: {n}");
    case "unproven":
      return t("the check passes but connections do not open ({n} in a row)");
    case "probe_timeout":
      return t("the check did not finish in time");
    case "bw_status":
      return t("the file server answered {n}");
    case "bw_limited":
      return t("the file server limits downloads (429)");
    case "bw_no_answer":
      return t("the file server did not answer");
    case "bw_incomplete":
      return t("the download broke off or gave less than 1 MiB");
    case "bw_failed":
      return t("the reason was not kept");
    default:
      return null;
  }
}

function technicalLead(code: string, t: T): string | null {
  switch (code) {
    case "tls":
      return t("TLS error");
    case "h2":
      return t("HTTP/2 error");
    case "finalmask":
      return t("mask error");
    case "venc":
      return t("VLESS encryption error");
    case "quic":
      return t("QUIC error");
    case "local":
      return t("error on the router");
    case "bw_tls":
      return t("file server");
    default:
      return null;
  }
}

export function reasonText(
  code: string | undefined,
  arg: string | undefined,
  why: string,
  t: T,
): string {
  const plain = why || t("did not answer");
  const lead = technicalLead(code ?? "", t);
  if (lead !== null) return `${lead}: ${plain}`;
  const text = preciseText(code ?? "", t);
  if (text === null) return plain;
  if (code === "target_unreachable") return arg ? `${text}: ${arg}` : text;
  if (!text.includes("{n}")) return text;
  return arg ? text.replace("{n}", () => arg) : plain;
}

export function checkView(check: TunnelNodeCheck, sinceAnswer: number, t: T): CheckView {
  const age = check.ageS + Math.max(0, sinceAnswer);
  const sub = t("checked {ago} ago").replace("{ago}", () => agoText(age, 0, t));
  const why = check.why ?? "";
  if (!check.ok) {
    const reason = reasonText(check.code, check.arg, why, t);
    return { main: "—", sub, reason, tip: why && why !== reason ? why : reason, fail: true };
  }
  const note = why ? `\n${why}` : "";
  if (check.firstByteMs !== null) {
    const hs = check.handshakeMs ?? 0;
    return {
      main: `${hs + check.firstByteMs} ${t("ms")}`,
      sub,
      reason: "",
      tip:
        t("connect {c} · reply {r} ms")
          .replace("{c}", String(hs))
          .replace("{r}", String(check.firstByteMs)) + note,
      fail: false,
    };
  }
  if (check.handshakeMs !== null) {
    const main = t("connect {c} ms").replace("{c}", String(check.handshakeMs));
    return { main, sub, reason: "", tip: main + note, fail: false };
  }
  return { main: t("ok"), sub, reason: "", tip: t("passed, not timed") + note, fail: false };
}

export function orderByLatency(
  visible: string[],
  probes: Record<string, TunnelProbeRow | undefined>,
  exclude: readonly string[] = [],
): string[] {
  const excluded = new Set(exclude);
  const rank = (key: string) => {
    const row = probes[key];
    const own = !row ? 1 : latencyOf(row) === null ? 2 : 0;
    return excluded.has(key) ? own + 3 : own;
  };
  return visible
    .map((key, index) => ({ key, index, rank: rank(key), ms: latencyOf(probes[key]) ?? 0 }))
    .sort((a, b) => a.rank - b.rank || a.ms - b.ms || a.index - b.index)
    .map((row) => row.key);
}

export function excludedLast(visible: string[], exclude: readonly string[]): string[] {
  const excluded = new Set(exclude);
  return [...visible.filter((k) => !excluded.has(k)), ...visible.filter((k) => excluded.has(k))];
}

export function toggleExclude(exclude: string[], key: string): string[] {
  return exclude.includes(key) ? exclude.filter((k) => k !== key) : [...exclude, key];
}

export function wouldCycle(
  tunnels: Pick<Tunnel, "id" | "uplink">[],
  selfId: string,
  targetId: string,
): boolean {
  const seen = new Set<string>();
  let cur: string | undefined = targetId;
  while (cur !== undefined && !seen.has(cur)) {
    if (cur === selfId) return true;
    seen.add(cur);
    const next = tunnels.find((tn) => tn.id === cur);
    cur = next?.uplink.kind === "tunnel" ? next.uplink.ref : undefined;
  }
  return false;
}

export function uplinkValue(uplink: TunnelUplink): string {
  return uplink.kind === "auto" ? "auto" : `${uplink.kind}:${uplink.ref}`;
}

export function parseUplink(value: string): TunnelUplink {
  const at = value.indexOf(":");
  const kind = value.slice(0, at);
  if (at > 0 && (kind === "iface" || kind === "tunnel")) {
    return { kind, ref: value.slice(at + 1) };
  }
  return { kind: "auto", ref: "" };
}

export function skippedLabels(names: string[], ifaces: IfaceItem[]): string[] {
  const out: string[] = [];
  for (const n of names) {
    const i = ifaces.find((x) => x.id === n);
    if (i?.role === "wan") continue;
    out.push(i ? ifaceTitle(i).title : n);
  }
  return out;
}

export function uplinkOptions(
  self: Tunnel,
  tunnels: Tunnel[],
  ifaces: IfaceItem[],
  t: T,
  more: { opened?: boolean | null; onToggle?: () => void; locale?: string } = {},
): UplinkOption[] {
  const usable = ifaces.filter((i) => !isSynthetic(i.id) && !isTunnelDevice(i.id, tunnels));
  const head = usable.filter((i) => i.role === "wan" || i.role === "tunnel");
  const rest = usable.filter((i) => i.role !== "wan" && i.role !== "tunnel");
  const expanded =
    more.opened ?? (self.uplink.kind === "iface" && rest.some((i) => i.id === self.uplink.ref));
  const option = (i: IfaceItem, extra: Partial<UplinkOption> = {}): UplinkOption => {
    const { title, sub } = ifaceTitle(i);
    return { value: `iface:${i.id}`, label: title, description: sub, mono: true, ...extra };
  };
  const options: UplinkOption[] = [{ value: "auto", label: t("Auto") }];
  for (const i of head) {
    options.push(option(i, { tag: i.role === "wan" ? t("provider") : undefined }));
  }
  if (rest.length > 0) {
    options.push({
      value: UPLINK_MORE,
      label: moreText(rest.length, more.locale ?? "en", t),
      separator: true,
      expanded,
      toggle: more.onToggle,
    });
    for (const i of rest) options.push(option(i, { hidden: !expanded }));
  }
  if (self.uplink.kind === "iface" && !usable.some((i) => i.id === self.uplink.ref)) {
    options.push({ value: `iface:${self.uplink.ref}`, label: self.uplink.ref });
  }
  for (const other of tunnels) {
    if (other.id === self.id || other.desync || self.desync) continue;
    const cycle = wouldCycle(tunnels, self.id, other.id);
    options.push({
      value: `tunnel:${other.id}`,
      label: t("Through tunnel {name}").replace("{name}", () => other.device || other.id),
      description: other.description || undefined,
      disabled: cycle,
      hint: cycle ? t("This tunnel already goes out through this one: a loop") : undefined,
    });
  }
  return options;
}

function ifaceTargets(ifaces: IfaceItem[], keep: (i: IfaceItem) => boolean): UplinkOption[] {
  return ifaces
    .filter((i) => !isSynthetic(i.id) && keep(i))
    .map((i) => {
      const { title, sub } = ifaceTitle(i);
      return { value: `iface:${i.id}`, label: title, description: sub, mono: true };
    });
}

function keepSaved(options: UplinkOption[], saved: string | undefined, t: T): UplinkOption[] {
  if (saved && !options.some((o) => o.value === saved)) {
    options.push({
      value: saved,
      label: saved.replace(/^iface:/, ""),
      missing: true,
      tag: t("not on the router"),
    });
  }
  return options;
}

export function fallbackOptions(
  self: Tunnel,
  tunnels: Tunnel[],
  ifaces: IfaceItem[],
  t: T,
): UplinkOption[] {
  const options: UplinkOption[] = [{ value: "", label: t("None") }];
  for (const other of tunnels) {
    if (other.id === self.id || other.desync) continue;
    options.push({
      value: other.id,
      label: other.device || other.id,
      description: other.description || undefined,
    });
  }
  options.push(
    ...ifaceTargets(
      ifaces,
      (i) =>
        !isTunnelDevice(i.id, tunnels) &&
        !(self.uplink.kind === "iface" && self.uplink.ref === i.id),
    ),
  );
  return keepSaved(options, self.desyncFallback, t);
}

export function fetchViaOptions(
  self: Tunnel,
  saved: string | undefined,
  tunnels: Tunnel[],
  ifaces: IfaceItem[],
  t: T,
): UplinkOption[] {
  const options: UplinkOption[] = [{ value: "", label: t("Tunnel uplink") }];
  for (const other of tunnels) {
    options.push({
      value: other.id,
      label: other.device || other.id,
      description: other.id === self.id ? t("this tunnel") : other.description || undefined,
    });
  }
  options.push(...ifaceTargets(ifaces, (i) => !isTunnelDevice(i.id, tunnels)));
  return keepSaved(options, saved, t);
}

export function listFetchViaOptions(
  routing: boolean,
  saved: string | undefined,
  tunnels: readonly { id: string; device: string; description?: string }[],
  ifaces: IfaceItem[],
  t: T,
  tunnelsKnown = true,
): UplinkOption[] {
  const options: UplinkOption[] = [{ value: "wan", label: "WAN" }];
  if (routing) options.push({ value: "group", label: t("Its group") });
  for (const tunnel of tunnels) {
    options.push({
      value: tunnel.id,
      label: tunnel.device || tunnel.id,
      description: tunnel.description || undefined,
    });
  }
  options.push(
    ...ifaceTargets(
      ifaces,
      (i) =>
        !isTunnelDevice(i.id, tunnels) &&
        (tunnelsKnown || i.role !== "tunnel" || `iface:${i.id}` === saved),
    ),
  );
  if (!tunnelsKnown && saved && !saved.startsWith("iface:") && saved !== "group") {
    if (!options.some((o) => o.value === saved)) options.push({ value: saved, label: saved });
  }
  return keepSaved(options, saved, t);
}

const FETCH_VIA_REFUSALS: [RegExp, (t: T) => string][] = [
  [
    /^fetchVia must be wan, group, a tunnel id or iface:<name>$/,
    (t) => t("fetchVia must be wan, group, a tunnel id or iface:<name>"),
  ],
  [
    /^fetchVia group is not for a list of a group whose interface is block, dns or hosts$/,
    (t) => t("fetchVia group is not for a list of a group whose interface is block, dns or hosts"),
  ],
  [/^use the tunnel id, not its device$/, (t) => t("use the tunnel id, not its device")],
  [
    /^group "(.*)" fetches a list through tunnel (\S+), which is not there$/s,
    (t) => t("group «{g}» fetches a list through tunnel {x}, which is not there"),
  ],
  [
    /^group (.*) fetches a list through interface (\S+), which becomes tunnel (\S+)'s device: use the tunnel id$/s,
    (t) =>
      t(
        "group «{g}» fetches a list through interface {d}, which becomes tunnel {x}'s device: use the tunnel id",
      ),
  ],
  [
    /^group (.*) fetches a list through tunnel (\S+)$/s,
    (t) => t("group «{g}» fetches a list through tunnel {x}"),
  ],
];

export function fetchViaRefusal(error: string, t: T): string {
  for (const [pattern, text] of FETCH_VIA_REFUSALS) {
    const m = pattern.exec(error);
    if (!m) continue;
    const [g, a, b] = [m[1] ?? "", m[2] ?? "", m[3] ?? ""];
    const slots: Record<string, string> = b ? { g, d: a, x: b } : { g, x: a };
    return text(t).replace(/\{([gdx])\}/g, (_, slot: string) => slots[slot] ?? "");
  }
  return error;
}

const RUN_FIELDS = [
  "device",
  "enable",
  "active",
  "by",
  "interval",
  "silence",
  "failback",
  "select",
  "interrupt",
  "bandwidth",
  "checkUrls",
  "checkStatus",
  "selectedCheckInterval",
  "tolerance",
  "idleTimeout",
  "uplink",
  "advanced",
] as const;

function runShape(tunnel: Tunnel): string {
  return JSON.stringify([
    ...RUN_FIELDS.map((field) => tunnel[field]),
    Boolean(tunnel.desyncFallback),
  ]);
}

export function restartingDevices(before: Tunnel[], after: Tunnel[]): string[] {
  const saved = new Map(before.map((tn) => [tn.id, tn]));
  const out: string[] = [];
  for (const tn of after) {
    const old = saved.get(tn.id);
    if (!old || (!old.enable && !tn.enable)) continue;
    if (runShape(old) !== runShape(tn)) out.push(tn.device);
  }
  return out;
}

const DEVICE_NAME = /^(tunvless([0-9]|[1-9][0-9])|opkgtun([0-9]|1[0-6]))$/;

export function deviceProblem(
  device: string,
  tunnels: Tunnel[],
  selfId: string,
  t: T = (key) => key,
  ifaces: readonly { id: string }[] = [],
): string | null {
  if (!DEVICE_NAME.test(device))
    return t("Device must be tunvless0 to tunvless99 or opkgtun0 to opkgtun16");
  const num = splitDevice(device).num;
  if (tunnels.some((tn) => tn.id !== selfId && splitDevice(tn.device).num === num)) {
    return t("Another tunnel uses this device");
  }
  if (device.startsWith("opkgtun") && ifaces.some((i) => i.id === device)) {
    return t("The router already has this interface");
  }
  return null;
}

export function routerWrite(saved: Tunnel | undefined, draft: Tunnel): string | null {
  if (!draft.device.startsWith("opkgtun")) return null;
  if (saved && saved.device === draft.device && saved.description === draft.description) {
    return null;
  }
  return `OpkgTun${splitDevice(draft.device).num}`;
}

export function routerName(device: string): string | null {
  return device.startsWith("opkgtun") ? `OpkgTun${splitDevice(device).num}` : null;
}

export function policiesLeaving(saved: Tunnel | undefined, draft: Tunnel | null): string | null {
  if (!saved?.routerPolicies) return null;
  if (draft && draft.routerPolicies && draft.device === saved.device) return null;
  return routerName(saved.device);
}

export const DESCRIPTION_MAX_BYTES = 63 as const;

export function descriptionProblem(text: string, t: T): string | null {
  if (/[\u0000-\u001f\u007f-\u009f]/.test(text)) return t("No control characters");
  if (new TextEncoder().encode(text).length > DESCRIPTION_MAX_BYTES) {
    return t("At most 63 bytes: 63 Latin or 31 Cyrillic letters");
  }
  return null;
}

function ttField(bytes: Uint8Array, want: number): string | null {
  let off = 0;
  let found: string | null = null;
  const varint = (): number | null => {
    if (off >= bytes.length) return null;
    const len = 1 << (bytes[off] >> 6);
    if (off + len > bytes.length) return null;
    let v = bytes[off] & 0x3f;
    for (let i = 1; i < len; i++) v = v * 256 + bytes[off + i];
    off += len;
    return v;
  };
  while (off < bytes.length) {
    const tag = varint();
    const len = varint();
    if (tag === null || len === null || len > bytes.length - off) return null;
    if (tag === want) {
      found = new TextDecoder().decode(bytes.subarray(off, off + len));
    }
    off += len;
  }
  return found;
}

function ttLinkName(link: string): string {
  const payload = link.replace(/^tt:\/\/\??/, "");
  let bytes: Uint8Array;
  try {
    const std = payload.replace(/-/g, "+").replace(/_/g, "/");
    bytes = Uint8Array.from(atob(std + "=".repeat((4 - (std.length % 4)) % 4)), (c) =>
      c.charCodeAt(0),
    );
  } catch {
    return "TrustTunnel";
  }
  const name = ttField(bytes, 0x0c);
  if (name) return name;
  const host = ttField(bytes, 0x01);
  return host ? `TrustTunnel (${host})` : "TrustTunnel";
}

export function linkName(link: string): string {
  if (link.startsWith("tt://")) return ttLinkName(link);
  const hash = link.indexOf("#");
  if (hash >= 0 && hash < link.length - 1) {
    const raw = link.slice(hash + 1);
    try {
      return decodeURIComponent(raw);
    } catch {
      return raw;
    }
  }
  const host = /^[a-z]+:\/\/(?:[^@/]*@)?(\[[^\]]*\]|[^:/?#]+)/i.exec(link);
  return host ? host[1] : link;
}

export function middleEllipsis(text: string, max: number): string {
  if (text.length <= max) return text;
  const room = Math.max(0, max - 1);
  const head = Math.ceil(room / 2);
  return `${text.slice(0, head)}…${text.slice(text.length - (room - head))}`;
}

function oneDecimal(n: number): string {
  return n.toFixed(1).replace(/\.0$/, "");
}

export function formatRate(bytesPerS: number, t: T): string {
  const bits = Math.max(0, bytesPerS) * 8;
  return bits >= 1e6
    ? t("{n} Mbit/s").replace("{n}", () => oneDecimal(bits / 1e6))
    : t("{n} Kbit/s").replace("{n}", () => oneDecimal(bits / 1e3));
}

export type NodeSpeedView = {
  main: string;
  reason: string;
  sub: string;
  tip: string;
  tone: "" | "none" | "low" | "fail";
};

export function nodeSpeedView(
  speed: TunnelNodeSpeed | undefined,
  sinceAnswer: number,
  { waits, minimum }: { waits: boolean; minimum: number },
  t: T,
): NodeSpeedView {
  if (!speed) {
    return {
      main: waits ? t("not yet") : "—",
      reason: "",
      sub: "",
      tip: waits ? t("The router has not measured this node yet") : "",
      tone: "none",
    };
  }
  const ago = agoText(speed.ageS + Math.max(0, sinceAnswer), 0, t);
  const why = speed.why ?? "";
  const reason = why && reasonText(speed.code, speed.arg, why, t);
  const tip = reason !== why ? why : "";
  const sub = t("measured {ago} ago").replace("{ago}", () => ago);
  if (speed.mbps <= 0) return { main: t("failed"), reason, sub, tip, tone: "fail" };
  const main = `${mbpsText(speed.mbps)} ${t("Mbit/s")}`;
  if (speed.mbps >= minimum) return { main, reason, sub, tip, tone: "" };
  const low = t("Below the set minimum of {n} Mbit/s").replace("{n}", String(minimum));
  return { main, reason: reason ? `${low}\n${reason}` : low, sub, tip, tone: "low" };
}

export function mbpsText(v: number | null | undefined): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "—";
  return v < 10 ? v.toFixed(1) : String(Math.round(v));
}

export function agoText(now: number, since: number, t: T): string {
  const s = Math.max(0, Math.floor(now - since));
  if (s < 60) return t("{n} s").replace("{n}", String(s));
  if (s < 3600) return t("{n} min").replace("{n}", String(Math.floor(s / 60)));
  if (s < 86400) return t("{n} h").replace("{n}", String(Math.floor(s / 3600)));
  return t("{n} d").replace("{n}", String(Math.floor(s / 86400)));
}

export function subscriptionIntervals(current: number, t: T): { value: string; label: string }[] {
  const options = [
    { value: "0", label: t("manually") },
    { value: "3600", label: t("once an hour") },
    { value: "21600", label: t("every 6 hours") },
    { value: "43200", label: t("every 12 hours") },
    { value: "86400", label: t("once a day") },
    { value: "604800", label: t("once a week") },
  ];
  if (!options.some((o) => o.value === String(current))) {
    options.push({ value: String(current), label: intervalLabel(current, t) });
  }
  return options;
}

export function subscriptionProblem(
  name: string,
  url: string,
  taken: string[],
  t: T,
): string | null {
  if (!/^[A-Za-z0-9 ._-]{1,63}$/.test(name)) {
    return t("Name: 1 to 63 Latin letters, digits, spaces, dots, _ or -");
  }
  if (taken.includes(name)) return t("Another subscription of this tunnel has this name");
  if (!/^https?:\/\/\S+$/.test(url)) return t("The URL must start with http:// or https://");
  return null;
}

export function linkProblem(link: string, t: T): string | null {
  return /^(vless|hysteria2|hy2):\/\/\S+$/.test(link) || /^tt:\/\/\??[A-Za-z0-9_-]+$/.test(link)
    ? null
    : t("One vless://, hysteria2://, hy2:// or tt:// link");
}

export function uniqueByKey<R extends { key: string }>(rows: R[]): R[] {
  const seen = new Set<string>();
  return rows.filter((row) => !seen.has(row.key) && Boolean(seen.add(row.key)));
}

const ANSWERED = "the server answered: ";

const ROUTE_REASONS: [RegExp, (t: T) => string, boolean][] = [
  [/^tunnel (\S+) is not up$/, (t) => t("tunnel {name} is not up"), false],
  [/^tunnel (\S+) is not on the router$/, (t) => t("tunnel {name} is not on the router"), false],
  [
    /^interface (\S+) is not on the router$/,
    (t) => t("interface {name} is not on the router"),
    true,
  ],
  [/^interface (\S+) is down$/, (t) => t("interface {name} is down"), true],
  [/^interface (\S+) has no gateway yet$/, (t) => t("interface {name} has no gateway yet"), true],
  [
    /^the route through (\S+) could not be set up \((.*)\)$/s,
    (t) => t("the route through {name} could not be set up ({e})"),
    false,
  ],
  [
    /^the route through (\S+) could not be written$/,
    (t) => t("the route through {name} could not be written"),
    false,
  ],
  [
    /^the route through (\S+) is not set up$/,
    (t) => t("the route through {name} is not set up"),
    false,
  ],
];

const bareName = (target: string) => target.replace(/^iface:/, "");

export function subscriptionError(
  error: string,
  t: (key: string) => string,
  name: (target: string) => string = bareName,
): string {
  if (error.startsWith(ANSWERED)) {
    return t("the server answered: {s}").replace("{s}", () => error.slice(ANSWERED.length));
  }
  if (error === "the route mark could not be set") return t("the route mark could not be set");
  if (error === "the local connection mark is not written yet") {
    return t("the local connection mark is not written yet");
  }
  const dns = dnsReason(error, t);
  if (dns !== undefined) return dns;
  for (const [pattern, text, iface] of ROUTE_REASONS) {
    const m = pattern.exec(error);
    if (!m) continue;
    const target = iface ? `iface:${m[1]}` : m[1];
    return text(t).replace(/\{(name|e)\}/g, (_, slot: string) =>
      slot === "name" ? name(target) : (m[2] ?? ""),
    );
  }
  return error;
}
