<script lang="ts">
  import { Collapsible } from "bits-ui";
  import { slide } from "svelte/transition";

  import Button from "../../../components/ui/Button.svelte";
  import Select from "../../../components/ui/Select.svelte";
  import Switch from "../../../components/ui/Switch.svelte";
  import Tooltip from "../../../components/ui/Tooltip.svelte";
  import { interfaces } from "../../../data/interfaces.svelte";
  import { locale, t } from "../../../data/locale.svelte";
  import { ask } from "../../../utils/confirm.svelte";
  import type { TunnelsStore } from "../tunnels.svelte";
  import DesyncSection from "./DesyncSection.svelte";
  import FailoverSection from "./FailoverSection.svelte";
  import InboundsSection from "./InboundsSection.svelte";
  import NodesSection from "./NodesSection.svelte";
  import SourcesSection from "./SourcesSection.svelte";

  import {
    ArrowDownUp,
    CircleCheck,
    CircleDashed,
    CircleHelp,
    CircleX,
    Delete,
    GroupCollapse,
    GroupExpand,
    LayoutList,
    Link,
    LoaderCircle,
    PowerOff,
    Refresh,
    RotateCcw,
    RotateCw,
    RSS,
    Unplug,
  } from "../../../components/ui/icons";
  import { DEVICE_PREFIXES, splitDevice } from "../../../data/iface-choices";
  import { counted } from "../../../utils/plural";
  import { usageAlert } from "../sub-usage";
  import { descriptionProblem, formatRate, policiesLeaving, routerWrite } from "../tunnel-editor";
  import { tunnelLook } from "../tunnel-state";
  import { freeDevice, type ClientTunnel } from "../tunnels-data";

  type Props = {
    store: TunnelsStore;
    tunnel: ClientTunnel;
    open: boolean;
    onOpenChange: (open: boolean) => void;
  };

  let { store, tunnel = $bindable(), open, onOpenChange }: Props = $props();
  const descriptionBad = $derived(descriptionProblem(tunnel.description, t));

  const ICONS = {
    CircleCheck,
    CircleDashed,
    CircleHelp,
    CircleX,
    LoaderCircle,
    PowerOff,
    RotateCw,
    Unplug,
  };

  const live = $derived(store.stateOf(tunnel.id));
  const look = $derived(live ? tunnelLook(live, t) : null);
  const Icon = $derived(look ? ICONS[look.icon] : CircleHelp);
  const refusal = $derived(store.refusalFor(tunnel.id));
  const saved = $derived(store.isSaved(tunnel.id));
  const device = $derived(splitDevice(tunnel.device));
  const prefixOptions = DEVICE_PREFIXES.map((p) => ({ value: p, label: p, mono: true }));
  const deviceBad = $derived(store.deviceProblemOf(tunnel, t));
  const routerName = $derived(deviceBad ? null : routerWrite(store.savedOf(tunnel.id), tunnel));
  const ownRecord = $derived(live?.router?.state === "ready" ? live.router.name : null);
  const why = $derived(
    !live || live.status === "up" || (live.status === "router" && look?.icon !== "CircleX")
      ? ""
      : (live.why ?? ""),
  );

  function setPrefix(prefix: string) {
    tunnel.device =
      freeDevice(store.othersOf(tunnel.id), prefix, interfaces.list) || prefix + device.num;
    if (prefix !== "opkgtun") tunnel.routerPolicies = false;
  }
  const up = $derived(live?.status === "up");
  const usable = $derived((live?.nodes ?? []).filter((n) => n.state !== "skipped").length);
  const subscriptions = $derived(tunnel.sources.filter((s) => s.kind === "subscription"));
  const links = $derived(tunnel.sources.filter((s) => s.kind === "link"));
  const listening = $derived((live?.inbounds ?? []).filter((ib) => ib.state === "up"));
  const toned = $derived(Boolean(look) && look?.color !== "var(--text-2)");
  const alerts = $derived.by(() => {
    const now = Date.now() / 1000;
    return (live?.subscriptions ?? []).flatMap((s) => {
      const a = usageAlert(s.usage, now, t);
      return a ? [{ name: s.name, ...a }] : [];
    });
  });

  const sourcesText = $derived(
    [
      ...subscriptions.map((s) => s.name ?? ""),
      ...(links.length > 0
        ? [
            counted(
              links.length,
              locale.current,
              t("{n} link"),
              t("{n} links (2-4)"),
              t("{n} links"),
            ),
          ]
        : []),
      ...(tunnel.filter ? [t("filter «{f}»").replace("{f}", () => tunnel.filter)] : []),
      ...(tunnel.filterNot ? [t("without «{f}»").replace("{f}", () => tunnel.filterNot)] : []),
      ...(live
        ? [counted(usable, locale.current, t("{n} node"), t("{n} nodes (2-4)"), t("{n} nodes"))]
        : []),
    ]
      .filter(Boolean)
      .join(" · "),
  );

  const groupsText = $derived(
    !live || live.groups.length === 0
      ? t("not used by groups")
      : `${counted(
          live.groups.length,
          locale.current,
          t("{n} group"),
          t("{n} groups (2-4)"),
          t("{n} groups"),
        )}: ${live.groups.join(", ")}`,
  );

  async function remove() {
    const leaving = policiesLeaving(store.savedOf(tunnel.id), null);
    const base = ownRecord
      ? t(
          "The tunnel goes away once you save. firc then removes {name} from the router and saves the router's configuration, along with changes made in the router itself and not yet saved.",
        ).replace("{name}", () => ownRecord ?? "")
      : t("The tunnel goes away once you save.");
    const ok = await ask({
      tone: "danger",
      title: t("Delete tunnel {device}?").replace("{device}", () => tunnel.device),
      message: leaving
        ? `${base} ${t(
            "Router policies that use {name} lose it, and the router does not put it back.",
          ).replace("{name}", () => leaving)}`
        : base,
      confirm: t("Delete"),
    });
    if (ok) store.removeTunnel(tunnel.id);
  }

  async function restart() {
    const ok = await ask({
      tone: "warn",
      title: t("Restart {device}?").replace("{device}", () => tunnel.device),
      message: t("Connections through the tunnel will drop and reconnect."),
      confirm: t("Restart"),
    });
    if (ok) void store.restart(tunnel.id);
  }
