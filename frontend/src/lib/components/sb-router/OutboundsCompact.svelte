<!--
  Источник дизайна: singbox-router/project/screens/MainExpert.jsx (OutboundsCompact)
-->

<script lang="ts">
  import { goto } from '$app/navigation';
  import { m } from '$lib/i18n';
  import type { SingboxProxyGroup, SingboxRouterOutbound, Subscription, SubscriptionGroup } from '$lib/types';
  import type { OutboundGroup } from '$lib/components/routing/singboxRouter/outboundOptions';
  import { Badge, Button } from '$lib/components/ui';
  import { Edit3, Trash2 } from 'lucide-svelte';
  import { isSubscriptionOutbound, outboundDisplay } from './outboundLabel';
  import { AUTOLIST_TARGET_OUTBOUND } from '$lib/components/routing/singboxRouter/outboundOptions';
  import { outboundDeleteBlockReasons, type OutboundUsageInput } from './outboundUsage';
  import { COMPOSITE_OUTBOUND_TYPES, resolveCompositeOutboundView } from './compositeOutboundDisplay';

  interface Props {
    outbounds: SingboxRouterOutbound[];
    onEdit: (tag: string) => void;
    onDelete?: (tag: string) => void;
    /** Subscriptions, to resolve sub-<hash> composite tags to their names. */
    subscriptions?: Subscription[];
    /** Сводные группы подписок — имя вместо agg-тега и бейдж «группа» (#572). */
    groups?: SubscriptionGroup[];
    usage?: Omit<OutboundUsageInput, 'tag'>;
    /** Живые clash-группы (`now`) — для строки «активен: …» у композитов. */
    proxyGroups?: SingboxProxyGroup[];
    /** Каталог outbound-опций — для человекочитаемых имён участников. */
    outboundOptions?: OutboundGroup[];
  }

  let {
    outbounds,
    onEdit,
    onDelete,
    subscriptions = [],
    groups = [],
    usage,
    proxyGroups = [],
    outboundOptions = [],
  }: Props = $props();


  // Активный участник композита — только по живому clash `now`: без
  // запущенного движка выбор urltest/selector неизвестен, и фолбэк
  // «первый в списке» вводил бы в заблуждение.
  function activeView(o: SingboxRouterOutbound) {
    if (!COMPOSITE_OUTBOUND_TYPES.has(o.type)) return null;
    const now = proxyGroups.find((g) => g.tag === o.tag)?.now;
    if (!now) return null;
    return resolveCompositeOutboundView(o.tag, outbounds, outboundOptions, subscriptions, proxyGroups);
  }

  function toneFor(type: string): 'success' | 'accent' | 'info' | 'muted' | 'error' {
    if (type === 'direct') return 'muted';
    if (type === 'selector' || type === 'urltest' || type === 'loadbalance' || type === 'fallback') return 'accent';
    return 'info';
  }

  function kindLabel(o: SingboxRouterOutbound): string {
    if (isSubscriptionOutbound(o, subscriptions)) return 'subscription';
    if (o.type === 'selector' || o.type === 'urltest' || o.type === 'loadbalance' || o.type === 'fallback') return 'composite';
    return o.type;
  }

  // #572: outbound'ы подписок/групп живут в слоте 13-subscriptions —
  // generic-редактор router-слота их менять не может (падал бы с
  // «outbound not found»). Редактирование — в своих разделах.
  function editBlockReason(o: SingboxRouterOutbound): string | null {
    if (isSubscriptionOutbound(o, subscriptions))
      return m.sb_router_outbounds_edit_in_subs();
    // Служебный outbound автолиста: его привязкой управляет спутник.
    if (o.tag === AUTOLIST_TARGET_OUTBOUND) return m.sb_router_outbounds_edit_autolist();
    return null;
  }

  // Один проход по конфигу на список вместо O(outbounds × конфиг) на строку.
  const deleteReasons = $derived(usage ? outboundDeleteBlockReasons(outbounds, usage) : null);

  /** Удаление служебного outbound автолиста запрещено: им владеет спутник. */
  function deleteBlockReason(o: SingboxRouterOutbound, reason: string | null): string | null {
    if (o.tag === AUTOLIST_TARGET_OUTBOUND) return m.sb_router_outbounds_delete_autolist();
    return reason;
  }
</script>

