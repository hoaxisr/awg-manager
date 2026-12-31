<!--
  Выходы через AWG (15-awg.json): direct с bind_interface на интерфейс
  AWG-туннеля. Секция сама ведёт свой CRUD — у outbound'ов AWG свой
  эндпоинт и свой стор (awgTags), с конфигом маршрутизатора они не делятся.
-->

<script lang="ts">
  import { m } from '$lib/i18n';
  import { api } from '$lib/api/client';
  import { awgTags } from '$lib/stores/awgTags';
  import { showOutboundReferencedError } from '$lib/utils/outboundReferenced';
  import { notifications } from '$lib/stores/notifications';
  import { Badge, ConfirmModal } from '$lib/components/ui';
  import { Edit3, Trash2 } from 'lucide-svelte';
  import AwgOutboundEditModal from '$lib/components/routing/singboxRouter/AwgOutboundEditModal.svelte';
  import type { AWGOutboundInput } from '$lib/types';
  import SidePanel from './SidePanel.svelte';

  const list = $derived($awgTags.data ?? []);

  let addOpen = $state(false);
  let editTag = $state<string | null>(null);
  const editTarget = $derived(editTag !== null ? list.find((o) => o.tag === editTag) : undefined);
  let deleteTag = $state<string | null>(null);
  let deleteBusy = $state(false);

  async function saveNew(o: AWGOutboundInput): Promise<void> {
    await api.addAWGOutbound(o);
    addOpen = false;
    await awgTags.refetch();
  }

  async function saveEdit(o: AWGOutboundInput): Promise<void> {
    if (editTag === null) return;
    try {
      await api.updateAWGOutbound(editTag, o);
    } catch (e) {
      if (!showOutboundReferencedError(e, editTag, m.tunnels_entity_outbound())) throw e;
    }
    editTag = null;
    await awgTags.refetch();
  }

  async function confirmDelete(): Promise<void> {
    if (deleteTag === null) return;
    deleteBusy = true;
    try {
      await api.deleteAWGOutbound(deleteTag);
      await awgTags.refetch();
      notifications.success(m.sb_router_awg_outbound_deleted());
    } catch (e) {
      if (!showOutboundReferencedError(e, deleteTag, m.tunnels_entity_outbound())) {
        notifications.error(m.sb_router_common_error({ message: e instanceof Error ? e.message : String(e) }));
      }
    } finally {
      deleteBusy = false;
      deleteTag = null;
    }
  }
</script>

<SidePanel
  section="awgOutbounds"
  title={m.sb_router_awg_outbounds_title()}
  count={String(list.length)}
  actionLabel="+ Outbound"
  actionVariant="filled"
  onAction={() => (addOpen = true)}
>
  <div class="cap">{m.sb_router_awg_outbounds_cap()}</div>
  <div class="list">
    {#each list as o (o.tag)}
      <div class="row">
        <button type="button" class="meta-btn" onclick={() => (editTag = o.tag)}>
          <div class="tag">{o.tag}</div>
          <div class="sub">{o.label} · {o.iface}</div>
        </button>
        {#if o.dnsViaInterface}<Badge variant="default" size="sm">DNS</Badge>{/if}
        <div class="actions">
          <button
            type="button"
            class="route-action-btn"
            onclick={() => (editTag = o.tag)}
            aria-label={m.sb_router_outbounds_edit_aria({ tag: o.tag })}
          >
            <Edit3 size={15} />
          </button>
          <button
            type="button"
            class="route-action-btn danger"
            onclick={() => (deleteTag = o.tag)}
            aria-label={m.sb_router_outbounds_delete_aria({ tag: o.tag })}
          >
            <Trash2 size={15} />
          </button>
        </div>
      </div>
    {/each}
    {#if list.length === 0}
      <div class="empty">{m.sb_router_awg_outbounds_none()}</div>
    {/if}
  </div>
</SidePanel>

{#if addOpen}
  <AwgOutboundEditModal outbounds={list} onClose={() => (addOpen = false)} onSave={saveNew} />
{/if}

{#if editTarget}
  <AwgOutboundEditModal outbound={editTarget} outbounds={list} onClose={() => (editTag = null)} onSave={saveEdit} />
{/if}

<ConfirmModal
  open={deleteTag !== null}
  title={m.sb_router_awg_outbound_delete_title()}
  message={m.sb_router_expert_outbound_delete_message({ tag: deleteTag ?? '' })}
  busy={deleteBusy}
  onConfirm={confirmDelete}
  onClose={() => { if (!deleteBusy) deleteTag = null; }}
/>

<style>
  .cap {
    padding: 8px 14px;
    border-bottom: 1px solid var(--border);
    font-size: 11px;
    color: var(--text-muted);
  }
  .list {
    display: flex;
    flex-direction: column;
  }
  .row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto auto;
    align-items: center;
    gap: 10px;
    padding: 8px 14px;
    border-bottom: 1px solid rgba(255, 255, 255, 0.04);
  }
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
