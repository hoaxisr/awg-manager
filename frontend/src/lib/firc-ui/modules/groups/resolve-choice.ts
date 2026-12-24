import type { DnsResolverSource } from "../../data/events.svelte";

import { answersItself, BLOCK, DNS } from "../../data/iface-choices";
import {
  DEFAULT_RESOLVE,
  type BlockAnswer,
  type GroupResolve,
  type GroupResolver,
  type SystemResolvers,
} from "../../types";
import type { ResolverListProblem } from "../../utils/resolver-validators";
import { failureNote, resolverNote } from "../logs/journal";
import { ifaceList, isHostsGroup } from "./iface-list";
import { clockMinutes } from "./live-state";

export type DnsMode = "auto" | "own" | "off";

export const WELL_KNOWN_RESOLVERS = ["1.1.1.1", "8.8.8.8", "9.9.9.9"];

export const DESYNC_DOH = ["https://1.1.1.1/dns-query", "https://8.8.8.8/dns-query"];

export function modeOf(r: GroupResolve | undefined): DnsMode {
  if (r && !r.tunnel) return "off";
  if (r && r.server !== "") return "own";
  return "auto";
}

/* "off" and "auto" carry no server: the choice is the whole setting. */
export function resolveOf(mode: DnsMode, server: string): GroupResolve {
  if (mode === "off") return { tunnel: false, server: "" };
  if (mode === "own") return { tunnel: true, server: server.trim() };
  return { tunnel: true, server: "" };
}

export function hasGroupResolver(group: {
  interface: string | string[];
  resolve?: object;
}): boolean {
  if (group.interface === DNS) return true;
  return (
    !ifaceList(group).some(answersItself) &&
    (group.resolve as Partial<GroupResolve> | undefined)?.tunnel !== false
  );
}

export function noFallback(
  group: { interface: string | string[]; resolve?: GroupResolve } | undefined,
): boolean {
  return group !== undefined && hasGroupResolver(group) && group.resolve?.fallback === false;
}

export function sharedResolve(
  groups: readonly { interface: string | string[]; resolve: GroupResolve }[],
): GroupResolve | null {
  const open = groups.filter((g) => !ifaceList(g).some(answersItself));
  if (open.length === 0) return null;
  const { tunnel, server } = open[0].resolve;
  const same = open.every((g) => g.resolve.tunnel === tunnel && g.resolve.server === server);
  return same ? { tunnel, server } : null;
}

export function serverProblemText(
  check: { problem: ResolverListProblem; entry: string } | null,
  raw: string,
  t: (k: string) => string,
): string {
  const problem = check?.problem ?? null;
  const entry = check?.entry ?? "";
  const named = (text: string) => (raw.includes(",") ? `${entry}: ${text}` : text);
  if (problem === "port") return named(t("The port must be between 1 and 65535"));
  if (problem === "sink")
    return named(t("This address cannot be a DNS server (0.0.0.0, 127.x, ::, ::1)"));
  if (problem === "mapped") return named(t("Write the IPv4 address itself"));
  if (problem === "url")
    return named(t("A link must look like https://host/path or tls://host[:port][#sni]"));
  if (problem === "duplicate") return t("{entry} is written twice").replace("{entry}", entry);
  if (problem === "too-many") return t("At most four servers");
  if (problem === "syntax" && entry.includes(" "))
    return named(t("Separate the servers with commas"));
  if (problem === "syntax" || problem === "empty")
    return t(
      "One to four servers separated by commas: address, address:port, [IPv6]:port, https://host/path or tls://host[:port][#sni]",
    );
  return "";
}

export function firmwareServersFor(list: SystemResolvers["resolvers"], iface: string): string[] {
  return list.find((r) => r.interface === iface)?.servers ?? [];
}

export function serverSuggestions(list: SystemResolvers["resolvers"]): string[] {
  const out: string[] = [];
  for (const s of [...list.flatMap((r) => r.servers), ...WELL_KNOWN_RESOLVERS]) {
    if (!out.includes(s)) out.push(s);
  }
  return out;
}

export function isSavedAutoUnchanged(
  group: { interface: string | string[]; resolve: GroupResolve } | null | undefined,
  dialogMode: "create" | "edit",
  selectedInterface: string,
  dnsMode: DnsMode,
): boolean {
  if (dialogMode !== "edit" || !group) return false;
  if (modeOf(group.resolve) !== "auto") return false;
  if (selectedInterface !== ifaceList(group)[0]) return false;
  return dnsMode === "auto";
}

export function autoEffectiveServers(params: {
  isEditingSavedAuto: boolean;
  resolver: GroupResolver | undefined;
  firmwareServers: string[];
  desync?: boolean;
}): string[] {
  const { isEditingSavedAuto, resolver, firmwareServers, desync = false } = params;
  const saved = resolver?.source === "firmware" || resolver?.source === "desync-default";
  if (isEditingSavedAuto && saved) return resolver.servers;
  return desync ? DESYNC_DOH : firmwareServers;
}

