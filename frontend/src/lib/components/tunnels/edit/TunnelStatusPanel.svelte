<!-- Верх карточки туннеля: состояние словами, связь, трафик и действия над туннелем. -->
<script lang="ts">
	import { Radio, Trash2 } from 'lucide-svelte';
	import { Badge, Button, ConfirmModal, Toggle, type StatusDotVariant } from '$lib/components/ui';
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

<section class="card status" aria-label={m.tunnels_col_state()}>
	<div class="status-main">
		<Toggle checked={t.enabled} onchange={toggle} loading={busy} disabled={busy} ariaLabel={t.name} spinner="overlay" controlled />
		<Badge state={BADGE[st.tone] ?? 'off'} size="md">{st.text()}</Badge>
		{#if t.reason}<span class="reason">{t.reason}</span>{/if}
	</div>

	{#if noInternet}<p class="hint">{m.tunnel_card_hint_check_down()}</p>{/if}

	<dl class="facts">
		<div>
			<dt>{m.tunnel_status_last_link()}</dt>
			<dd>{handshake}</dd>
		</div>
		<div>
			<dt>{m.overview_traffic_rx()}</dt>
			<dd>{formatBytes(t.rx)}</dd>
		</div>
		<div>
			<dt>{m.overview_traffic_tx()}</dt>
			<dd>{formatBytes(t.tx)}</dd>
		</div>
	</dl>

	<div class="actions">
		{#if canCheck(t)}
			<Button variant="secondary" size="sm" loading={checking} onclick={() => void check()}>
				{#snippet iconBefore()}<Radio size={14} aria-hidden="true" />{/snippet}
				{m.tunnels_menu_check()}
			</Button>
		{/if}
		<Button variant="outline-danger" size="sm" loading={deleting} onclick={() => (askDelete = true)}>
			{#snippet iconBefore()}<Trash2 size={14} aria-hidden="true" />{/snippet}
			{m.common_delete()}
		</Button>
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
	.status {
		display: flex;
		flex-direction: column;
		gap: 16px;
		margin-bottom: 20px;
	}

	.status-main {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px 12px;
	}

	.reason {
		font-size: 14px;
		color: var(--color-text-secondary);
		overflow-wrap: anywhere;
	}

	.hint {
		margin: 0;
		font-size: 14px;
		color: var(--color-warning);
	}

	.facts {
		display: flex;
		flex-wrap: wrap;
		gap: 12px 32px;
		margin: 0;
	}

	.facts dt {
		font-size: 12px;
		color: var(--color-text-muted);
	}

	.facts dd {
		margin: 0;
		font-size: 14px;
		color: var(--color-text-primary);
	}

	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
	}
</style>
