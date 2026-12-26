<script lang="ts">
    import { TriangleAlert } from 'lucide-svelte';
    import { Badge, Modal, Button, type StatusDotVariant } from '$lib/components/ui';
    import TunnelConfigImportPanel from './TunnelConfigImportPanel.svelte';
    import { edit, type Tunnel } from '$lib/api/tunnels';
    import { notifications } from '$lib/stores/notifications';
    import { backendLabel } from '$lib/utils/backendAvailability';
    import { notifyFailure } from '$lib/utils/failure';
    import { tunnelStatus } from '$lib/utils/tunnelState';
    import { isVpnLink } from '$lib/utils/vpnlink';
    import { tunnelNameError } from '$lib/utils/tunnelName';
    import { m } from '$lib/i18n';

    interface Props {
        open: boolean;
        tunnel: Tunnel;
        /** На странице есть несохранённые правки: замена их сбросит. */
        dirty: boolean;
        onclose: () => void;
        onreplaced: () => void;
    }

    let { open, tunnel, dirty, onclose, onreplaced }: Props = $props();

    const BADGE: Partial<Record<StatusDotVariant, 'ok' | 'warn' | 'err'>> = { success: 'ok', warning: 'warn', error: 'err' };

    let loading = $state(false);
    let importContent = $state('');
    let newName = $state('');
    let activeTab = $state<'file' | 'paste' | 'vpn'>('file');
    let vpnPasteInput = $state('');
    let linkPreview = $state('');
    let wasOpen = $state(false);
    // Неизменённое имя не отправляется и не проверяется.
    let nameError = $derived(newName !== tunnel.name ? tunnelNameError(newName) : '');
    const st = $derived(tunnelStatus(tunnel));

    // Reset state when modal opens (only once per open cycle so store updates
    // don't wipe user edits).
    $effect(() => {
        if (!open) {
            wasOpen = false;
            return;
        }
        if (wasOpen) return;
        wasOpen = true;
        importContent = '';
        newName = tunnel.name;
        activeTab = 'file';
        vpnPasteInput = '';
        linkPreview = '';
        loading = false;
    });

    async function handleReplace() {
        const content = importContent.trim();
        if (!content || nameError) return;

        // Auto-detect vpn:// in paste tab (vpn tab already decodes via VpnLinkPasteImport)
        if (activeTab === 'paste' && isVpnLink(content)) {
            notifications.error(m.tunnel_edit_replace_use_link_tab());
            return;
        }

        const { id, name } = tunnel;
        loading = true;
        try {
            await edit(id, { conf: content, ...(newName !== name && { name: newName }) });
            notifications.success(m.tunnel_edit_replace_done());
            onclose();
            onreplaced();
        } catch (e) {
            notifyFailure((reason) => m.tunnel_edit_replace_failed({ name, reason }), e);
        } finally {
            loading = false;
        }
    }
</script>

<Modal {open} title={m.tunnel_edit_replace_title()} size="lg" {onclose}>
    <div class="replace-info">
        <span class="replace-tunnel-label">{tunnel.link?.ndms ?? tunnel.id}</span>
        <span class="replace-dot">&middot;</span>
        <span>{backendLabel(tunnel.backend)}</span>
        <span class="replace-dot">&middot;</span>
        <Badge state={BADGE[st.tone] ?? 'off'}>{st.text()}</Badge>
    </div>

    <div class="replace-warning">
        <TriangleAlert size={16} aria-hidden="true" style="flex-shrink: 0; margin-top: 1px;" />
        <div>
            {m.tunnel_card_replace_warning()}
            {#if dirty}<br />{m.tunnel_card_replace_dirty()}{/if}
        </div>
    </div>

    <TunnelConfigImportPanel
        variant="modal"
        bind:importContent
        bind:activeTab
        bind:vpnPasteInput
        bind:linkPreview
    />

    <div class="name-field">
        <label class="field-label" for="replace-name">{m.tunnel_edit_replace_name()}</label>
        <input type="text" id="replace-name" class="name-input" bind:value={newName} placeholder={tunnel.name}>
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
