<script lang="ts">
  import { Collapsible } from "bits-ui";
  import { slide } from "svelte/transition";

  import Button from "../../../components/ui/Button.svelte";
  import Select from "../../../components/ui/Select.svelte";
  import Switch from "../../../components/ui/Switch.svelte";
  import Tooltip from "../../../components/ui/Tooltip.svelte";
  import { t } from "../../../data/locale.svelte";
  import { persistedState } from "../../../utils/persisted-state.svelte";
  import type { TunnelsStore } from "../tunnels.svelte";
  import AdvancedSection from "./AdvancedSection.svelte";
  import RouterPoliciesRow from "./RouterPoliciesRow.svelte";
  import SpeedSection from "./SpeedSection.svelte";
  import UplinkSelect from "./UplinkSelect.svelte";

  import { ChevronRight, GroupCollapse, GroupExpand } from "../../../components/ui/icons";
  import type { Tunnel } from "../../../types";
  import { selectLatency, selectOrder } from "../tunnel-editor";
  import { plain, type ClientTunnel } from "../tunnels-data";

  let { store, tunnel = $bindable() }: { store: TunnelsStore; tunnel: ClientTunnel } = $props();

  const helloNote = $derived(
    tunnel.advanced.fingerprint === "firefox"
      ? t("Firefox ClientHello")
      : tunnel.advanced.fingerprint === "chrome"
        ? t("Chrome ClientHello")
        : "",
  );

  let more = $state(false);

  const foldKey = $derived(tunnel.id || tunnel.key);
  const folds = persistedState<Record<string, boolean>>("failover_folded", {});
  const folded = $derived(folds.current[foldKey] ?? false);

  const bad = (value: number, min: number, max: number) =>
    !Number.isInteger(value) || value < min || value > max;

  const byOptions = $derived([
    { value: "connection", label: t("by connection") },
    { value: "site", label: t("by site") },
    { value: "site-client", label: t("by site and device") },
  ]);
  const hasBw = $derived(tunnel.bandwidth !== undefined);
  const selectOptions = $derived([
    { value: "order", label: t("By order"), disabled: hasBw },
    { value: "latency", label: t("By latency") },
  ]);
  const interruptOptions = $derived([
    { value: "dead", label: t("On failure") },
    { value: "degraded", label: t("On failure or slowdown") },
    { value: "off", label: t("Never") },
    { value: "all", label: t("Always") },
  ]);
  const refusal = $derived(store.refusalFor(tunnel.id));
  function setSelect(v: string) {
    if (v === "latency") selectLatency(tunnel);
    else if (!hasBw) selectOrder(tunnel);
  }
  const tunnels = $derived(plain(store.data as Tunnel[]));
</script>

