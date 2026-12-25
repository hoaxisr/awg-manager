import {
  array,
  boolean,
  fallback,
  length,
  nullable,
  number,
  object,
  optional,
  parse,
  picklist,
  pipe,
  regex,
  string,
  union,
  type InferOutput,
} from "valibot";

import { randomId } from "./utils/random-id";

declare global {
  interface WindowEventMap {
    overlay: CustomEvent<{
      content: string;
      type: "show" | "hide";
    }>;

    toast: CustomEvent<{
      content: string;
      type: "info" | "success" | "error" | "warning";
    }>;
  }
}

export function parseConfig(json: string): Config {
  return configFrom(JSON.parse(json));
}

export function configFrom(value: unknown): Config {
  return parse(ConfigSchema, value);
}

export const RuleStrategySchema = object({
  tcp: optional(string()),
  quic: optional(string()),
});
export type RuleStrategy = InferOutput<typeof RuleStrategySchema>;

export const RuleSchema = object({
  enable: fallback(boolean(), true),
  /* A function, not a value: a value would give every record the same id. */
  id: fallback(pipe(string(), length(8), regex(/^[0-9a-f]{8}/)), () => randomId()),
  rule: string(),
  type: fallback(string(), "namespace"),
  proto: fallback(optional(picklist(["tcp", "udp"])), undefined),
  ports: fallback(optional(string()), undefined),
  answer: fallback(optional(string()), undefined),
  comment: fallback(optional(string()), undefined),
  autolist: fallback(optional(string()), undefined),
  autolistByDomain: fallback(optional(boolean()), undefined),
  strategy: fallback(optional(RuleStrategySchema), undefined),
  strategyError: fallback(optional(string()), undefined),
});
export type Rule = InferOutput<typeof RuleSchema>;

export type StrategyPart = { kind: string; arg: string };

export type StrategyNote = { code: string; arg: string };

export type StrategyStats = { tried: number; won: number; names: string[] };

export type StrategyProto = "tcp" | "quic";

export type StrategyRow = {
  id: string;
  kind: "none" | "golden" | "silver" | "user" | "quic";
  proto?: StrategyProto;
  name: string;
  text: string;
  notes?: StrategyNote[];
  error?: string;
  code?: string;
  arg?: string;
  parts?: StrategyPart[];
  groups?: string[];
  stats?: StrategyStats;
};

export type StrategiesRes = { strategies: StrategyRow[]; running: boolean };

export type StrategyFile = { name: string; size: number; at: number; usedBy: string[] };

export type StrategyFilesRes = { files: StrategyFile[] };

export type StrategyFound = {
  n: number;
  state: "ok" | "file" | "refused" | "known";
  proto: StrategyProto;
  name: string;
  text: string;
  parts: StrategyPart[];
  notes?: StrategyNote[];
  code?: string;
  arg?: string;
  error?: string;
  same?: string;
  file?: { name: string; at: number };
};

export type StrategyParseRes = { found: StrategyFound[]; free: number; freeQuic: number };

export type StrategyCheckBase = {
  state: "wait" | "closed" | "open" | "silent" | "unsent" | "no_address" | "no_dns";
  opened: number;
  tried: number;
};

export type StrategyCheckSite = { host: string } & Partial<
  Record<StrategyProto, StrategyCheckBase>
>;

export type StrategyCheckCell = {
  state: "wait" | "run" | "end" | "unsent" | "noconn";
  opened: number;
  tried: number;
};

export type StrategyCheckRes = {
  id: number;
  state: "idle" | "running" | "done" | "stopped" | "timeout" | "failed" | "uplink_changed";
  mode: "check" | "find";
  end?: "none" | "enough" | "turned" | "silent" | "unsent";
  found?: number;
  done: number;
  total: number;
  leftS: number;
  sites: StrategyCheckSite[];
  pick: number[];
  rows: { n: number; proto: StrategyProto; cells: StrategyCheckCell[] }[];
};

export type StrategySet = "quick" | "full";

export type StrategyFind = {
  text: string;
  parts: StrategyPart[];
  name: string;
  family: number;
  opened: number;
  tried: number;
  ms: number;
  same?: string;
};

export type StrategyFindsRes = {
  id: number;
  site: string;
  set: StrategySet | "";
  found: StrategyFind[];
};

export function ruleTakesPorts(type: string): boolean {
  return type === "subnet" || type === "subnet6";
}

