import type { Tunnel, TunnelBandwidth, TunnelBandwidthState, TunnelNodeState } from "../../types";
import { counted } from "../../utils/plural";
import { agoText } from "./tunnel-editor";
import { bandwidthWith } from "./tunnels-data";

type T = (key: string) => string;

export type SpeedMode = "off" | "throughput" | "qualify";

export const EXAMPLE_FILE = "https://speed.cloudflare.com/__down?bytes=25000000";

export function speedMode(tunnel: Tunnel): SpeedMode {
  if (!tunnel.bandwidth) return "off";
  return tunnel.bandwidth.strategy === "qualify" ? "qualify" : "throughput";
}

export function lacksTestFile(tunnel: Tunnel): boolean {
  return tunnel.bandwidth !== undefined && !tunnel.bandwidth.url.trim();
}

export function withStrategy(
  bandwidth: TunnelBandwidth | undefined,
  strategy: TunnelBandwidth["strategy"],
  minMbps: number | undefined,
): TunnelBandwidth {
  const next = { ...bandwidthWith(bandwidth?.url ?? "", bandwidth), strategy };
  delete next.minMbps;
  const min = strategy === "qualify" ? minMbps || 50 : minMbps;
  return min === undefined ? next : { ...next, minMbps: min };
}

export function minimumOf(bandwidth: TunnelBandwidth | undefined): number {
  if (bandwidth?.strategy === "qualify") return bandwidth.minMbps || 50;
  return bandwidth?.minMbps ?? 0;
}

const DAY_S = 86400;
const WATCH_S = 600;

export type SpeedPlan = {
  perRound: number;
  everyS: number;
  watchS: number;
  canWatch: boolean;
};

export function watchDefault(interval: number): number {
  return Math.min(WATCH_S, interval || WATCH_S);
}

export function speedPlan(bw: TunnelBandwidth, nodes: number, active: number): SpeedPlan | null {
  const perDay = Math.floor(bw.budgetMiB / bw.sampleMiB);
  if (!Number.isFinite(perDay) || perDay < 1) return null;
  const forWatch = Math.floor(perDay / 4);
  const spread = (count: number, share: number, least: number) =>
    Math.max(least, Math.ceil((DAY_S * count) / share));
  return {
    perRound: bw.adaptive ? perDay - forWatch : perDay,
    everyS: spread(nodes, perDay - forWatch, bw.interval),
    watchS: spread(active, forWatch, bw.selectedInterval ?? watchDefault(bw.interval)),
    canWatch: forWatch > 0,
  };
}

export function periodText(seconds: number, locale: string, t: T): string {
  const minutes = Math.round(seconds / 60);
  const hours = Math.round(seconds / 3600);
  const part = (key: string, n: number) => (n > 0 ? t(key).replace("{n}", String(n)) : "");
  if (seconds <= 120) return part("{n} s", seconds);
  if (hours < 48)
    return [part("{n} h", Math.floor(minutes / 60)), part("{n} min", minutes % 60)]
      .filter(Boolean)
      .join(" ");
  const days = counted(
    Math.floor(hours / 24),
    locale,
    t("{n} day"),
    t("{n} days (2-4)"),
    t("{n} days"),
  );
  return [days, part("{n} h", hours % 24)].filter(Boolean).join(" ");
}

export function roundText(
  bw: TunnelBandwidth,
  plan: SpeedPlan | null,
  nodes: number,
  t: T,
): string {
  if (!plan || nodes < 1) return "";
  if (nodes > plan.perRound)
    return t(
      "Nodes: {n}, measurements a day within the limit: {k}. Measuring them all takes more than a day",
    )
      .replace("{n}", String(nodes))
      .replace("{k}", String(plan.perRound));
  return t("Nodes: {n}. Measuring them all spends about {m} MiB, the first round starts at once")
    .replace("{n}", String(nodes))
    .replace("{m}", String(nodes * bw.sampleMiB));
}

const MAIN_FIELDS = ["", ".url", ".strategy", ".budgetMiB"].map((name) => `bandwidth${name}`);

export function isFineField(field: string, mode: SpeedMode): boolean {
  if (!field.startsWith("bandwidth") || MAIN_FIELDS.includes(field)) return false;
  return field !== "bandwidth.minMbps" || mode !== "qualify";
}

export type SpeedSpend = {
  percent: number;
  today: string;
  state: string;
  kind: "running" | "limit" | "none" | "idle";
};

export function speedSpend(
  now: TunnelBandwidthState,
  sampleMiB: number,
  nodes: TunnelNodeState[],
  sinceAnswer: number,
  resumesAt: string,
  t: T,
): SpeedSpend {
  const percent = Math.min(100, Math.round((now.spentMiB / now.budgetMiB) * 100));
  const today = t("Today: {spent} of {budget} MiB")
    .replace("{spent}", String(now.spentMiB))
    .replace("{budget}", String(now.budgetMiB));
  if (now.running) return { percent, today, state: t("Measuring now"), kind: "running" };
  if (now.spentMiB > 0 && now.spentMiB + sampleMiB >= now.budgetMiB) {
    const state = t("The limit is used up, measuring goes on at {time}").replace(
      "{time}",
      resumesAt,
    );
    return { percent, today, state, kind: "limit" };
  }
  const ages = nodes.flatMap((node) => (node.speed ? [node.speed.ageS] : []));
  if (ages.length === 0) return { percent, today, state: t("Nothing measured yet"), kind: "none" };
  const age = Math.min(...ages) + Math.max(0, sinceAnswer);
  const state = t("Last measured {ago} ago").replace("{ago}", () => agoText(age, 0, t));
  return { percent, today, state, kind: "idle" };
}

export function nextUtcDay(now: Date): Date {
  return new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate() + 1));
}
