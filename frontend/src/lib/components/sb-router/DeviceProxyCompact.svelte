<!--
  Источник дизайна: singbox-router/project/screens/MainExpert.jsx (DeviceProxyCompact)
  Full implementation reading DeviceProxyConfig + Runtime + Instances + IPCheck.
-->

<script lang="ts">
  import { m } from '$lib/i18n';
  import { onMount } from 'svelte';
  import { Button, Badge } from '$lib/components/ui';
  import { ChevronRight, Trash2, Edit3 } from 'lucide-svelte';
  import { api } from '$lib/api/client';
  import { deviceProxyOutbounds } from '$lib/stores/deviceproxy';
  import {
    outboundDegradedText,
    outboundDisplayLabel,
    outboundLostText,
    outboundName,
    outboundNowTag,
  } from '$lib/utils/deviceProxyOutboundLabel';
  import { deviceProxyStates, type DeviceProxyState } from '$lib/stores/deviceProxyStates';
  import { GENERAL_RULES_OUTBOUND } from '$lib/types';
  import type { DeviceProxyInstance } from '$lib/types';

  interface ListenChoices {
    lanIP: string;
    bridges: { id: string; label: string; ip: string }[];
    singboxRunning: boolean;
  }

  interface Props {
    onConfigure?: () => void;
    bare?: boolean;
    onSelect?: (in_: DeviceProxyInstance) => void;
    onDelete?: (in_: DeviceProxyInstance) => void;
  }

  let { onConfigure, bare = false, onSelect, onDelete }: Props = $props();

  const states = $derived($deviceProxyStates.data ?? []);
  let listenChoices = $state<ListenChoices | null>(null);

  onMount(async () => {
    listenChoices = await api.getDeviceProxyListenChoices().catch(() => null);
  });

  function toneFor({ instance, runtime }: DeviceProxyState): 'success' | 'error' | 'muted' {
    if (!instance.enabled) return 'muted';
    return runtime.alive ? 'success' : 'error';
  }

  function clientListenHost(in_: DeviceProxyInstance): string {
    if (listenChoices) {
      if (in_.listenAll) return listenChoices.lanIP || '0.0.0.0';
      const match = listenChoices.bridges.find((b) => b.id === in_.listenInterface);
      return match?.ip || in_.listenInterface || 'auto';
    }
    return in_.listenAll ? '0.0.0.0' : (in_.listenInterface || 'auto');
  }

  function listenLabelFor(in_: DeviceProxyInstance): string {
    return `${clientListenHost(in_)}:${in_.port}`;
  }

  // Имя outbound'а — НАСТРОЕННЫЙ выбор (конфиг первичен, issue #465):
  // живой selector.now после выключения движка деградирует и показывать
  // его как настройку — враньё. «сейчас: X» и «выход недоступен — через Y»
  // рендерятся отдельными пометками.
  // Каталог выходов (/api/deviceproxy/outbounds) — тот же, что питает dropdown
  // «По умолчанию направлять в»: бейджи резолвят сырые теги в те же подписи.
  const outboundCatalog = $derived($deviceProxyOutbounds.data ?? []);

  function outboundVariantFor(tag: string): 'accent' | 'muted' {
    return tag === 'direct' || tag === GENERAL_RULES_OUTBOUND || tag === '—' ? 'muted' : 'accent';
  }
</script>