export const DeviceSelectorSchema = object({
  allow: fallback(array(string()), []),
  deny: fallback(array(string()), []),
});
export type DeviceSelector = InferOutput<typeof DeviceSelectorSchema>;

export const ListRuleSchema = object({
  enable: fallback(boolean(), true),
  id: fallback(pipe(string(), length(8), regex(/^[0-9a-f]{8}/)), () => randomId()),
  rule: string(),
  type: fallback(string(), "namespace"),
  proto: fallback(optional(string()), undefined),
  ports: fallback(optional(string()), undefined),
  answer: fallback(optional(string()), undefined),
});
export type ListRule = InferOutput<typeof ListRuleSchema>;

export const SyncStateSchema = object({
  state: fallback(picklist(["idle", "queued", "fetching", "error"]), "idle"),
  error: fallback(string(), ""),
  lastCheck: fallback(number(), 0),
  cachedAt: fallback(number(), 0),
});
export type SyncState = InferOutput<typeof SyncStateSchema>;

export const syncIdle = (): SyncState => ({ state: "idle", error: "", lastCheck: 0, cachedAt: 0 });

export const GroupListSchema = object({
  id: fallback(pipe(string(), length(8), regex(/^[0-9a-f]{8}/)), () => randomId()),
  url: fallback(string(), ""),
  savedUrl: optional(string()),
  interval: fallback(optional(number()), 86400),
  fetchVia: fallback(string(), "wan"),
  lastUpdate: fallback(optional(number()), 0),
  rulesTotal: fallback(number(), 0),
  unanswered: fallback(optional(number()), undefined),
  sync: fallback(SyncStateSchema, syncIdle),
});
export type GroupList = InferOutput<typeof GroupListSchema>;

export const DEFAULT_RESOLVE = (): GroupResolve => ({ tunnel: true, server: "" });

export const GroupResolveSchema = object({
  tunnel: fallback(boolean(), true),
  server: fallback(string(), ""),
  fallback: optional(boolean()),
});
export type GroupResolve = InferOutput<typeof GroupResolveSchema>;

export const GroupResolverHealthSchema = object({
  window: fallback(number(), 600),
  total: fallback(number(), 0),
  fallbacks: fallback(number(), 0),
  last: fallback(number(), 0),
  reason: fallback(string(), ""),
  resting: fallback(boolean(), false),
  since: fallback(number(), 0),
});
export type GroupResolverHealth = InferOutput<typeof GroupResolverHealthSchema>;

const NO_HEALTH = (): GroupResolverHealth => ({
  window: 600,
  total: 0,
  fallbacks: 0,
  last: 0,
  reason: "",
  resting: false,
  since: 0,
});

export const GroupResolverSchema = object({
  source: fallback(picklist(["group", "firmware", "desync-default", "none", "off"]), "none"),
  servers: fallback(array(string()), []),
  health: fallback(GroupResolverHealthSchema, NO_HEALTH),
});
export type GroupResolver = InferOutput<typeof GroupResolverSchema>;

export type SystemResolvers = {
  resolvers: { interface: string; servers: string[] }[];
};

export const BLOCK_ANSWERS = ["null", "nxdomain", "refused"] as const;
export type BlockAnswer = (typeof BLOCK_ANSWERS)[number];

export const GroupSchema = object({
  id: fallback(pipe(string(), length(8), regex(/^[0-9a-f]{8}/)), () => randomId()),
  name: fallback(string(), ""),
  interface: union([string(), array(string())]),
  enable: fallback(boolean(), true),
  devices: fallback(DeviceSelectorSchema, { allow: [], deny: [] }),
  rules: array(RuleSchema),
  lists: fallback(array(GroupListSchema), []),
  resolve: fallback(GroupResolveSchema, DEFAULT_RESOLVE),
  resolver: optional(GroupResolverSchema),
  cloudflare: fallback(boolean(), false),
  check: optional(string()),
  block: optional(fallback(picklist(BLOCK_ANSWERS), "null")),
  icon: fallback(optional(pipe(string(), regex(/^[A-Za-z0-9._+&!-]{1,64}$/))), undefined),
});
export type Group = InferOutput<typeof GroupSchema>;

export const ConfigSchema = object({
  groups: array(GroupSchema),
});
export type Config = InferOutput<typeof ConfigSchema>;

export const RULE_TYPES = [
  { value: "namespace", label: "Namespace" },
  { value: "wildcard", label: "Wildcard" },
  { value: "regex", label: "Regex" },
  { value: "domain", label: "Domain" },
  { value: "subnet", label: "IPv4 subnet" },
  { value: "subnet6", label: "IPv6 subnet" },
];

