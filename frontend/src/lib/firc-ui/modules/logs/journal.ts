import type {
  BypassEvent,
  DnsEvent,
  DnsResolverSource,
  JournalEvent,
  LogEvent,
  LogLevel,
} from "../../data/events.svelte";
import type { PeerName } from "../../data/hosts.svelte";

import type { Host } from "../../utils/device-picker";

export type Source = "fircd" | "tunnels" | "dns";

export const SOURCES: Source[] = ["fircd", "tunnels", "dns"];
export const LEVELS: LogLevel[] = ["debug", "info", "warn", "error"];
export const DEFAULT_LEVELS: LogLevel[] = ["info", "warn", "error"];

export type JournalFilter = {
  sources: Set<Source>;
  levels: Set<LogLevel>;
  group: string;
};

export function sourceOf(e: JournalEvent): Source | null {
  if (e.kind === "log") return e.source === "fircd" ? "fircd" : "tunnels";
  return e.kind === "dns" ? "dns" : null;
}

export function sourceCounts(events: JournalEvent[]): Record<Source, number> {
  const out: Record<Source, number> = { fircd: 0, tunnels: 0, dns: 0 };
  for (const e of events) {
    const s = sourceOf(e);
    if (s) out[s] += 1;
  }
  return out;
}

export function compactCount(n: number, locale: string): string {
  if (n < 1000) return String(n);
  const k = n / 1000;
  const shown = k < 10 ? String(Math.round(k * 10) / 10) : String(Math.round(k));
  return `${locale === "ru" ? shown.replace(".", ",") : shown}k`;
}

export function filtersHiding(f: JournalFilter): number {
  return (
    Number(SOURCES.some((s) => !f.sources.has(s))) +
    Number(LEVELS.some((l) => !f.levels.has(l))) +
    Number(f.group !== "")
  );
}

export type GroupRef = { id: string; name: string };
export type FilterOption = { value: string; label: string };

export function groupFilterOptions(
  known: GroupRef[] | null,
  seen: GroupRef[],
  t: (s: string) => string,
): FilterOption[] {
  const out: FilterOption[] = [{ value: "", label: t("any group") }];
  const ids = new Set<string>();
  for (const g of known ?? []) {
    if (ids.has(g.id)) continue;
    ids.add(g.id);
    out.push({ value: g.id, label: g.name || g.id });
  }
  for (const g of seen) {
    if (ids.has(g.id)) continue;
    ids.add(g.id);
    const name = g.name || g.id;
    out.push({ value: g.id, label: known ? `${name} ${t("(deleted)")}` : name });
  }
  return out;
}

export function matches(e: JournalEvent, f: JournalFilter): boolean {
  const s = sourceOf(e);
  if (!s || !f.sources.has(s)) return false;
  if (e.kind === "log") {
    if (f.group) return false;
    return f.levels.has(e.level);
  }
  if (f.group && e.group?.id !== f.group) return false;
  return true;
}

export type NamedHost = Pick<Host, "mac" | "name" | "ip" | "ip6">;

export function namedHosts(list: NamedHost[], peers: PeerName[]): NamedHost[] {
  const held = new Set(list.filter((h) => h.name).flatMap((h) => [h.ip, ...h.ip6]));
  const extra = peers.filter((p) => !held.has(p.ip));
  return [...list, ...extra.map((p) => ({ mac: "", name: p.name, ip: p.ip, ip6: [] }))];
}

export function deviceNames(list: NamedHost[]): Map<string, string> {
  const names = new Map<string, string>();
  for (const h of list) {
    if (!h.name) continue;
    for (const addr of [h.ip, ...h.ip6]) if (addr) names.set(addr.toLowerCase(), h.name);
  }
  return names;
}

export function matchesQuery(
  e: JournalEvent,
  query: string,
  names: Map<string, string> = new Map(),
  shown?: (e: LogEvent) => string,
  groups?: GroupNames,
): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  if (e.kind === "log") {
    if (e.message.toLowerCase().includes(q) || e.source.toLowerCase().includes(q)) return true;
    const text = shown?.(e);
    return text !== undefined && text !== e.message && text.toLowerCase().includes(q);
  }
  const device = names.get(e.client.toLowerCase()) ?? "";
  const group = e.group ? (groups?.get(e.group.id) ?? e.group.name) : "";
  return [e.client, e.name, device, group].some((s) => s.toLowerCase().includes(q));
}