{#snippet icon()}<ChevronRight size={12} />{/snippet}

<div class="panel" class:bare>
  {#if states.length > 0}
    <div class="proxy-list">
      {#each states as state (state.instance.id)}
        {@const in_ = state.instance}
        {@const choice = { selectedOutbound: in_.selectedOutbound, runtime: state.runtime }}
        {@const outboundTag = outboundName(choice)}
        {@const outboundLabel = outboundDisplayLabel(outboundTag, outboundCatalog)}
        {@const nowTag = outboundNowTag(choice)}
        {@const lostText = outboundLostText(in_)}
        {@const degradedText = outboundDegradedText(choice, outboundCatalog)}
        <div class="proxy-row">
          <span class="dot" data-tone={toneFor(state)}></span>
          <button
            type="button"
            class="proxy-click"
            class:clickable={!!onSelect}
            onclick={() => onSelect?.(in_)}
            disabled={!onSelect}
          >
            <div class="proxy-info">
              <div class="proxy-main">
                <span class="ty">mixed</span>
                <span class="mono listen" title={listenLabelFor(in_)}>{listenLabelFor(in_)}</span>
              </div>
              <div class="proxy-sub">
                {#if in_.enabled && state.runtime.alive}
                  <Badge variant="success" size="sm" mono>active</Badge>
                {:else}
                  <Badge variant="muted" size="sm" mono>{m.sb_router_device_proxy_off()}</Badge>
                {/if}
                {#if lostText}
                  <span class="degraded">{lostText}</span>
                {:else}
                  <span class="arrow">→</span>
                  <span class="outbound-wrap">
                    <Badge variant={outboundVariantFor(outboundTag)} size="sm" mono>{outboundLabel}</Badge>
                  </span>
                  {#if in_.enabled && degradedText}
                    <span class="degraded" title={outboundTag === GENERAL_RULES_OUTBOUND ? undefined : m.sb_router_device_proxy_missing_exit({ label: outboundLabel })}>{degradedText}</span>
                  {:else if in_.enabled && nowTag}
                    <span class="now mono">{m.sb_router_device_proxy_now({ tag: outboundDisplayLabel(nowTag, outboundCatalog) })}</span>
                  {/if}
                {/if}
              </div>
            </div>
          </button>
          <div class="proxy-actions">
            {#if onSelect}
              <button
                type="button"
                class="route-action-btn"
                onclick={() => onSelect(in_)}
                aria-label={m.sb_router_device_proxy_edit_aria({ name: in_.name || in_.id })}
                title={m.sb_router_device_proxy_edit_title({ name: in_.name || in_.id })}
              >
                <Edit3 size={15} />
              </button>
            {/if}

            {#if onDelete}
              <button
                type="button"
                class="route-action-btn danger"
                onclick={() => onDelete(in_)}
                aria-label={m.sb_router_device_proxy_delete_aria({ name: in_.name || in_.id })}
                title={m.sb_router_device_proxy_delete_title({ name: in_.name || in_.id })}
              >
                <Trash2 size={15} />
              </button>
            {/if}
          </div>
        </div>
      {/each}
    </div>
  {:else if $deviceProxyStates.error}
    <div class="info">
      <div class="title">{m.sb_router_device_proxy_load_failed()}</div>
      <div class="sub error">{$deviceProxyStates.error}</div>
    </div>
  {:else if !$deviceProxyStates.data}
    <div class="info">
      <div class="title">{m.sb_router_device_proxy_loading()}</div>
      <div class="sub">device proxy</div>
    </div>
  {:else}
    <div class="empty">
      {m.sb_router_device_proxy_empty()}
    </div>
  {/if}
  {#if !bare && onConfigure}
    <Button variant="ghost" size="sm" onclick={onConfigure} iconBefore={icon}>
      {m.sb_router_common_configure()}
    </Button>
  {/if}
</div>

<style>
  .panel {
    background: var(--bg-secondary);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    padding: 14px;
    display: flex;
    align-items: flex-start;
    gap: 14px;
  }
  .proxy-list {
    flex: 1;
    width: 100%;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .proxy-row {
    transition: background-color 0.15s ease;
    display: grid;
    grid-template-columns: 8px minmax(0, 1fr) auto;
    align-items: center;
    gap: 10px;
    width: 100%;
    min-width: 0;
    padding: 10px 14px;
    box-sizing: border-box;
    border-bottom: 1px solid rgba(255, 255, 255, 0.04);
  }
  .proxy-click {
    min-width: 0;
    width: 100%;
    text-align: left;
    background: transparent;
    border: 0;
    font-family: inherit;
    color: inherit;
    cursor: default;
    display: block;
    padding: 0;
  }
  .proxy-click:disabled {
    opacity: 1;
  }
  .proxy-click.clickable {
    cursor: pointer;
  }
  .proxy-click.clickable:hover {
    background: transparent;
  }
  .ty {
    font-size: 11px;
    color: var(--text-muted);
    font-family: var(--font-mono);
  }
  .arrow {
    color: var(--text-muted);
  }
  @media (hover: hover) and (pointer: fine) {
    .proxy-row:hover {
      background: color-mix(in srgb, var(--bg-hover) 70%, transparent);
    }
  }
  .proxy-row:last-child {
    border-bottom: 0;
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--text-muted);
    flex-shrink: 0;
  }
  .dot[data-tone='success'] {
    background: var(--color-success, #22c55e);
  }
  .dot[data-tone='error'] {
    background: var(--color-error, #dc2626);
  }
  .empty {
    flex: 1;
    min-width: 0;
    padding: 14px;
    color: var(--text-muted);
    text-align: center;
    font-size: 12px;
  }
  .info, .proxy-info {
    flex: 1;
    min-width: 0;
  }
  .proxy-info {
    display: grid;
    gap: 0.25rem;
  }
  .title {
    font-weight: 600;
    font-size: 13px;
    color: var(--text-primary);
  }
  .sub {
    font-size: 12px;
    color: var(--text-muted);
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .proxy-main {
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    overflow: hidden;
  }
  .proxy-sub {
    min-width: 0;
    margin-top: 4px;
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    overflow: hidden;
  }
  .listen {
    font-size: 12px;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .outbound-wrap {
    min-width: 0;
    display: inline-flex;
    max-width: 100%;
    overflow: hidden;
  }
  /* Живой selector.now, когда он отличается от настроенного выхода. */
  .now {
    font-size: 11px;
    color: var(--text-muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  /* Деградация (#465): настроенный выход недоступен — трафик через fallback. */
  .degraded {
    font-size: 11px;
    color: var(--color-warning, #d97706);
  }
  .outbound-wrap :global(.badge) {
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .proxy-actions {
    display: inline-flex;
    align-items: center;
    justify-content: flex-end;
    gap: 4px;
    min-width: 0;
    justify-self: end;
  }
  .proxy-actions > .route-action-btn {
    flex-shrink: 0;
  }
  .proxy-row > .proxy-click {
    min-width: 0;
  }
  .sub.error {
    color: var(--color-error, #dc2626);
  }
  .mono {
    font-family: var(--font-mono);
    color: var(--text-secondary);
  }

  @media (max-width: 768px) {
    .panel {
      flex-direction: column;
      align-items: stretch;
    }
    .sub {
      gap: 4px;
    }

    .proxy-click,
    .proxy-info,
    .proxy-main,
    .proxy-sub {
      min-width: 0;
      max-width: 100%;
    }
  }
  /* Bare mode для embed внутри SidePanel — без double chrome */
  .panel.bare {
    background: transparent;
    border: 0;
    border-radius: 0;
    padding: 0;
    display: block;
  }
</style>
