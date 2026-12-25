<script lang="ts">
  import { Collapsible } from "bits-ui";
  import { slide } from "svelte/transition";

  import Select from "../../../components/ui/Select.svelte";
  import Switch from "../../../components/ui/Switch.svelte";
  import { locale, t } from "../../../data/locale.svelte";
  import type { TunnelsStore } from "../tunnels.svelte";
  import NumberField from "./NumberField.svelte";

  import { ChevronRight, GroupCollapse } from "../../../components/ui/icons";
  import {
    EXAMPLE_FILE,
    isFineField,
    nextUtcDay,
    periodText,
    roundText,
    speedMode,
    speedPlan,
    speedSpend,
    watchDefault,
    withStrategy,
    type SpeedMode,
  } from "../speed-choice";
  import { selectLatency } from "../tunnel-editor";
  import type { ClientTunnel } from "../tunnels-data";

  let { store, tunnel = $bindable() }: { store: TunnelsStore; tunnel: ClientTunnel } = $props();

  const mode = $derived(speedMode(tunnel));
  const refusal = $derived(store.refusalFor(tunnel.id));
  const modeOptions = $derived([
    { value: "off", label: t("Turned off") },
    { value: "throughput", label: t("Prefer faster nodes") },
    { value: "qualify", label: t("Only nodes above a minimum") },
  ]);
  const live = $derived(store.stateOf(tunnel.id));
  const spend = $derived(
    live?.bandwidth
      ? speedSpend(
          live.bandwidth,
          store.savedOf(tunnel.id)?.bandwidth?.sampleMiB ?? 0,
          live.nodes,
          (performance.now() - store.statesAt) / 1000,
          nextUtcDay(new Date()).toLocaleTimeString(locale.current, {
            hour: "2-digit",
            minute: "2-digit",
            hourCycle: "h23",
          }),
          t,
        )
      : null,
  );
  const budgetMin = $derived(Math.max(8, tunnel.bandwidth?.sampleMiB || 0));
  const usable = $derived(
    (store.nodeRows[tunnel.key] ?? []).filter(
      (row) => !row.skipReason && !row.overCap && !tunnel.exclude.includes(row.key),
    ).length,
  );
  const inUse = $derived(Math.min(tunnel.active || 1, usable || 1));
  const plan = $derived(tunnel.bandwidth ? speedPlan(tunnel.bandwidth, usable, inUse) : null);
  const unsetWatch = $derived.by(() => {
    if (!tunnel.bandwidth) return 0;
    const unset = { ...tunnel.bandwidth, selectedInterval: undefined };
    const seconds = speedPlan(unset, usable, inUse)?.watchS ?? Infinity;
    return Number.isFinite(seconds) ? seconds : watchDefault(unset.interval);
  });
  const canWatch = $derived(plan?.canWatch ?? true);

  let fine = $state(false);
  let editingWatch = $state(false);
  let last: ClientTunnel["bandwidth"];
  const minimums: Partial<Record<SpeedMode, number>> = {};

  $effect(() => {
    if (refusal && isFineField(refusal.field, mode)) fine = true;
  });

  type RequiredField =
    | "budgetMiB"
    | "speedTolerance"
    | "interval"
    | "timeout"
    | "sampleMiB"
    | "confirmations";

  function setNumber(key: RequiredField, value: number | undefined) {
    if (tunnel.bandwidth && value !== undefined) tunnel.bandwidth[key] = value;
  }

  const slower = (seconds: number | undefined, wanted: number | undefined) =>
    seconds !== undefined && wanted !== undefined && seconds > wanted
      ? t("With this daily limit it comes to once every {period}").replace(
          "{period}",
          periodText(seconds, locale.current, t),
        )
      : "";

  function setMode(v: string) {
    if (v === mode) return;
    if (tunnel.bandwidth) {
      last = $state.snapshot(tunnel.bandwidth);
      minimums[mode] = last.minMbps;
    }
    if (v === "off") {
      tunnel.bandwidth = undefined;
      return;
    }
    const next = v === "qualify" ? "qualify" : "throughput";
    const min = next in minimums || next === "throughput" ? minimums[next] : last?.minMbps;
    tunnel.bandwidth = withStrategy(last, next, min);
    selectLatency(tunnel);
  }

  function setWatch(v: boolean) {
    if (!tunnel.bandwidth) return;
    tunnel.bandwidth.adaptive = v;
    if (!v) tunnel.bandwidth.selectedInterval = undefined;
  }
</script>