export type GroupNames = ReadonlyMap<string, string>;

function groupLabel(g: { id: string; name: string } | undefined, names?: GroupNames): string {
  return g ? `${names?.get(g.id) ?? g.name} · ` : "";
}

export function describeDns(e: DnsEvent, t: (s: string) => string, names?: GroupNames): string {
  return `${e.name} ${describeDnsTail(e, t, names)}`;
}

export function resolverNote(r: DnsResolverSource | undefined, t: (s: string) => string): string {
  switch (r) {
    case "group":
      return t("via the group's DNS");
    case "fallback_unreachable":
      return t("the group's DNS could not be reached; the common upstream answered");
    case "fallback_timeout":
      return t("the group's DNS did not answer in time; the common upstream answered");
    case "fallback_servfail":
      return t("the group's DNS answered SERVFAIL; the common upstream answered");
    case "fallback_refused":
      return t("the group's DNS refused; the common upstream answered");
    case "fallback_sink":
      return t("the group's DNS answered a sink address; the common upstream answered");
    case "health_skip":
      return t("the group's DNS is resting after failures; the common upstream answered");
    case "cache":
      return t("from the group's DNS cache");
    case "local":
      return t("answered by firc");
    default:
      return "";
  }
}

export function failureNote(r: DnsResolverSource | undefined, t: (s: string) => string): string {
  switch (r) {
    case "fallback_unreachable":
      return t("the group's DNS could not be reached");
    case "fallback_timeout":
      return t("the group's DNS did not answer in time");
    case "fallback_servfail":
      return t("the group's DNS answered SERVFAIL");
    case "fallback_refused":
      return t("the group's DNS refused");
    case "fallback_sink":
      return t("the group's DNS answered a sink address");
    case "health_skip":
      return t("the group's DNS is resting after failures");
    default:
      return resolverNote(r, t);
  }
}

function noteOf(e: DnsEvent, t: (s: string) => string): string {
  if (e.decision === "blocked" || e.decision === "https-cut") return "";
  if (e.decision === "hosts") {
    return e.resolver === "upstream" ? t("the alias was resolved by the common DNS") : "";
  }
  return resolverNote(e.resolver, t);
}

export function describeDnsTail(e: DnsEvent, t: (s: string) => string, names?: GroupNames): string {
  const note = noteOf(e, t);
  const tail = decisionTail(e, t, names);
  return note ? `${tail} · ${note}` : tail;
}

export function blockedPart(e: DnsEvent, t: (s: string) => string): string | null {
  if (e.decision !== "blocked") return null;
  const code =
    e.rcode !== "NOERROR"
      ? e.rcode
      : e.qtype === "A"
        ? "0.0.0.0"
        : e.qtype === "AAAA"
          ? "::"
          : t("no records");
  return t("blocked: {code}").replace("{code}", () => code);
}

function decisionTail(e: DnsEvent, t: (s: string) => string, names?: GroupNames): string {
  const head = `${e.qtype} →`;
  const group = groupLabel(e.group, names);
  switch (e.decision) {
    case "issued": {
      if (e.fake === undefined) {
        return `${head} ${group}${t("issued, but no address of this family in the answer")}`;
      }
      const reals = e.reals.length ? ` (${e.reals.join(", ")})` : "";
      return `${head} ${group}${t("issued")} ${e.fake}${reals}`;
    }
    case "no-match":
      return `${head} ${t("no group, answered as is")}`;
    case "not-covered":
      return `${head} ${group}${t("this client is not in the group's devices")}`;
    case "pool-refused":
      return `${head} ${group}${t("pool refused, answered")} ${e.fake ?? ""}`;
    case "passed":
      if (e.rcode !== "NOERROR") return `${head} ${group}${t("passed")}, ${e.rcode}`;
      if (e.group && (e.qtype === "HTTPS" || e.qtype === "SVCB"))
        return `${head} ${group}${t("address hints removed")}`;
      return `${head} ${group}${t("passed, no address in the answer")}`;
    case "blocked":
      return `${head} ${group}${blockedPart(e, t)}`;
    case "dns-only":
      if (e.rcode !== "NOERROR") return `${head} ${group}${t("dns only")}, ${e.rcode}`;
      return `${head} ${group}${t("dns only")}`;
    case "hosts": {
      const reals = e.reals.length ? ` ${e.reals.join(", ")}` : "";
      const rcode = e.rcode !== "NOERROR" ? `, ${e.rcode}` : "";
      return `${head} ${group}${t("own answer")}${reals}${rcode}`;
    }
    case "https-cut":
      return `${head} ${group}${t("HTTPS stripped")}`;
  }
}

