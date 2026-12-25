import { splitDevice } from "../../data/iface-choices";
import type { Tunnel, TunnelBandwidth, TunnelSource } from "../../types";
import { HttpError } from "../../utils/fetcher";
import { randomId } from "../../utils/random-id";

export const MAX_TUNNELS = 16 as const;
export const OPKGTUN_MAX = 16 as const;

export type TunnelFieldError = { tunnel: string; field: string; error: string };

export type ClientTunnel = Tunnel & { key: string };

export function normalizeSource(source: Partial<TunnelSource>): TunnelSource {
  const { id, headers, fetchVia, ...rest } = source;
  return {
    ...(id ? { id } : {}),
    ...rest,
    ...(headers && Object.keys(headers).length > 0 ? { headers: { ...headers } } : {}),
    ...(fetchVia ? { fetchVia } : {}),
    kind: source.kind ?? "link",
  } as TunnelSource;
}

export function withKey(tunnel: Tunnel): ClientTunnel {
  return { ...tunnel, key: randomId() };
}

export function normalizeBandwidth(
  raw: Partial<TunnelBandwidth> | undefined,
): TunnelBandwidth | undefined {
  const url = raw?.url?.trim() ?? "";
  return url ? bandwidthWith(url, raw) : undefined;
}

export function bandwidthWith(
  url: string,
  raw: Partial<TunnelBandwidth> | undefined,
): TunnelBandwidth {
  return {
    url,
    strategy: raw?.strategy === "qualify" ? "qualify" : "throughput",
    ...(raw?.minMbps != null ? { minMbps: raw.minMbps } : {}),
    speedTolerance: raw?.speedTolerance ?? 20,
    interval: raw?.interval ?? 21600,
    timeout: raw?.timeout ?? 10,
    sampleMiB: raw?.sampleMiB ?? 8,
    confirmations: raw?.confirmations ?? 2,
    budgetMiB: raw?.budgetMiB ?? 256,
    adaptive: raw?.adaptive ?? false,
    ...(raw?.selectedInterval != null ? { selectedInterval: raw.selectedInterval } : {}),
  };
}

function plainBandwidth(raw: TunnelBandwidth | undefined): TunnelBandwidth | undefined {
  const url = raw?.url?.trim() ?? "";
  if (!url || !raw) return undefined;
  return {
    url,
    strategy: raw.strategy,
    ...(raw.minMbps != null ? { minMbps: raw.minMbps } : {}),
    speedTolerance: raw.speedTolerance,
    interval: raw.interval,
    timeout: raw.timeout,
    sampleMiB: raw.sampleMiB,
    confirmations: raw.confirmations,
    budgetMiB: raw.budgetMiB,
    adaptive: raw.adaptive,
    ...(raw.selectedInterval != null ? { selectedInterval: raw.selectedInterval } : {}),
  };
}

export function plain(tunnels: readonly Tunnel[]): Tunnel[] {
  return tunnels.map((tn) => {
    const {
      key: _key,
      id,
      device,
      description,
      enable,
      routerPolicies,
      active,
      by,
      interval,
      silence,
      failback,
      select,
      interrupt,
      bandwidth,
      ...rest
    } = tn as ClientTunnel;
    const urls = (rest.checkUrls ?? []).map((u) => u.trim()).filter(Boolean);
    const bw = plainBandwidth(bandwidth);
    const out: Tunnel = {
      id,
      device,
      description,
      enable,
      routerPolicies,
      active,
      by,
      interval,
      silence,
      failback,
      ...(select !== undefined ? { select } : {}),
      ...(interrupt !== undefined ? { interrupt } : {}),
      ...(bw ? { bandwidth: bw } : {}),
      ...rest,
      checkUrls: urls,
    };
    if (urls.length > 0 && rest.checkStatus) {
      out.checkStatus = rest.checkStatus;
    } else {
      delete out.checkStatus;
    }
    if (rest.idleTimeout != null) {
      out.idleTimeout = rest.idleTimeout;
    } else {
      delete out.idleTimeout;
    }
    return out;
  });
}