<div class="list">
  {#each outbounds as o (o.tag)}
    {@const d = outboundDisplay(o, subscriptions, groups)}
    {@const deleteReason = deleteBlockReason(o, deleteReasons?.get(o.tag) ?? null)}
    {@const editReason = editBlockReason(o)}
    {@const av = activeView(o)}
    {@const group = groups.find((g) => g.tag === o.tag)}
    <div class="row">
      <span class="dot" data-tone={toneFor(o.type)}></span>
      <button
        type="button"
        class="meta-btn"
        disabled={!group && editReason !== null}
        title={group ? m.subscriptions_groups_servers({ label: group.label }) : editReason ?? undefined}
        onclick={() => group ? goto(`/subscriptions/groups/${encodeURIComponent(group.id)}`) : onEdit(o.tag)}
      >
        <div class="meta">
          <div class="tag">{d.title}</div>
          <div class="sub">{d.subtitle}</div>
          {#if av}
            <div class="active-line" title={m.sb_router_outbounds_current_choice({ type: o.type === 'selector' || o.type === 'fallback' ? o.type : 'urltest' })}>
              <span class="active-dot" aria-hidden="true"></span>
              <span class="active-label">{m.sb_router_outbounds_active({ label: av.activeMemberLabel })}</span>
              {#if av.otherMemberTags.length > 0}
                <span class="active-rest">+{av.otherMemberTags.length}</span>
              {/if}
            </div>
          {/if}
        </div>
      </button>
      <Badge variant="default" size="sm">{group ? m.sb_router_outbounds_kind_group() : kindLabel(o)}</Badge>
      <div class="actions">
        {#if group}
          <Button
            ariaLabel={m.subscriptions_groups_servers({ label: group.label })}
            href={`/subscriptions/groups/${encodeURIComponent(group.id)}`}
          >
            {m.nav_servers()}
          </Button>
        {:else}
          <button
            type="button"
            class="route-action-btn"
            disabled={editReason !== null}
            onclick={() => onEdit(o.tag)}
            aria-label={m.sb_router_outbounds_edit_aria({ tag: o.tag })}
            title={editReason ?? m.sb_router_outbounds_edit_title({ title: d.title })}
          >
            <Edit3 size={15} />
          </button>
        {/if}
        {#if onDelete}
          <button
            type="button"
            class="route-action-btn danger"
            disabled={deleteReason !== null}
            onclick={() => onDelete(o.tag)}
            aria-label={m.sb_router_outbounds_delete_aria({ tag: o.tag })}
            title={deleteReason ?? m.sb_router_outbounds_delete_title({ title: d.title })}
          >
            <Trash2 size={15} />
          </button>
        {/if}
      </div>
    </div>
  {/each}
  {#if outbounds.length === 0}
    <div class="empty">{m.sb_router_outbounds_none()}</div>
  {/if}
</div>

<style>
  .list {
    display: flex;
    flex-direction: column;
  }
  .row {
    transition: background-color 0.15s ease;
    display: grid;
    grid-template-columns: 6px minmax(0, 1fr) auto auto;
    align-items: center;
    gap: 10px;
    padding: 8px 14px;
    border-bottom: 1px solid rgba(255, 255, 255, 0.04);
  }

  @media (hover: hover) and (pointer: fine) {
    .row:hover {
      background: color-mix(in srgb, var(--bg-hover) 70%, transparent);
    }
  }
  .dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--text-muted);
    flex-shrink: 0;
  }
  .dot[data-tone='success'] { background: var(--color-success, #22c55e); }
  .dot[data-tone='accent'] { background: var(--accent); }
  .dot[data-tone='info'] { background: var(--color-info, #3b82f6); }
  .dot[data-tone='error'] { background: var(--color-error, #dc2626); }
  .meta-btn {
    min-width: 0;
    padding: 0;
    border: 0;
    background: transparent;
    color: inherit;
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .meta {
    flex: 1;
    min-width: 0;
  }
  .tag {
    font-family: var(--font-mono);
    font-size: 12px;
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sub {
    font-size: 11px;
    color: var(--text-muted);
  }
  .active-line {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: 11px;
    color: var(--text-secondary);
    min-width: 0;
    max-width: 100%;
  }
  .active-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--color-success, #22c55e);
    flex-shrink: 0;
  }
  .active-label {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .active-rest {
    color: var(--text-muted);
    flex-shrink: 0;
  }
  .actions {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .empty {
    padding: 14px;
    color: var(--text-muted);
    text-align: center;
    font-size: 12px;
  }
</style>