{#snippet head(name: string, hint: string, field: string, warning = "", note = "")}
  <div class="label">
    <div class="name">{name}</div>
    <div class="hint">{hint}</div>
    {#if note}<div class="hint">{note}</div>{/if}
    {#if warning}<div class="hint warning">{warning}</div>{/if}
    {#if refusal?.field === field}
      <div class="hint bad">{refusal.error}</div>
    {/if}
  </div>
{/snippet}

{#snippet minimum(name: string, hint: string)}
  {#if tunnel.bandwidth}
    <div class="row">
      {@render head(name, hint, "bandwidth.minMbps")}
      <div class="controls">
        <NumberField
          bind:value={tunnel.bandwidth.minMbps}
          label={name}
          min={mode === "qualify" ? 1 : 0}
          max={10000}
          placeholder={mode === "qualify" ? "50" : "0"}
          optional
        />
        <span class="unit">{t("Mbit/s")}</span>
      </div>
    </div>
  {/if}
{/snippet}

{#snippet required(
  key: RequiredField,
  name: string,
  hint: string,
  min: number,
  max: number,
  unit: string,
  warning = "",
)}
  <div class="row">
    {@render head(name, hint, `bandwidth.${key}`, warning)}
    <div class="controls">
      {@render requiredField(key, name, min, max, unit)}
    </div>
  </div>
{/snippet}

{#snippet requiredField(key: RequiredField, name: string, min: number, max: number, unit: string)}
  <NumberField
    bind:value={() => tunnel.bandwidth?.[key], (v) => setNumber(key, v)}
    label={name}
    {min}
    {max}
  />
  {#if unit}<span class="unit">{unit}</span>{/if}
{/snippet}

<div class="sec-h">{t("Choose by speed")}</div>
<div class="row">
  <div class="label">
    <div class="name">{t("Mode")}</div>
    <div class="hint">
      {t(
        "The router measures the speed of the nodes itself and sends new connections through the fast ones. Measuring goes through the nodes, so it also uses up the traffic your VPN provider allows",
      )}
    </div>
    {#if mode === "off" && tunnel.select !== "latency"}
      <div class="hint">
        {t("Turning it on switches node selection to “By latency”")}
      </div>
    {/if}
    {#if refusal?.field === "bandwidth" || refusal?.field === "bandwidth.strategy"}
      <div class="hint bad">{refusal.error}</div>
    {/if}
  </div>
  <div class="controls">
    <span class="field">
      <Select
        ariaLabel={t("Choose by speed")}
        options={modeOptions}
        selected={mode}
        onValueChange={setMode}
      />
    </span>
  </div>
</div>
{#if tunnel.bandwidth}
  {@const bw = tunnel.bandwidth}
  {#if mode === "qualify"}
    {@render minimum(
      t("Minimum speed"),
      t("Slower nodes are used only when none is fast enough. Empty: 50. 1 to 10000 Mbit/s"),
    )}
  {/if}
  <div class="row">
    <div class="label">
      <div class="name">{t("Test file")}</div>
      <div class="hint">
        {t(
          "Speed is measured by downloading a file through each node, so the address of any big file on the internet is needed. For example:",
        )}
        <span class="example">{EXAMPLE_FILE}</span>
      </div>
      {#if refusal?.field === "bandwidth.url"}
        <div class="hint bad">{refusal.error}</div>
      {/if}
    </div>
    <div class="controls">
      <input
        type="text"
        class="full"
        inputmode="url"
        aria-label={t("Test file")}
        placeholder="https://…"
        class:invalid={refusal?.field === "bandwidth.url"}
        aria-invalid={refusal?.field === "bandwidth.url"}
        bind:value={bw.url}
      />
    </div>
  </div>
  <div class="row">
    {@render head(
      t("Daily traffic limit"),
      t(
        "Each tunnel has its own. When it is used up, measuring waits for the next day. {min} to 16384 MiB",
      ).replace("{min}", String(budgetMin)),
      "bandwidth.budgetMiB",
      "",
      roundText(bw, plan, usable, t),
    )}
    <div class="controls">
      {@render requiredField("budgetMiB", t("Daily traffic limit"), budgetMin, 16384, t("MiB"))}
      {#if spend}
        <div class="spend {spend.kind}" data-testid="speed-spend">
          <div
            class="bar"
            role="progressbar"
            aria-label={t("Traffic spent on measuring today")}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={spend.percent}
            aria-valuetext={spend.today}
          >
            <span style:width="{spend.percent}%"></span>
          </div>
          <div class="hint">{spend.today}</div>
          <div class="hint state">{spend.state}</div>
        </div>
      {/if}
    </div>
  </div>
  <Collapsible.Root bind:open={fine}>
    <Collapsible.Trigger class="more">
      {#if fine}<GroupCollapse size={15} />{:else}<ChevronRight size={15} />{/if}
      {t("Fine tuning")}
    </Collapsible.Trigger>
    <Collapsible.Content forceMount>
      {#snippet child({ props, open })}
        {#if open}
          <div {...props} transition:slide>
            {#if mode === "throughput"}
              {@render required(
                "speedTolerance",
                t("Ignore a difference up to"),
                t(
                  "Nodes this close to the fastest one count as equal: the one that answers sooner is taken. Less: top speed matters more. 1 to 100 %",
                ),
                1,
                100,
                "%",
              )}
              {@render minimum(
                t("Avoid nodes slower than"),
                t(
                  "Such nodes are taken last. More: weak nodes are avoided more often. Empty or 0: none are avoided. Up to 10000 Mbit/s",
                ),
              )}
            {/if}
            {@render required(
              "interval",
              t("Measure all nodes again every"),
              t(
                "More often: a change of speed is noticed sooner, but more traffic is spent. 300 to 86400 s",
              ),
              300,
              86400,
              t("s"),
              slower(plan?.everyS, bw.interval),
            )}
            {@render required(
              "timeout",
              t("Longest single measurement"),
              t(
                "More: slow nodes are measured more accurately, but going through all nodes takes longer. 1 to 60 s",
              ),
              1,
              60,
              t("s"),
            )}
            {@render required(
              "sampleMiB",
              t("Traffic per measurement"),
              t(
                "More: fast nodes are measured more accurately, but the daily limit runs out sooner. 1 to 256 MiB",
              ),
              1,
              256,
              t("MiB"),
            )}
            {@render required(
              "confirmations",
              t("Slow results before leaving a node"),
              t(
                "How many slow results in a row it takes to leave the node in use. More: fewer needless moves. Less: a slow node is left sooner. 1 to 5",
              ),
              1,
              5,
              "",
            )}
            <div class="row">
              {@render head(
                t("Watch the node in use"),
                t(
                  "The node in use is measured more often than the others, and a faster one is looked for when it slows down. Off: a slowdown is noticed only when every node is measured again",
                ),
                "bandwidth.adaptive",
                canWatch
                  ? ""
                  : t("Has no effect while the daily limit covers fewer than 4 measurements"),
              )}
              <div class="controls">
                <Switch
                  aria-label={t("Watch the node in use")}
                  checked={bw.adaptive}
                  onCheckedChange={setWatch}
                />
              </div>
            </div>
            {#if (bw.adaptive && canWatch) || bw.selectedInterval != null || editingWatch || refusal?.field === "bandwidth.selectedInterval"}
              <div class="row">
                {@render head(
                  t("Measure the node in use every"),
                  `${t(
                    "More often: a slowdown is noticed sooner, but more traffic is spent. From 60 s, and not less often than every node is measured",
                  )}${canWatch ? `. ${t("Empty: {period}").replace("{period}", periodText(unsetWatch, locale.current, t))}` : ""}`,
                  "bandwidth.selectedInterval",
                  canWatch ? slower(plan?.watchS, bw.selectedInterval) : "",
                )}
                <div class="controls">
                  <NumberField
                    bind:value={bw.selectedInterval}
                    label={t("Measure the node in use every")}
                    min={60}
                    max={bw.interval}
                    placeholder={String(unsetWatch)}
                    optional
                    onfocus={() => (editingWatch = true)}
                    onblur={() => (editingWatch = false)}
                  />
                  <span class="unit">{t("s")}</span>
                </div>
              </div>
            {/if}
          </div>
        {/if}
      {/snippet}
    </Collapsible.Content>
  </Collapsible.Root>
{/if}

<style>
  .example {
    overflow-wrap: anywhere;
    user-select: all;
    color: var(--text);
  }
  .label .hint.warning {
    color: var(--orange);
  }
  .controls input.full {
    width: 100%;
  }
  .spend {
    width: 100%;
  }
  .bar {
    height: 4px;
    margin-bottom: 0.35rem;
    border-radius: 2px;
    background: var(--bg-light-extra);
    overflow: hidden;
  }
  .bar span {
    display: block;
    height: 100%;
    background: var(--accent);
  }
  .spend.limit .bar span {
    background: var(--orange);
  }
  .spend.limit .hint.state {
    color: var(--orange);
  }
</style>