function describeBypassLast(
  e: BypassEvent,
  t: (s: string) => string,
  stamp: (at: number) => string,
): string {
  if (!e.last)
    return t("firc remembers no question from this address (it keeps 30 minutes at most)");
  const at = stamp(e.last.at);
  if (e.last.decision === "issued" && e.last.fake !== undefined) {
    return `${t("firc issued")} ${e.last.fake} ${t("at")} ${at}` + t(", the client did not use it");
  }
  if (e.last.decision === "issued") {
    return `${t("firc issued, but no address of this family")} ${t("at")} ${at}`;
  }
  return `${t("firc answered")} ${e.last.decision} ${t("at")} ${at}`;
}

export function describeBypassTail(
  e: BypassEvent,
  t: (s: string) => string,
  stamp: (at: number) => string,
  names?: GroupNames,
): string {
  const port = e.port !== undefined ? `:${e.port}` : "";
  const group = groupLabel(e.group, names);
  const how = e.how === "addr" ? t("by address") : t("by SNI");
  const times = e.repeats > 0 ? ` (×${e.repeats})` : "";
  return `→ ${e.dst}${port}/${e.proto} · ${group}${how} · ${describeBypassLast(e, t, stamp)}${times}`;
}

const RESOLVER_PREFIX = 'group resolver: group "';
const RESOLVER_GROUP = String.raw`^group resolver: group "(?<name>.*)" \((?<id>[0-9a-f]{8})\): `;

const RESOLVER_LINES: [RegExp, (t: (s: string) => string) => string][] = [
  [
    new RegExp(
      String.raw`${RESOLVER_GROUP}(?<n>\d+) consecutive failures, the group's names go to the common upstream until one query every (?<s>\d+) s finds it answering$`,
    ),
    (t) =>
      t(
        "the group's DNS is not answering (failures in a row: {n}), the common upstream answers. firc checks it every {s} s.",
      ),
  ],
  [
    new RegExp(String.raw`${RESOLVER_GROUP}the probe failed; resting another (?<s>\d+) s$`),
    (t) => t("the group's DNS failed the check, it rests another {s} s"),
  ],
  [
    new RegExp(
      String.raw`${RESOLVER_GROUP}answering again; the group's names go (?:through its tunnel|to its resolver)$`,
    ),
    (t) => t("the group's DNS answers again, the group's names go through it"),
  ],
];

type Fill = Record<string, string>;

const LOG_LINES: [RegExp, (t: (s: string) => string) => string][] = [
  [
    /^the interface check cannot run: the check's host (?<h>\S+) does not resolve through (?<u>\S+): (?<e>.+)$/,
    (t) =>
      t("the interface check cannot run: the check's host {h} does not resolve through {u}: {e}"),
  ],
  [/^the interface check cannot run: (?<e>.+)$/, (t) => t("the interface check cannot run: {e}")],
  [
    /^the interface check fails, even through the WAN: (?<e>.+)$/,
    (t) => t("the interface check fails, even through the WAN: {e}"),
  ],
  [/^cannot check (?<n>.+?): (?<e>.+)$/, (t) => t("cannot check {n}: {e}")],
  [/^interface (?<i>\S+) is dead: (?<e>.+)$/, (t) => t("interface {i} is dead: {e}")],
  [/^interface (?<i>\S+) is alive$/, (t) => t("interface {i} is alive")],
  [
    /^interface (?<i>\S+) cannot be checked: its check route: (?<e>.+)$/,
    (t) => t("interface {i} cannot be checked: its check route: {e}"),
  ],
  [
    /^group (?<g>.+) moved back from (?<a>\S+) to (?<b>\S+)$/,
    (t) => t("group {g} moved back from {a} to {b}"),
  ],
  [
    /^group (?<g>.+) moved from (?<a>\S+) to (?<b>\S+): (?<e>.+)$/,
    (t) => t("group {g} moved from {a} to {b}: {e}"),
  ],
  [/^group (?<g>.+) is back on (?<a>\S+)$/, (t) => t("group {g} is back on {a}")],
  [
    /^group (?<g>.+): the move to (?<a>\S+) failed: (?<e>.+)$/,
    (t) => t("group {g}: the move to {a} failed: {e}"),
  ],
  [
    /^the interface check: recovered after (?<n>\d+) failures? over (?<d>\d+ (?:s|min))$/,
    (t) => t("the interface check: recovered after {n} failures over {d}"),
  ],
  [
    /^interface (?<i>\S+): recovered after (?<n>\d+) failures? over (?<d>\d+ (?:s|min))$/,
    (t) => t("interface {i}: recovered after {n} failures over {d}"),
  ],
];