</script>

<div class="card" data-tunnel={tunnel.id}>
  <Collapsible.Root {open} onOpenChange={(v) => onOpenChange(v)}>
    <div class="head">
      <Tooltip value={look ? (why ? `${look.label}: ${why}` : look.label) : t("Not saved yet")}>
        <span class="st" style:color={look?.color ?? "var(--text-2)"}>
          <Icon size={16} />
        </span>
      </Tooltip>
      <div class="meta">
        <div class="title-row">
          {#if saved}
            <span class="title">{tunnel.device || tunnel.id}</span>
          {:else}
            <Select
              ariaLabel={t("Device prefix")}
              options={prefixOptions}
              selected={device.prefix}
              onValueChange={setPrefix}
            />
            <input
              type="text"
              class="num"
              inputmode="numeric"
              maxlength="2"
              aria-label={t("Device number")}
              title={deviceBad ?? ""}
              class:invalid={Boolean(deviceBad)}
              aria-invalid={Boolean(deviceBad)}
              value={device.num}
              oninput={(e) => (tunnel.device = device.prefix + e.currentTarget.value.trim())}
            />
          {/if}
          <input
            type="text"
            class="description"
            maxlength="63"
            placeholder={t("description...")}
            aria-label={t("Description")}
            title={descriptionBad ?? ""}
            class:invalid={Boolean(descriptionBad)}
            aria-invalid={Boolean(descriptionBad)}
            bind:value={tunnel.description}
          />
          {#if tunnel.desync}
            <span class="badge" data-desync-badge>{t("desync")}</span>
          {/if}
          {#if !saved}
            <span class="badge">{t("not saved")}</span>
          {:else if tunnel.desync && look}
            <span class="badge" class:toned style:--tone={look.color}>{look.label}</span>
            {#if live?.desyncKeys !== undefined}
              <span class="badge" data-desync-keys>
                {counted(
                  live.desyncKeys,
                  locale.current,
                  t("{n} name remembered"),
                  t("{n} names remembered (2-4)"),
                  t("{n} names remembered"),
                )}
              </span>
            {/if}
          {:else if up && live}
            {#if live.active.length > 0}
              <span class="badge green">
                {t("active: {names}").replace("{names}", () => live.active.join(", "))}
              </span>
            {/if}
            <span class="badge">
              {counted(
                usable,
                locale.current,
                t("{a} of {n} node"),
                t("{a} of {n} nodes (2-4)"),
                t("{a} of {n} nodes"),
              ).replace("{a}", String(live.active.length))}
            </span>
          {:else if look}
            <span class="badge" class:toned style:--tone={look.color}>{look.label}</span>
          {/if}
          {#if saved && live?.router}
            <Tooltip value={t("The router's interface for this tunnel")}>
              <span class="badge mono" data-router-name>{live.router.name}</span>
            </Tooltip>
            {#if live.router.state === "ready" && !live.router.saved}
              <span class="badge toned" style:--tone="var(--orange)" data-router-unsaved>
                {t("not saved in the router")}
              </span>
            {/if}
          {/if}
          {#each alerts as a (a.name)}
            <span class="badge toned" style:--tone="var(--{a.tone})" data-sub-alert={a.name}>
              {t("«{name}»: {what}")
                .replace("{name}", () => a.name)
                .replace("{what}", () => a.text)}
            </span>
          {/each}
        </div>
        {#if deviceBad}
          <div class="description-error" data-device-error>{deviceBad}</div>
        {/if}
        {#if descriptionBad}
          <div class="description-error">{descriptionBad}</div>
        {/if}
        {#if why}
          <div class="why" style:color={look?.color ?? "var(--text-2)"}>{why}</div>
        {/if}
        {#if routerName}
          <div class="router-hint" data-router-hint>
            {t(
              "On save, firc writes {name} to the router and saves the router's configuration, along with changes made in the router itself and not yet saved.",
            ).replace("{name}", () => routerName)}
          </div>
        {/if}
        <div class="line-clip">
          <div class="line">
            {#if up && live}
              <span class="it"
                ><span class="sep" aria-hidden="true">·</span><ArrowDownUp size={15} /><span
                  >↓ <span class="rate">{formatRate(live.rxBps, t)}</span> · ↑
                  <span class="rate">{formatRate(live.txBps, t)}</span></span
                ></span
              >
              {#each listening as ib (ib.port)}
                <span class="it"
                  ><span class="sep" aria-hidden="true">·</span><span
                    >:{ib.port} ↓ <span class="rate">{formatRate(ib.rxBps, t)}</span> · ↑
                    <span class="rate">{formatRate(ib.txBps, t)}</span></span
                  ></span
                >
              {/each}
            {:else if sourcesText}
              <span class="it wraps"
                ><span class="sep" aria-hidden="true">·</span>{#if subscriptions.length > 0}<RSS
                    size={15}
                  />{:else}<Link size={15} />{/if}<span>{sourcesText}</span></span
              >
            {/if}
            <span class="it wraps"
              ><span class="sep" aria-hidden="true">·</span><LayoutList size={15} /><span
                >{groupsText}</span
              ></span
            >
          </div>
        </div>
      </div>
      <div class="acts">
        <Tooltip value={t(tunnel.enable ? "Switch the tunnel off" : "Switch the tunnel on")}>
          <Switch
            class="enable-tunnel"
            aria-label={t(tunnel.enable ? "Switch the tunnel off" : "Switch the tunnel on")}
            bind:checked={tunnel.enable}
          />
        </Tooltip>
        {#if !tunnel.desync}
          <Tooltip value={t(saved ? "Refresh subscriptions" : "Save the tunnel first")}>
            <Button
              small
              inactive={!saved || subscriptions.length === 0}
              onclick={() => void store.refresh(tunnel.id)}
            >
              <Refresh size={20} />
            </Button>
          </Tooltip>
        {/if}
        <Tooltip value={t("Restart")}>
          <Button small inactive={!saved || !tunnel.enable} onclick={restart}>
            <RotateCcw size={20} />
          </Button>
        </Tooltip>
        <Tooltip value={t("Delete")}>
          <Button small onclick={remove}>
            <Delete size={20} />
          </Button>
        </Tooltip>
        <Tooltip value={t(open ? "Collapse" : "Expand")}>
          <Collapsible.Trigger aria-label={t(open ? "Collapse" : "Expand")}>
            {#if open}
              <GroupCollapse size={20} />
            {:else}
              <GroupExpand size={20} />
            {/if}
          </Collapsible.Trigger>
        </Tooltip>
      </div>
    </div>

    {#if refusal}
      <div class="refusal" role="alert">
        {#if refusal.field}<code>{refusal.field}</code>{/if}
        {refusal.error}
      </div>
    {/if}

    <Collapsible.Content forceMount>
      {#snippet child({ props, open })}
        {#if open}
          <div {...props} class="body" transition:slide>
            {#if tunnel.desync}
              <DesyncSection {store} bind:tunnel />
            {:else}
              <SourcesSection {store} bind:tunnel />
              <NodesSection {store} bind:tunnel />
              <FailoverSection {store} bind:tunnel />
              <InboundsSection {store} bind:tunnel />
            {/if}
          </div>
        {/if}
      {/snippet}
    </Collapsible.Content>
  </Collapsible.Root>
</div>

<style>
  .card {
    --tunnel-line: color-mix(in oklab, var(--text-2) 30%, transparent);
    background: var(--bg-medium);
    border: 1px solid var(--tunnel-line);
    border-radius: 0.5rem;
    margin-bottom: 1rem;
    overflow: hidden;
  }
  .body {
    border-top: 1px solid var(--tunnel-line);
  }
  .body > :global(.sec + .sec) {
    border-top: 1px solid var(--tunnel-line);
  }
  .head {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 0.5rem 0.5rem 0.5rem 0.9rem;
    min-height: 52px;
    background: var(--bg-light);
  }
  .st {
    width: 26px;
    height: 26px;
    border-radius: 50%;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: color-mix(in oklab, currentColor 18%, transparent);
  }
  .meta {
    display: flex;
    flex-direction: column;
    gap: 3px;
    flex: 1 1 auto;
    min-width: 0;
  }
  .title-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 10px;
  }
  .title {
    font-size: 1.3rem;
    font-weight: 600;
  }
  .description {
    flex: 0 1 auto;
    field-sizing: content;
    min-width: 6rem;
    max-width: 16rem;
    font: 400 1rem var(--font);
    color: var(--text-2);
    background: transparent;
    border: none;
    border-bottom: 1px solid transparent;
    padding: 0.1rem 0.2rem;
  }
  .description:hover,
  .description:focus {
    border-bottom-color: var(--bg-light-extra);
    color: var(--text);
    outline: none;
  }
  .description.invalid {
    border-bottom-color: var(--red);
  }
  .description-error {
    color: var(--red);
    font-size: 0.8rem;
  }
  .num {
    width: 3ch;
    box-sizing: content-box;
    font: 600 1.3rem var(--font);
    color: var(--text);
    background: transparent;
    border: none;
    border-bottom: 1px solid var(--bg-light-extra);
    padding: 0 0.2rem;
  }
  .num:focus {
    outline: none;
    border-bottom-color: var(--text-2);
  }
  .num.invalid {
    border-bottom-color: var(--red);
  }
  .why,
  .router-hint {
    font-size: 0.8rem;
    overflow-wrap: anywhere;
  }
  .router-hint {
    color: var(--text-2);
  }
  .badge.mono {
    font-family: var(--font-mono, monospace);
  }
  .line-clip {
    overflow: hidden;
  }
  .line {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    row-gap: 3px;
    margin-left: -16px;
    color: var(--text-2);
    font-size: 0.8rem;
    font-variant-numeric: tabular-nums;
  }
  .line :global(svg) {
    flex: none;
  }
  .it {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    white-space: nowrap;
    min-width: 0;
  }
  .rate {
    display: inline-block;
    min-width: 10.5ch;
    font-variant-numeric: tabular-nums;
  }
  .it.wraps {
    white-space: normal;
  }
  .sep {
    flex: none;
    width: 4px;
    padding-left: 6px;
    text-align: center;
  }
  .badge {
    font-size: 0.75rem;
    font-weight: 600;
    padding: 2px 8px;
    border-radius: 1rem;
    background: var(--bg-light-extra);
    color: var(--text-2);
  }
  .badge.green {
    background: color-mix(in oklab, var(--green) 18%, transparent);
    color: var(--green);
  }
  .badge.toned {
    background: color-mix(in oklab, var(--tone) 18%, transparent);
    color: var(--tone);
  }
  .acts {
    display: flex;
    align-items: center;
    gap: 0.2rem;
  }
  .acts :global([data-switch-root]) {
    margin: 0 0.3rem;
  }
  .refusal {
    color: var(--red);
    font-size: 0.9rem;
    padding: 10px 14px;
  }
  @media (max-width: 700px) {
    .head {
      flex-wrap: wrap;
    }
    .acts {
      width: 100%;
      justify-content: flex-end;
    }
  }
</style>
