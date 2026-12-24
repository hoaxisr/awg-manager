<script lang="ts">
  import Button from "../../../components/ui/Button.svelte";
  import Switch from "../../../components/ui/Switch.svelte";
  import Tooltip from "../../../components/ui/Tooltip.svelte";
  import { t } from "../../../data/locale.svelte";
  import { busyText } from "../speedtest.svelte";

  import { Activity, Gauge, Grip, LoaderCircle, X } from "../../../components/ui/icons";
  import { draggable, droppable } from "../../../lib/dnd";
  import type { TunnelNodeState, TunnelPreviewRow, TunnelSpeedState } from "../../../types";
  import {
    agoText,
    checkView,
    latencyOf,
    mbpsText,
    nodeSpeedView,
    probeWins,
    reasonText,
    type NodeDnD,
    type ProbeSeen,
  } from "../tunnel-editor";

  type Props = {
    row: TunnelPreviewRow;
    scope: string;
    excluded: boolean;
    live: TunnelNodeState | undefined;
    probe: ProbeSeen | undefined;
    now: number;
    stateAge: number;
    ports: number[];
    autoSpeed: boolean;
    stacked: boolean;
    up: boolean;
    minimum: number;
    checking: boolean;
    canCheck: boolean;
    onCheck: () => void;
    measuring: NonNullable<TunnelSpeedState["running"]> | null;
    noMeasure: string;
    onMeasure: () => void;
    onCancelMeasure: () => void;
    onToggle: () => void;
    onDrop: (source: NodeDnD, target: NodeDnD) => void;
  };

  let {
    row,
    scope,
    excluded,
    live,
    probe,
    now,
    stateAge,
    ports,
    autoSpeed,
    stacked,
    up,
    minimum,
    checking,
    canCheck,
    onCheck,
    measuring,
    noMeasure,
    onMeasure,
    onCancelMeasure,
    onToggle,
    onDrop,
  }: Props = $props();

  const useProbe = $derived(probeWins(probe, live?.check));
  const latency = $derived(useProbe ? latencyOf(probe) : null);
  const shown = $derived(!useProbe && live?.check ? checkView(live.check, stateAge, t) : null);
  const downOnly = $derived(live?.state === "down");
  const probeReason = $derived(
    useProbe && probe && !probe.ok ? reasonText(probe.code, probe.arg, probe.why, t) : "",
  );
  const probeTip = $derived(probe?.why && probe.why !== probeReason ? probe.why : probeReason);
  const waits = $derived(up && !excluded && !row.skipReason && !row.overCap);
  const auto = $derived(nodeSpeedView(live?.speed, stateAge, { waits, minimum }, t));
  const speed = $derived(row.speed);
  const speedFailed = $derived(Boolean(speed && speed.down === null && speed.up === null));
  const busyAll = $derived(speed?.downWhy === "busy" && speed.upWhy === "busy");
  const speedTip = $derived.by(() => {
    if (!speed) return t("Not measured yet. Mbit/s, measured with iperf3");
    const said = (why: string) => (why === "busy" ? busyText(speed.ports) : why);
    const dir = (label: string, v: number | null, why: string) =>
      `${label}: ${v !== null ? `${v.toFixed(1)} ${t("Mbit/s")}` : said(why) || t("not measured")}`;
    return [
      dir(t("↓ Download"), speed.down, speed.downWhy),
      dir(t("↑ Upload"), speed.up, speed.upWhy),
      t("{ago} ago via {server}")
        .replace("{ago}", () => agoText(now, speed.at, t))
        .replace("{server}", () => speed.server),
    ].join("\n");
  });
  const phaseText = $derived(
    measuring?.phase === "download"
      ? t("Measuring the download…")
      : measuring?.phase === "upload"
        ? t("Measuring the upload…")
        : measuring?.phase === "finishing"
          ? t("Stopping the test tunnel…")
          : t("Starting a tunnel of its own for the node…"),
  );
  const phaseShort = $derived(
    measuring?.phase === "upload" ? "↑…" : measuring?.phase === "download" ? "↓…" : "…",
  );

  const look = $derived.by(() => {
    if (excluded) return { dot: "", text: t("excluded by hand") };
    if (row.skipReason) return { dot: "red", text: row.skipReason };
    if (row.overCap) return { dot: "", text: t("past the 256-node cap") };
    switch (live?.state) {
      case "active":
        return { dot: "green", text: t("active") };
      case "down":
        return {
          dot: "red",
          text:
            live.since > 0
              ? t("not answering · {ago}").replace("{ago}", () => agoText(now, live.since, t))
              : t("not answering"),
        };
      case "reserve":
        return { dot: "grey", text: t("in reserve") };
      default:
        return { dot: "", text: "" };
    }
  });