export type IfaceRole = "tunnel" | "wan" | "lan" | "other";

export type Interfaces = {
  interfaces: {
    id: string;
    name?: string;
    ndmsName?: string;
    role?: IfaceRole;
  }[];
};

export type TunnelUplink = { kind: "auto" | "iface" | "tunnel"; ref: string };

export type TunnelSource = {
  id: string;
  kind: "link" | "subscription";
  link?: string;
  name?: string;
  url?: string;
  interval?: number;
  headers?: Record<string, string>;
  fetchVia?: string;
};

export type TunnelHeader = { name: string; value: string };

export type TunnelHeadersRes = { headers: TunnelHeader[] };

export type TunnelAdvanced = {
  ca: string;
  insecure: boolean;
  timeout: number;
  kernelTcp: boolean;
  fingerprint: "" | "chrome" | "firefox";
};

export type TunnelInbound = {
  port: number;
  listen: string;
  node: string;
  user: string;
  password: string;
};

export type TunnelInboundState = {
  port: number;
  state: "up" | "busy" | "no-node" | "no-address" | "not-lan" | "starting" | "off";
  why: string;
  rxBps: number;
  txBps: number;
};

export type TunnelBandwidth = {
  url: string;
  strategy: "throughput" | "qualify";
  minMbps?: number;
  speedTolerance: number;
  interval: number;
  timeout: number;
  sampleMiB: number;
  confirmations: number;
  budgetMiB: number;
  adaptive: boolean;
  selectedInterval?: number;
};

export type Tunnel = {
  id: string;
  device: string;
  description: string;
  enable: boolean;
  routerPolicies: boolean;
  active: number;
  by: "connection" | "site" | "site-client";
  interval: number;
  silence: number;
  failback: boolean;
  select?: "order" | "latency";
  interrupt?: "off" | "dead" | "degraded" | "all";
  bandwidth?: TunnelBandwidth;
  checkUrls?: string[];
  checkStatus?: string;
  selectedCheckInterval?: number;
  tolerance?: number;
  idleTimeout?: number;
  desync: boolean;
  desyncFallback?: string;
  filter: string;
  filterNot: string;
  order: string[];
  exclude: string[];
  sources: TunnelSource[];
  uplink: TunnelUplink;
  advanced: TunnelAdvanced;
  inbounds: TunnelInbound[];
};

export type DesyncGroup = { id: string; name: string; keys: string[] };

export type DesyncKey = {
  key: string;
  strategy: string;
  wins: number;
  losses: number;
  at: number;
  proto: "tcp" | "quic";
  closed: boolean;
  via?: "desync" | "fallback";
  learning?: boolean;
  retryAt?: number;
};

export type TunnelsRes = { tunnels: Tunnel[]; restarted?: string[]; updated?: string[] };

export type TunnelError = { error: string; field?: string | null; tunnel?: string | null };

export type TunnelStatus =
  | "off"
  | "starting"
  | "up"
  | "no_node"
  | "backoff"
  | "bad_config"
  | "waiting"
  | "uplink_down"
  | "router";

export type TunnelRouterPolicies = {
  state: "off" | "on" | "failed";
  error: string;
};

export type TunnelRouter = {
  name: string;
  state: "pending" | "ready" | "failed" | "foreign";
  saved: boolean;
  error: string;
  policies?: TunnelRouterPolicies;
};

export type NodeFailCode =
  | "dns"
  | "tcp_refused"
  | "tcp_unreachable"
  | "tcp_timeout"
  | "tls_timeout"
  | "tls_closed"
  | "cert_chain"
  | "cert_pin"
  | "decoy"
  | "upgrade_status"
  | "upgrade_timeout"
  | "upgrade"
  | "h2_refused"
  | "h2_status"
  | "venc_keys"
  | "vless_no_data"
  | "hy2_no_answer"
  | "hy2_auth"
  | "hy2_auth_timeout"
  | "quic_closed"
  | "tt_auth"
  | "tt_connect_timeout"
  | "target_unreachable"
  | "target_no_data"
  | "check_url"
  | "check_url_not_http"
  | "check_url_no_tls"
  | "closed"
  | "bad_link"
  | "unproven"
  | "probe_timeout"
  | "tls"
  | "h2"
  | "finalmask"
  | "venc"
  | "quic"
  | "local"
  | "bw_status"
  | "bw_limited"
  | "bw_no_answer"
  | "bw_incomplete"
  | "bw_failed"
  | "bw_tls"
  | "other";

