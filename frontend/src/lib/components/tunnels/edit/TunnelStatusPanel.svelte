<!-- Верх карточки туннеля: состояние словами, связь, трафик и действия над туннелем. -->
<script lang="ts">
	import { Badge, ConfirmModal, Toggle, type StatusDotVariant } from '$lib/components/ui';
	import * as api from '$lib/api/tunnels';
	import type { Tunnel } from '$lib/api/tunnels';
	import { canCheck } from '$lib/components/tunnels/sections/awgRows';
	import { notifications } from '$lib/stores/notifications';
	import { notifyDeleteFailure, notifyFailure } from '$lib/utils/failure';
	import { formatBytes, formatRelativeTime } from '$lib/utils/format';
	import { serverNow } from '$lib/utils/serverClock';
	import { setTunnelEnabled } from '$lib/utils/setTunnelEnabled';
	import { tunnelStatus } from '$lib/utils/tunnelState';
	import { m } from '$lib/i18n';

	interface Props {
		tunnel: Tunnel;
		ondeleted: () => void;
	}

	let { tunnel: t, ondeleted }: Props = $props();

	const BADGE: Partial<Record<StatusDotVariant, 'ok' | 'warn' | 'err'>> = { success: 'ok', warning: 'warn', error: 'err' };
	/** Дольше WireGuard сеансом без нового рукопожатия не пользуется (REJECT_AFTER_TIME). */
	const HANDSHAKE_ALIVE_S = 180;

	let busy = $state(false);
	let checking = $state(false);
	let deleting = $state(false);
	let askDelete = $state(false);

	const st = $derived(tunnelStatus(t));
	const handshake = $derived(
		t.handshake ? formatRelativeTime(new Date(t.handshake * 1000), serverNow()) : m.tunnel_status_no_handshake_yet(),
	);
	// R055: сервер отвечает, а проверка до своего адреса не достаёт.
	const noInternet = $derived(
		t.check.state === 'down' && !!t.handshake && serverNow() / 1000 - t.handshake < HANDSHAKE_ALIVE_S,
	);

	async function toggle(): Promise<void> {
		busy = true;
		await setTunnelEnabled(t, !t.enabled);
		busy = false;
	}

	async function check(): Promise<void> {
		const { name } = t;
		const failed = (reason: string) => m.tunnel_check_failed({ name, reason });
		checking = true;
		try {
			const r = await api.testConnectivity(t.id);
			if (r.ok) notifications.success(m.tunnels_check_ok({ name, ms: r.latencyMs ?? 0 }));
			else notifications.error(failed(r.reason ?? m.tunnel_state_no_link()));
		} catch (e) {
			notifyFailure(failed, e);
		} finally {
			checking = false;
		}
	}

	async function remove(): Promise<void> {
		const { id, name } = t;
		askDelete = false;
		deleting = true;
		try {
			await api.remove(id);
			notifications.success(m.tunnels_deleted_toast({ name }));
			ondeleted();
		} catch (e) {
			notifyDeleteFailure(name, e);
		} finally {
			deleting = false;
		}
	}
</script>

<section class="kv-section" aria-label={m.tunnels_col_state()}>
	<div class="status-main">
		<Toggle checked={t.enabled} onchange={toggle} loading={busy} disabled={busy} ariaLabel={t.name} spinner="overlay" controlled />
		<Badge state={BADGE[st.tone] ?? 'off'} size="md">{st.text()}</Badge>
		{#if t.stale}<Badge state="warn" size="md">{m.tunnel_state_not_applied()}</Badge>{/if}
		{#if t.reason}<span class="reason">{t.reason}</span>{/if}
	</div>

	{#if noInternet}<p class="hint">{m.tunnel_card_hint_check_down()}</p>{/if}

	<div class="kv-row">
		<span class="kv-label">{m.tunnel_status_last_link()}</span>
		<span class="kv-value">{handshake}</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.overview_traffic_rx()}</span>
		<span class="kv-value">{formatBytes(t.rx)}</span>
	</div>
	<div class="kv-row">
		<span class="kv-label">{m.overview_traffic_tx()}</span>
		<span class="kv-value">{formatBytes(t.tx)}</span>
	</div>

	<div class="kv-links">
		{#if canCheck(t)}
			<button type="button" class="kv-link" disabled={checking} onclick={() => void check()}>{m.tunnels_menu_check()}</button>
		{/if}
		<button type="button" class="kv-link kv-link-danger" disabled={deleting} onclick={() => (askDelete = true)}>{m.common_delete()}</button>
	</div>
</section>

<ConfirmModal
	open={askDelete}
	title={m.tunnels_modals_delete_tunnel_title()}
	message={`${m.tunnels_modals_delete_tunnel_lead()} «${t.name}»?`}
	onConfirm={remove}
	onClose={() => (askDelete = false)}
/>

<style>
	.status-main {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px 12px;
		margin-bottom: 8px;
	}

	.reason {
		font-size: 14px;
		color: var(--color-text-secondary);
		overflow-wrap: anywhere;
	}

	.hint {
		margin: 0 0 8px;
		font-size: 14px;
		color: var(--color-warning);
	}
</style>