export function normalizeTunnel(raw: Partial<Tunnel>): Tunnel {
  const checkUrls = (raw.checkUrls ?? []).map((u) => u.trim()).filter(Boolean);
  const bandwidth = normalizeBandwidth(raw.bandwidth);
  return {
    id: raw.id ?? "",
    device: raw.device ?? "",
    description: raw.description ?? "",
    enable: raw.enable ?? true,
    routerPolicies: raw.routerPolicies ?? false,
    active: raw.active ?? 1,
    by: raw.by ?? "connection",
    interval: raw.interval ?? 60,
    silence: raw.silence ?? 20,
    failback: raw.failback ?? true,
    select: raw.select ?? "order",
    interrupt: raw.interrupt ?? "dead",
    ...(bandwidth ? { bandwidth } : {}),
    checkUrls,
    ...(checkUrls.length > 0 && raw.checkStatus ? { checkStatus: raw.checkStatus } : {}),
    selectedCheckInterval: raw.selectedCheckInterval ?? 0,
    tolerance: raw.tolerance ?? 50,
    ...(raw.idleTimeout != null ? { idleTimeout: raw.idleTimeout } : {}),
    desync: raw.desync ?? false,
    ...(raw.desyncFallback ? { desyncFallback: raw.desyncFallback } : {}),
    filter: raw.filter ?? "",
    filterNot: raw.filterNot ?? "",
    order: [...(raw.order ?? [])],
    exclude: [...(raw.exclude ?? [])],
    sources: (raw.sources ?? []).map(normalizeSource),
    uplink: { kind: raw.uplink?.kind ?? "auto", ref: raw.uplink?.ref ?? "" },
    advanced: {
      ca: raw.advanced?.ca ?? "",
      insecure: raw.advanced?.insecure ?? false,
      timeout: raw.advanced?.timeout ?? 8,
      kernelTcp: raw.advanced?.kernelTcp ?? false,
      fingerprint: raw.advanced?.fingerprint ?? "",
    },
    inbounds: (raw.inbounds ?? []).map((ib) => ({ ...ib })),
  };
}

export function freeDevice(
  tunnels: readonly { device: string }[],
  prefix: string = "tunvless",
  ifaces: readonly { id: string }[] = [],
): string {
  const used = new Set(tunnels.map((t) => splitDevice(t.device).num));
  const listed = new Set(ifaces.map((i) => i.id));
  const max = prefix === "opkgtun" ? OPKGTUN_MAX : 99;
  for (let n = 0; n <= max; n++) {
    if (used.has(String(n))) continue;
    if (prefix === "opkgtun" && listed.has(`opkgtun${n}`)) continue;
    return `${prefix}${n}`;
  }
  return "";
}

export function freeId(tunnels: { id: string }[]): string {
  const used = new Set(tunnels.map((t) => t.id));
  for (let n = 1; ; n++) if (!used.has(`tunnel${n}`)) return `tunnel${n}`;
}

export function defaultTunnel(existing: Tunnel[]): Tunnel {
  const tunnel = normalizeTunnel({ id: freeId(existing), device: freeDevice(existing) });
  tunnel.advanced.kernelTcp = true;
  return tunnel;
}

export function defaultDesyncTunnel(existing: Tunnel[]): Tunnel {
  return normalizeTunnel({
    id: freeId(existing),
    device: freeDevice(existing),
    desync: true,
  });
}

export function savedNotApplied(error: unknown): boolean {
  if (!(error instanceof HttpError) || error.status !== 500) return false;
  try {
    return (JSON.parse(error.message) as { error?: string }).error === "saved, but not applied";
  } catch {
    return false;
  }
}

export function fieldRefusal(error: unknown): TunnelFieldError | null {
  if (!(error instanceof HttpError) || error.status !== 400) return null;
  try {
    const body = JSON.parse(error.message) as {
      error?: string;
      field?: string | null;
      tunnel?: string | null;
    };
    return {
      tunnel: body.tunnel ?? "",
      field: body.field ?? "",
      error: body.error ?? error.message,
    };
  } catch {
    return { tunnel: "", field: "", error: error.message };
  }
}

export function probeRefusal(error: unknown, t: (key: string) => string): string {
  if (error instanceof HttpError && error.status === 409) {
    let text = "";
    try {
      text = String((JSON.parse(error.message) as { error?: string }).error ?? "");
    } catch {
      text = error.message;
    }
    return text.includes("save first")
      ? t("Save the tunnel and let it start: it is checked through its own uplink")
      : t("A check is already running");
  }
  if (error instanceof HttpError && error.status === 400) {
    return fieldRefusal(error)?.error ?? t("Request failed");
  }
  return t("Request failed");
}
