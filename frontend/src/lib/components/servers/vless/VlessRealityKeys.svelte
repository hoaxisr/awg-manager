<script lang="ts">
	// Ключи Reality в окне точки входа: публичный ключ (копирование), short ID и
	// перевыпуск с подтверждением — сразу, отдельно от «Сохранить».
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { copyToClipboard } from '$lib/utils/clipboard';
	import { ConfirmModal } from '$lib/components/ui';
	import type { XrayRealityState } from '$lib/types/xray';

	interface Props {
		realityState: XrayRealityState | null;
		/** Открыто подтверждение или идёт запрос: окно под ним закрывать нельзя. */
		onbusy: (busy: boolean) => void;
		onchanged: (fresh: XrayRealityState) => void;
	}

	let { realityState, onbusy, onchanged }: Props = $props();

	let asking = $state(false);
	let regenerating = $state(false);

	$effect(() => onbusy(asking || regenerating));

	async function copyPbk(): Promise<void> {
		if (await copyToClipboard(realityState?.settings?.public_key || '')) {
			notifications.success(m.servers_xray_reality_pbk_copied());
		}
	}

	async function regenerate(): Promise<void> {
		regenerating = true;
		try {
			const fresh = await api.updateXrayReality({ regenerate_keys: true });
			notifications.success(m.servers_xray_reality_regen_done());
			asking = false;
			onchanged(fresh);
		} catch (e) {
			notifyActionFailure(m.servers_xray_reality_regen_failed(), e);
		} finally {
			regenerating = false;
		}
	}
</script>

{#if realityState?.settings?.public_key}
	<div>
		<div class="kv-row">
			<span class="kv-label">Public key (pbk)</span>
			<span class="kv-value kv-mono vless-key">{realityState.settings.public_key}</span>
		</div>
		{#if realityState.settings.short_ids?.length}
			<div class="kv-row">
				<span class="kv-label">Short ID (sid)</span>
				<span class="kv-value kv-mono">{realityState.settings.short_ids[0]}</span>
			</div>
		{/if}
		<div class="kv-links">
			<button type="button" class="kv-link" onclick={() => void copyPbk()}>{m.common_copy()}</button>
			<button type="button" class="kv-link" disabled={regenerating} onclick={() => (asking = true)}>
				{m.servers_xray_reality_change_keys()}
			</button>
		</div>
	</div>
{/if}

<ConfirmModal
	open={asking}
	title={m.servers_xray_reality_change_keys()}
	message={m.servers_xray_reality_regen_confirm()}
	confirmLabel={m.servers_xray_reality_change_keys()}
	variant="danger"
	busy={regenerating}
	onConfirm={regenerate}
	onClose={() => !regenerating && (asking = false)}
/>

<style>
	.vless-key {
		overflow-wrap: anywhere;
	}
</style>
