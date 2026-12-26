<script lang="ts">
    import { TriangleAlert } from 'lucide-svelte';
    import { Badge, Modal, Button } from '$lib/components/ui';
    import TunnelConfigImportPanel from './TunnelConfigImportPanel.svelte';
    import { api } from '$lib/api/client';
    import { notifications } from '$lib/stores/notifications';
    import { notifyFailure } from '$lib/utils/failure';
    import { TONE_BADGE, type TunnelState } from '$lib/utils/legacyTunnelState';
    import { isVpnLink } from '$lib/utils/vpnlink';
    import { tunnelNameError } from '$lib/utils/tunnelName';
    import { m } from '$lib/i18n';
    import type { AWGTunnel } from '$lib/types';

    interface Props {
        open: boolean;
        tunnelId: string;
        tunnelName: string;
        /** Туннель включён: замена конфига его перезапустит. */
        running: boolean;
        /** Состояние — то же, что в карточке. */
        liveState: TunnelState;
        backendLabel: string;
        ndmsName: string;
        onclose: () => void;
        onreplaced?: () => void;
    }

    let {
        open = $bindable(false),
        tunnelId,
        tunnelName,
        running,
        liveState,
        backendLabel,
        ndmsName,
        onclose,
        onreplaced
    }: Props = $props();

    let loading = $state(false);
    let importContent = $state('');
    let newName = $state('');
    let activeTab = $state<'file' | 'paste' | 'vpn'>('file');
    let vpnPasteInput = $state('');
    let linkPreview = $state('');
    let wasOpen = $state(false);
    // Сервер валидирует длину имени только при его изменении
    // (internal/api/tunnels_crud.go) — иначе неизменённое старое длинное имя
    // ловилось бы полем, хотя запрос его даже не тронет.
    let nameError = $derived(newName !== tunnelName ? tunnelNameError(newName) : '');

    // Reset state when modal opens (only once per open cycle so polling-tick
    // re-runs don't wipe user edits).
    $effect(() => {
        if (!open) {
            wasOpen = false;
            return;
        }
        if (wasOpen) return;
        wasOpen = true;
        importContent = '';
        newName = tunnelName;
        activeTab = 'file';
        vpnPasteInput = '';
        linkPreview = '';
        loading = false;
    });

    async function handleReplace() {
        let content = importContent.trim();
        if (!content || nameError) return;

        // Auto-detect vpn:// in paste tab (vpn tab already decodes via VpnLinkPasteImport)
        if (activeTab === 'paste' && isVpnLink(content)) {
            notifications.error(m.tunnel_edit_replace_use_link_tab());
            return;
        }

        loading = true;
        try {
            const result = await api.replaceConfig(tunnelId, content, newName !== tunnelName ? newName : undefined);
            if (result.warnings?.length) {
                result.warnings.forEach((w: string) => notifications.warning(w));
            }
            if (result.startError) {
                notifications.warning(m.tunnel_detail_saved_not_started({ reason: result.startError }));
            } else {
                notifications.success(m.tunnel_edit_replace_done());
            }
            onclose();
            onreplaced?.();
        } catch (e) {
            notifyFailure((reason) => m.tunnel_edit_replace_failed({ name: tunnelName, reason }), e);
            const data = (e as { body?: { data?: Pick<AWGTunnel, 'startError' | 'warnings'> } } | undefined)?.body?.data;
            if (data?.startError) {
                notifications.warning(m.tunnel_edit_replace_failed_not_started({ reason: data.startError }));
            }
            data?.warnings?.forEach((w) => notifications.warning(w));
        } finally {
            loading = false;
        }
    }
</script>

<Modal {open} title={m.tunnel_edit_replace_title()} size="lg" {onclose}>
    <div class="replace-info">
        <span class="replace-tunnel-label">{ndmsName}</span>
        <span class="replace-dot">&middot;</span>
        <span>{backendLabel}</span>
        <span class="replace-dot">&middot;</span>
        <Badge state={TONE_BADGE[liveState.tone]}>{liveState.label}</Badge>
    </div>

    {#if running}
        <div class="replace-warning">
            <TriangleAlert size={16} aria-hidden="true" style="flex-shrink: 0; margin-top: 1px;" />
            {m.tunnel_edit_replace_warning()}
        </div>
    {/if}

    <TunnelConfigImportPanel
        variant="modal"
        bind:importContent
        bind:activeTab
        bind:vpnPasteInput
        bind:linkPreview
    />

    <div class="name-field">
        <label class="field-label" for="replace-name">{m.tunnel_edit_replace_name()}</label>
        <input type="text" id="replace-name" class="name-input" bind:value={newName} placeholder={tunnelName}>
        <div class="field-hint">{m.tunnel_edit_replace_name_hint()}</div>
        <p class="error-text" class:visible={!!nameError}>{nameError}</p>
    </div>

    {#snippet actions()}
        <Button variant="secondary" onclick={onclose} disabled={loading}>{m.common_cancel()}</Button>
        <Button variant="primary" onclick={handleReplace} disabled={!importContent.trim() || !!nameError} loading={loading}>
            {m.tunnels_replace()}
        </Button>
    {/snippet}
</Modal>

<style>
    .replace-info {
        display: flex;
        align-items: center;
        gap: 6px;
        font-size: 0.75rem;
        color: var(--text-muted);
        margin-bottom: 12px;
    }

    .replace-tunnel-label {
        font-weight: 600;
        color: var(--text-secondary);
    }

    .replace-dot {
        color: var(--text-muted);
    }

    .replace-warning {
        display: flex;
        align-items: flex-start;
        gap: 8px;
        padding: 10px 14px;
        background: rgba(224, 175, 104, 0.08);
        border: 1px solid rgba(224, 175, 104, 0.25);
        border-radius: 6px;
        font-size: 0.75rem;
        color: var(--warning, #e0af68);
        margin-bottom: 12px;
    }

    .name-field {
        margin-top: 16px;
    }

    .field-label {
        display: block;
        font-size: 0.75rem;
        font-weight: 500;
        color: var(--text-secondary);
        margin-bottom: 4px;
    }

    .name-input {
        width: 100%;
        padding: 8px 12px;
        font-size: 0.875rem;
        background: var(--bg-primary);
        border: 1px solid var(--border);
        border-radius: 6px;
        color: var(--text-primary);
    }

    .name-input:focus {
        outline: none;
        border-color: var(--accent);
    }

    .field-hint {
        font-size: 0.6875rem;
        color: var(--text-muted);
        margin-top: 2px;
    }
</style>