export type TunnelNodeCheck = {
  ok: boolean;
  handshakeMs: number | null;
  firstByteMs: number | null;
  at: number;
  ageS: number;
  why?: string;
  code?: NodeFailCode | string;
  arg?: string;
};

export type TunnelNodeSpeed = {
  mbps: number;
  admitted: boolean;
  measuredAt: number;
  ageS: number;
  why?: string;
  code?: NodeFailCode | string;
  arg?: string;
};

export type TunnelBandwidthState = {
  running: boolean;
  mode: string;
  spentMiB: number;
  budgetMiB: number;
};

export type TunnelNodeState = {
  key: string;
  name: string;
  source: string;
  state: "active" | "down" | "reserve" | "excluded" | "skipped";
  since: number;
  skipReason?: string;
  check?: TunnelNodeCheck | null;
  v6?: boolean;
  speed?: TunnelNodeSpeed;
};

export type TunnelSubUsage = {
  used: number;
  total: number;
  expire: number;
};

export type TunnelSubState = {
  name: string;
  nodes: number;
  fetching: boolean;
  lastOk: number;
  lastTry: number;
  error: string;
  usage?: TunnelSubUsage | null;
};

export type TunnelState = {
  id: string;
  device: string;
  enable: boolean;
  status: TunnelStatus;
  since: number;
  backoffS: number;
  lastExit: number;
  uplinkOk: boolean;
  tcpPort: number;
  tcpSkipped: string[];
  tcpOff: "" | "acl" | "kernel" | "refused";
  active: string[];
  groups: string[];
  nodes: TunnelNodeState[];
  bandwidth?: TunnelBandwidthState;
  subscriptions: TunnelSubState[];
  rxBps: number;
  txBps: number;
  inbounds: TunnelInboundState[];
  desyncKeys?: number;
  fallback?: { target: string; up: boolean };
  why?: string;
  router?: TunnelRouter;
};

export type TunnelPreviewRow = {
  key: string;
  name: string;
  source: string;
  isNew: boolean;
  excluded: boolean;
  overCap: boolean;
  skipReason?: string;
  speed?: TunnelSpeed;
};

export type TunnelSpeed = {
  down: number | null;
  up: number | null;
  downWhy: string;
  upWhy: string;
  at: number;
  server: string;
  ports: string;
};

export type TunnelSpeedPhase = "preparing" | "download" | "upload" | "finishing";

export type TunnelSpeedState = {
  iperf3: boolean;
  running: { tunnel: string; key: string; phase: TunnelSpeedPhase } | null;
};

export type TunnelPreview = {
  total: number;
  matched: number;
  nodes: TunnelPreviewRow[];
  subscriptions: { name: string; cached: boolean }[];
};

export type TunnelProbeRow = {
  key: string;
  ok: boolean;
  why: string;
  handshakeMs: number | null;
  firstByteMs: number | null;
  code?: NodeFailCode | string;
  arg?: string;
};

export type AutolistWhy = "no-answer" | "reset" | "freeze" | "no-connect";

export type AutolistCandidateState = "candidate" | "checking" | "added" | "off";

export type AutolistCandidate = {
  domain: string;
  host: string;
  why: string;
  fails: number;
  clients: string[];
  lastAt: number;
  state: AutolistCandidateState;
  notes: number;
};

export type AutolistProbeResult = {
  host: string;
  verdict: "open" | "short" | "blocked" | "unknown";
  why: string;
  bytes: number;
  at: number;
  error: string;
};

export type AutolistAddress = {
  address: string;
  proto: string;
  port: number;
  name: string;
  ptr: string;
  ptrState: "pending" | "name" | "none";
  outcome: "failed" | "bypass";
  how: "" | "answer" | "sni" | "ptr";
  group: string;
  why: string;
  fails: number;
  clients: string[];
  firstAt: number;
  lastAt: number;
  groups: string[];
};

export type AutolistRes = {
  enabled: boolean;
  running: boolean;
  whyOff?: string;
  mode: "candidates" | "add";
  group: string | null;
  failures: number;
  failuresDay: number;
  ambiguousDay: number;
  wanWarning?: string;
  listed: number;
  addedHour: number;
  checking: boolean;
  checkedAt: number;
  switchedOff: number;
  switchedOn: number;
  addresses: AutolistAddress[];
  candidates: AutolistCandidate[];
  probes: {
    usedHour: number;
    queued: number;
    running: string | null;
    results: AutolistProbeResult[];
  };
};