<section class="sec">
  <div class="sec-h">
    <span>{t("Failover")}</span>
    <span class="sp"></span>
    <Tooltip value={t(folded ? "Show the failover settings" : "Hide the failover settings")}>
      <Button
        small
        class="fold-btn"
        aria-expanded={!folded}
        aria-label={t(folded ? "Show the failover settings" : "Hide the failover settings")}
        onclick={() => (folds.current = { ...folds.current, [foldKey]: !folded })}
      >
        {#if folded}<GroupExpand size={18} />{:else}<GroupCollapse size={18} />{/if}
      </Button>
    </Tooltip>
  </div>
  {#if !folded}
    <div class="row">
      <div class="label">
        <div class="name">{t("Active nodes")}</div>
        <div class="hint">
          {t("How many nodes carry traffic at once; the rest wait in reserve, in order")}
        </div>
      </div>
      <div class="controls">
        <input
          type="number"
          min="1"
          max="8"
          aria-label={t("Active nodes")}
          class:invalid={bad(tunnel.active, 1, 8)}
          aria-invalid={bad(tunnel.active, 1, 8)}
          bind:value={tunnel.active}
        />
      </div>
    </div>
    <div class="row">
      <div class="label">
        <div class="name">{t("Distribution")}</div>
        <div class="hint">{t("How new connections are shared among the active nodes")}</div>
      </div>
      <div class="controls">
        <span class="field">
          <Select
            ariaLabel={t("Distribution")}
            options={byOptions}
            selected={tunnel.by}
            onValueChange={(v: string) => (tunnel.by = v as Tunnel["by"])}
          />
        </span>
      </div>
    </div>
    <div class="row">
      <div class="label">
        <div class="name">{t("Node check")}</div>
        <div class="hint">{t("How often to check that an active node answers")}</div>
      </div>
      <div class="controls">
        <input
          type="number"
          min="5"
          max="86400"
          aria-label={t("Node check")}
          class:invalid={bad(tunnel.interval, 5, 86400)}
          aria-invalid={bad(tunnel.interval, 5, 86400)}
          bind:value={tunnel.interval}
        />
        <span class="unit">{t("s")}</span>
      </div>
    </div>
    <div class="row">
      <div class="label">
        <div class="name">{t("Silence")}</div>
        <div class="hint">
          {t("A connection silent this long counts as broken and its node is checked at once")}
        </div>
      </div>
      <div class="controls">
        <input
          type="number"
          min="0"
          max="3600"
          aria-label={t("Silence")}
          class:invalid={bad(tunnel.silence, 0, 3600)}
          aria-invalid={bad(tunnel.silence, 0, 3600)}
          bind:value={tunnel.silence}
        />
        <span class="unit">{t("s")}</span>
      </div>
    </div>
    <div class="row">
      <div class="label">
        <div class="name">{t("Node selection")}</div>
        <div class="hint">
          {t("Order keeps the list priority; latency picks the fastest stable node")}
        </div>
        {#if hasBw}
          <div class="hint">{t("By order is unavailable while choosing by speed is on")}</div>
        {/if}
        {#if refusal?.field === "select"}
          <div class="hint bad">{refusal.error}</div>
        {/if}
      </div>
      <div class="controls">
        <span class="field">
          <Select
            ariaLabel={t("Node selection")}
            options={selectOptions}
            selected={tunnel.select ?? "order"}
            onValueChange={setSelect}
          />
        </span>
      </div>
    </div>
    <div class="row">
      <div class="label">
        <div class="name">{t("Connection reset")}</div>
        <div class="hint">
          {t("When existing client connections are reset after switching nodes")}
        </div>
        {#if refusal?.field === "interrupt"}
          <div class="hint bad">{refusal.error}</div>
        {/if}
      </div>
      <div class="controls">
        <span class="field">
          <Select
            ariaLabel={t("Connection reset")}
            options={interruptOptions}
            selected={tunnel.interrupt ?? "dead"}
            onValueChange={(v: string) => (tunnel.interrupt = v as Tunnel["interrupt"])}
          />
        </span>
      </div>
    </div>
    {#if tunnel.select !== "latency"}
      <div class="row">
        <div class="label">
          <div class="name">{t("Return to the first nodes")}</div>
          <div class="hint">
            {t("When a node higher in the list answers again, new connections go through it")}
          </div>
        </div>
        <div class="controls">
          <Switch aria-label={t("Return to the first nodes")} bind:checked={tunnel.failback} />
        </div>
      </div>
    {/if}

    <div class="row">
      <div class="label">
        <div class="name">{t("Way out to the internet")}</div>
        <div class="hint">
          {t("Where the tunnel's own connections to its servers and subscriptions go")}
        </div>
      </div>
      <div class="controls">
        <span class="field"><UplinkSelect bind:tunnel {tunnels} /></span>
      </div>
    </div>
    <RouterPoliciesRow {store} bind:tunnel />
    <Collapsible.Root bind:open={more}>
      <Collapsible.Trigger class="more">
        {#if more}<GroupCollapse size={15} />{:else}<ChevronRight size={15} />{/if}
        {t(
          "More: connect timeout, check URLs, idle pause, certificate check, TCP through the kernel, own CA",
        )}{helloNote ? `, ${helloNote}` : ""}
      </Collapsible.Trigger>
      <Collapsible.Content forceMount>
        {#snippet child({ props, open })}
          {#if open}
            <div {...props} transition:slide>
              <AdvancedSection {store} bind:tunnel />
            </div>
          {/if}
        {/snippet}
      </Collapsible.Content>
    </Collapsible.Root>
  {/if}
</section>

<section class="sec">
  <SpeedSection {store} bind:tunnel />
</section>

<style>
  .sec :global(.sec-h) {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 14px;
    font-weight: 600;
    font-size: 1.05rem;
    background: var(--bg-light);
  }
  .sec :global(.row) {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 320px;
    align-items: center;
    gap: 24px;
    padding: 12px;
    border-top: 1px solid var(--bg-light);
  }
  .sec :global(.hint) {
    font-size: 0.85rem;
    color: var(--text-2);
  }
  .sec :global(.hint.bad) {
    color: var(--red);
  }
  .sec :global(.controls) {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
  }
  .sec :global(.field) {
    display: inline-flex;
    align-items: center;
    gap: 8px;
  }
  .sec :global(.unit) {
    color: var(--text-2);
  }
  .sec :global(input),
  .sec :global(textarea) {
    width: 7rem;
    padding: 6px 10px;
    border-radius: 8px;
    background: var(--bg-light);
    border: 1px solid var(--bg-light);
    color: var(--text);
    font: inherit;
  }
  .sec :global(input.wide),
  .sec :global(textarea.wide) {
    width: 14rem;
  }
  .sec :global(textarea.wide) {
    resize: vertical;
  }
  .sec :global(input.invalid) {
    border-color: var(--danger);
  }
  .sec :global(input.invalid:focus-visible) {
    outline: 2px solid var(--danger);
  }
  .sp {
    flex: 1;
  }
  .sec :global(.more) {
    display: flex;
    align-items: center;
    justify-content: flex-start;
    gap: 6px;
    width: 100%;
    padding: 10px 14px;
    color: var(--text-2);
    font: inherit;
    font-size: 0.9rem;
    background: transparent;
    border: none;
    border-top: 1px solid var(--bg-light);
    border-radius: 0;
    cursor: pointer;
    text-align: left;
  }
  .sec :global(.more svg) {
    flex: none;
  }
  .sec :global(.more:hover) {
    color: var(--text);
    background: transparent;
    border: none;
    border-top: 1px solid var(--bg-light);
  }
  @media (max-width: 700px) {
    .sec :global(.row) {
      grid-template-columns: 1fr;
      gap: 8px;
    }
  }
</style>