export function submittedResolve(
  iface: string,
  original: GroupResolve | undefined,
  mode: DnsMode,
  server: string,
  fallbackOn = true,
): GroupResolve {
  if (iface === DNS) return { tunnel: true, server: server.trim(), fallback: fallbackOn };
  if (answersItself(iface)) return original ?? DEFAULT_RESOLVE();
  const resolve = resolveOf(mode, server);
  return resolve.tunnel ? { ...resolve, fallback: fallbackOn } : resolve;
}

const BLOCK_CODE: Record<BlockAnswer, string> = {
  null: "0.0.0.0",
  nxdomain: "NXDOMAIN",
  refused: "REFUSED",
};

export function blockCode(answer: BlockAnswer | undefined): string {
  return BLOCK_CODE[answer ?? "null"];
}

export function resolverTag(
  group:
    | {
        interface: string | string[];
        block?: BlockAnswer;
        resolve?: GroupResolve;
        resolver?: GroupResolver;
      }
    | undefined,
  t: (s: string) => string,
  pending = false,
): string | null {
  if (group?.interface === BLOCK) {
    return t("DNS: blocking · {code}").replace("{code}", blockCode(group.block));
  }
  if (group && isHostsGroup(group)) return t("DNS: own answers");
  if (pending && group?.resolve && !ifaceList(group).some(answersItself)) {
    const mode = modeOf(group.resolve);
    if (mode === "off") return t("DNS: not through the tunnel");
    if (mode === "auto") return `${t("DNS")}: ${t("Through the tunnel — automatic")}`;
    return `${t("DNS")} ${group.resolve.server
      .split(",")
      .map((s) => s.trim())
      .join(", ")}`;
  }
  const r = group?.resolver;
  if (group?.interface === DNS) {
    const servers = r?.servers.length ? r.servers.join(", ") : (group.resolve?.server ?? "");
    return servers === "" ? null : `${t("DNS")} ${servers}`;
  }
  if (!r) return null;
  if (r.source === "off") return t("DNS: not through the tunnel");
  if (r.servers.length === 0)
    return noFallback(group) ? t("DNS: no resolver — SERVFAIL") : t("DNS: common upstream");
  return `${t("DNS")} ${r.servers.join(", ")}`;
}

export type HealthTag = { kind: "amber" | "red"; text: string; tip: string };

export function healthTag(
  r: GroupResolver | undefined,
  t: (s: string) => string,
  withoutFallback = false,
): HealthTag | null {
  if (!r || r.source === "off") return null;
  const h = r.health;
  const open = t("Click to open the group's journal.");
  if (h.resting) {
    const since = t(
      "Since {time} the group's DNS is not answering, the common upstream answers. firc checks it every 30 s.",
    );
    return {
      kind: "red",
      text: t("The group's DNS is not answering"),
      tip: `${since.replace("{time}", clockMinutes(h.since))} ${open}`,
    };
  }
  if (h.fallbacks <= 0) return null;
  const note = withoutFallback
    ? failureNote(h.reason as DnsResolverSource, t)
    : resolverNote(h.reason as DnsResolverSource, t);
  return {
    kind: "amber",
    text: t("The group's DNS is failing: {fallbacks} of {total} in {minutes} min")
      .replace("{fallbacks}", String(h.fallbacks))
      .replace("{total}", String(h.total))
      .replace("{minutes}", String(Math.round(h.window / 60))),
    tip: `${t("Last failure at {time}: {note}.").replace("{time}", clockMinutes(h.last)).replace("{note}", note)} ${open}`,
  };
}

export function desyncHintText(mode: DnsMode, t: (s: string) => string): string {
  if (mode === "off")
    return t(
      "The group's names go to the common DNS, not to the default DoH: the provider's resolver may answer blocked names with its block page.",
    );
  return t(
    "While the group goes through a desync tunnel, its names are asked of the default DoH ({servers}) through the tunnel unless you set a server of your own. A plain resolver may return the provider's block page instead of the site.",
  ).replace("{servers}", DESYNC_DOH.join(", "));
}

export function autoEffectiveLine(
  params: Parameters<typeof autoEffectiveServers>[0],
  t: (s: string) => string,
  fallbackOn = true,
): string {
  const servers = autoEffectiveServers(params);
  if (servers.length > 0) return servers.join(", ");
  const idle =
    params.desync || (params.isEditingSavedAuto && params.resolver?.source === "desync-default");
  if (!fallbackOn)
    return idle
      ? t("the DoH default is not in use right now — SERVFAIL")
      : t("the firmware has no DNS for this interface — SERVFAIL");
  return idle
    ? t("the DoH default is not in use right now — common upstream")
    : t("the firmware has no DNS for this interface — common upstream");
}