const REPEATS: [RegExp, (t: (s: string) => string) => string][] = [
  [
    / \(still failing, (?<n>\d+) times for (?<d>\d+ (?:s|min))\)$/,
    (t) => t("(still failing, {n} times for {d})"),
  ],
  [/ \((?<n>\d+) more since the last\)$/, (t) => t("({n} more since the last)")],
];

function fill(text: string, m: Fill, t: (s: string) => string): string {
  return text.replace(/\{(\w)\}/g, (_, k: string) => {
    const v = m[k] ?? "";
    if (k === "e" && v === "timeout") return t("timeout");
    if (k === "d") return v.replace(/ min$/, ` ${t("min")}`).replace(/ s$/, ` ${t("s")}`);
    return v;
  });
}

function describePlain(message: string, t: (s: string) => string): string {
  let body = message;
  let tail = "";
  for (const [re, text] of REPEATS) {
    const m = re.exec(body);
    if (!m) continue;
    body = body.slice(0, m.index);
    tail = ` ${fill(text(t), m.groups ?? {}, t)}`;
    break;
  }
  for (const [re, text] of LOG_LINES) {
    const m = re.exec(body)?.groups;
    if (m) return fill(text(t), m, t) + tail;
  }
  return message;
}

export function describeLog(e: LogEvent, t: (s: string) => string, names?: GroupNames): string {
  if (!e.message.startsWith(RESOLVER_PREFIX)) return describePlain(e.message, t);
  for (const [re, text] of RESOLVER_LINES) {
    const m = re.exec(e.message)?.groups;
    if (!m) continue;
    const group = names?.get(m.id) ?? (m.name || m.id);
    return `${group} · ${text(t).replace(/\{(\w)\}/g, (_, k: string) => m[k] ?? "")}`;
  }
  return e.message;
}

export type LogToken = { text: string; kind?: "ip" | "name" };

const LOG_TOKEN =
  /(?<![\w.:/-])(?:((?:\d{1,3}\.){3}\d{1,3}(?:\/\d{1,2})?(?::\d{1,5})?)|([0-9a-f]{0,4}(?::[0-9a-f]{0,4}){2,7}(?:(?<=:)(?:\d{1,3}\.){3}\d{1,3})?(?:\/\d{1,3})?)|((?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+([a-z]{2,63})))(?![\w-]|\.\d)/gi;
const FILE_SUFFIX = new Set([
  "bin",
  "conf",
  "desync",
  "gz",
  "info",
  "ipk",
  "json",
  "lock",
  "log",
  "sh",
  "sock",
  "srs",
  "state",
  "txt",
  "yaml",
  "yml",
]);

function tokenKind(match: RegExpExecArray): LogToken["kind"] {
  if (match[1]) return "ip";
  if (match[2]) {
    const colons = match[2].split(":").length - 1;
    return match[2].includes("::") || colons >= 5 ? "ip" : undefined;
  }
  return FILE_SUFFIX.has(match[4].toLowerCase()) ? undefined : "name";
}

export function logTokens(text: string): LogToken[] {
  const out: LogToken[] = [];
  let plain = "";
  let at = 0;
  for (const match of text.matchAll(LOG_TOKEN)) {
    const kind = tokenKind(match);
    if (!kind) continue;
    plain += text.slice(at, match.index);
    if (plain) out.push({ text: plain });
    plain = "";
    out.push({ text: match[0], kind });
    at = match.index + match[0].length;
  }
  plain += text.slice(at);
  if (plain) out.push({ text: plain });
  return out;
}