</script>

<div
  class="node"
  class:ex={excluded}
  class:bw={autoSpeed}
  class:stacked
  data-key={row.key}
  role="listitem"
  use:draggable={{
    data: { scope, key: row.key } as NodeDnD,
    scope: "tunnel-node",
    handle: ".grip",
    chip: () => ({ parts: [row.name] }),
  }}
  use:droppable={{
    data: { scope, key: row.key } as NodeDnD,
    scope: "tunnel-node",
    canDrop: (src: NodeDnD) => src.scope === scope && src.key !== row.key,
    onDrop: (src: NodeDnD, _target, edge) => onDrop(src, { scope, key: row.key, edge }),
  }}
>
  <div class="grip" title={t("Drag node")}><Grip size={16} /></div>
  <div class="nm">
    <span class="name" title={row.name}>{row.name}</span>
    {#if row.isNew}<span class="badge blue">{t("new")}</span>{/if}
    {#if live?.state === "active" && live.v6}<span class="badge v6">IPv6</span>{/if}
    {#each ports as port (port)}<span class="badge port">:{port}</span>{/each}
  </div>
  <div class="src"><span class="badge">{row.source === "link" ? t("link") : row.source}</span></div>
  <div class="state">
    {#if look.dot}<span class="dot {look.dot}"></span>{/if}{look.text}
  </div>
  <div class="lat">
    <div class="vals">
      {#if latency !== null}
        <span class="fb">{latency} {t("ms")}</span>
        {#if probe?.handshakeMs != null}
          <Tooltip
            value={t(
              "The first number is how long a new connection waits for its first answer through the node: connect plus reply.\n“Connect” is DNS, TCP and the TLS/REALITY handshake to the node’s own address; “reply” is the request through the node until the first byte comes back",
            )}
          >
            <span class="hs">
              {t("connect {c} · reply {r} ms")
                .replace("{c}", String(probe.handshakeMs))
                .replace("{r}", String(probe.firstByteMs))}
            </span>
          </Tooltip>
        {/if}
      {:else if useProbe && probe}
        <Tooltip value={probeTip}><span class="fail">—</span></Tooltip>
        <Tooltip value={probeTip}><span class="hs why">{probeReason}</span></Tooltip>
      {:else if shown && downOnly}
        {#if shown.fail}
          <Tooltip value={shown.tip}><span class="hs why">{shown.reason}</span></Tooltip>
          <span class="hs ago">{shown.sub}</span>
        {/if}
      {:else if shown}
        <Tooltip value={shown.tip}>
          <span class="fb auto" class:fail={shown.fail}>{shown.main}</span>
        </Tooltip>
        {#if shown.fail}
          <Tooltip value={shown.tip}><span class="hs why">{shown.reason}</span></Tooltip>
        {/if}
        <span class="hs ago">{shown.sub}</span>
      {/if}
    </div>
    {#if !row.skipReason}
      <Tooltip value={t("Check this node")}>
        <Button small class="check" inactive={!canCheck} onclick={onCheck}>
          {#if checking}
            <span class="spin"><LoaderCircle size={14} /></span>
          {:else}
            <Activity size={14} />
          {/if}
        </Button>
      </Tooltip>
    {/if}
  </div>
  {#if autoSpeed}
    <div class="aspeed" data-testid="auto-speed" data-label={t("Auto-measured")}>
      <Tooltip value={auto.tip}><span class="av {auto.tone}">{auto.main}</span></Tooltip>
      {#if auto.reason}
        <Tooltip value={auto.tip}
          ><span class="hs why" class:soft={auto.tone !== "fail"}>{auto.reason}</span></Tooltip
        >
      {/if}
      {#if auto.sub}<span class="hs ago">{auto.sub}</span>{/if}
    </div>
  {/if}
  <div class="speed" data-testid="hand-speed" data-label={autoSpeed ? t("By hand ↓/↑") : undefined}>
    {#if measuring}
      <Tooltip value={phaseText}>
        <span class="phase" role="status" aria-label={phaseText}>
          <span class="spin"><LoaderCircle size={13} /></span>{phaseShort}
        </span>
      </Tooltip>
      <Tooltip value={t("Cancel the speed test")}>
        <Button
          small
          class="check"
          aria-label={t("Cancel the speed test")}
          inactive={measuring.phase === "finishing"}
          onclick={onCancelMeasure}
        >
          <X size={14} />
        </Button>
      </Tooltip>
    {:else}
      <Tooltip value={speedTip}>
        <span class="sv" class:fail={speedFailed && !busyAll} class:none={!speed}
          >{#if busyAll}<span class="busy">{t("server busy")}</span
            >{:else if speed && !speedFailed}{@render dir(speed.down, speed.downWhy)} / {@render dir(
              speed.up,
              speed.upWhy,
            )}{:else}—{/if}</span
        >
      </Tooltip>
      {#if !row.skipReason}
        <Tooltip value={noMeasure || t("Measure this node's speed with iperf3")}>
          <Button
            small
            class="check"
            aria-label={t("Measure this node's speed with iperf3")}
            inactive={noMeasure !== ""}
            onclick={onMeasure}
          >
            <Gauge size={14} />
          </Button>
        </Tooltip>
      {/if}
    {/if}
  </div>
  <div class="on">
    <Tooltip value={t(excluded ? "Include the node" : "Exclude the node")}>
      <Switch
        aria-label={t(excluded ? "Include the node" : "Exclude the node")}
        checked={!excluded}
        onCheckedChange={() => onToggle()}
      />
    </Tooltip>
  </div>
</div>

{#snippet dir(v: number | null, why: string)}{#if v !== null}{mbpsText(
      v,
    )}{:else if why === "busy"}<span class="busy">{t("busy")}</span>{:else}—{/if}{/snippet}

<style>
  .node {
    display: grid;
    grid-template-columns: 1.5rem minmax(0, 3fr) minmax(0, 1.1fr) minmax(0, 1.3fr) 18rem 7rem 4rem;
    align-items: center;
    gap: 0.5rem;
    padding: 0.35rem 0.6rem;
    border-top: 1px solid var(--bg-light-extra);
    font-size: 0.95rem;
  }
  .node:nth-child(odd of .node) {
    background: var(--bg-light);
  }
  .node.bw {
    grid-template-columns:
      1.5rem minmax(0, 3fr) minmax(0, 1.1fr) minmax(0, 1.3fr) 14.5rem 9rem
      7rem 4rem;
  }
  .grip {
    display: flex;
    align-items: center;
    color: var(--text-2);
    cursor: grab;
    user-select: none;
    -webkit-user-select: none;
    -webkit-user-drag: none;
    -webkit-touch-callout: none;
    touch-action: none;
  }
  .grip:hover {
    color: var(--text);
  }
  .nm {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 6px;
    min-width: 0;
  }
  .name {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    overflow-wrap: anywhere;
  }
  .ex .name,
  .ex .state,
  .ex .lat,
  .ex .speed,
  .ex .av,
  .ex .fb {
    color: var(--text-2);
  }
  .ex .name {
    text-decoration: line-through;
  }
  .src {
    min-width: 0;
    overflow: hidden;
  }
  .state {
    font-size: 0.8rem;
    color: var(--text-2);
  }
  .dot {
    display: inline-block;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    margin-right: 6px;
  }
  .dot.green {
    background: var(--green);
  }
  .dot.red {
    background: var(--red);
  }
  .dot.grey {
    background: var(--text-2);
  }
  .lat {
    font-family: Monaco, monospace;
    font-size: 0.8rem;
    color: var(--text-2);
    text-align: right;
    white-space: nowrap;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 0.4rem;
  }
  .vals {
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    min-width: 0;
  }
  .lat :global(.check),
  .speed :global(.check) {
    padding: 0.2rem;
  }
  .speed {
    font-family: Monaco, monospace;
    font-size: 0.8rem;
    color: var(--text);
    white-space: nowrap;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 0.4rem;
    min-width: 0;
  }
  .aspeed {
    font-family: Monaco, monospace;
    font-size: 0.8rem;
    display: flex;
    flex-direction: column;
    align-items: flex-end;
    min-width: 0;
    color: var(--text-2);
  }
  .av {
    color: var(--text);
  }
  .av.none {
    color: var(--text-2);
    font-family: var(--font);
  }
  .av.low {
    color: var(--orange);
  }
  .av.fail {
    color: var(--red);
    font-family: var(--font);
  }
  .sv.none {
    color: var(--text-2);
  }
  .sv.fail {
    color: var(--red);
  }
  .busy {
    font-family: var(--font);
    font-size: 0.72rem;
    font-weight: 600;
    padding: 1px 7px;
    border-radius: 1rem;
    background: color-mix(in oklab, var(--orange) 20%, transparent);
    color: var(--orange);
  }
  .phase {
    display: inline-flex;
    align-items: center;
    gap: 0.3rem;
    color: var(--text-2);
  }
  .spin {
    display: inline-flex;
    animation: spin 1s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  .fb {
    color: var(--text);
  }
  .hs {
    font-size: 0.7rem;
    opacity: 0.75;
  }
  .fail,
  .fb.fail {
    color: var(--red);
  }
  .hs.why {
    display: block;
    color: color-mix(in oklab, var(--tone, var(--red)) 75%, var(--text-2));
    white-space: pre-line;
    font-family: var(--font);
    max-width: 16rem;
    overflow-wrap: anywhere;
    text-align: right;
  }
  .on {
    display: flex;
    justify-content: flex-end;
  }
  .badge {
    font-size: 0.75rem;
    font-weight: 600;
    padding: 2px 8px;
    border-radius: 1rem;
    background: var(--bg-light-extra);
    color: var(--text-2);
    white-space: nowrap;
  }
  .badge.port {
    font-family: Monaco, monospace;
  }
  .badge.v6 {
    background: color-mix(in oklab, var(--green) 22%, transparent);
    color: var(--green);
  }
  .badge.blue {
    background: color-mix(in oklab, var(--accent) 22%, transparent);
    color: var(--accent);
  }
  .hs.why.soft {
    --tone: var(--orange);
  }
  .stacked {
    grid-template-columns: 1.2rem minmax(0, 1fr) auto auto;
    grid-template-areas:
      "grip nm lat on"
      "grip src state state"
      "grip speed speed speed";
  }
  .stacked.bw {
    grid-template-columns: 1.2rem minmax(0, 1fr) auto auto;
    grid-template-areas:
      "grip nm lat on"
      "grip src state state"
      "grip aspeed speed speed";
  }
  .stacked .aspeed {
    grid-area: aspeed;
    align-self: start;
    align-items: flex-start;
  }
  .stacked .speed {
    grid-area: speed;
  }
  .stacked.bw .speed {
    align-self: start;
    flex-wrap: wrap;
    row-gap: 0;
  }
  .stacked [data-label]::before {
    content: attr(data-label);
    width: 100%;
    color: var(--text-2);
    font-family: var(--font);
    font-size: 0.7rem;
  }
  .stacked .speed[data-label]::before {
    text-align: right;
  }
  .stacked .aspeed .hs.why {
    text-align: left;
  }
  .stacked .aspeed .hs.ago {
    white-space: nowrap;
  }
  .stacked .grip {
    grid-area: grip;
  }
  .stacked .nm {
    grid-area: nm;
  }
  .stacked .src {
    grid-area: src;
  }
  .stacked .state {
    grid-area: state;
  }
  .stacked .lat {
    grid-area: lat;
  }
  .stacked .lat .hs {
    white-space: normal;
    max-width: 6.5rem;
  }
  .stacked .lat .hs.ago {
    white-space: nowrap;
    max-width: none;
  }
  .stacked .lat .hs.why {
    max-width: 9rem;
  }
  .stacked .on {
    grid-area: on;
  }
</style>
