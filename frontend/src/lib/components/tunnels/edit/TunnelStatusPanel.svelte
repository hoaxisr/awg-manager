<!-- Верх карточки туннеля: состояние словами, связь, трафик и действия над туннелем. -->
<script lang="ts">
	import { ChartLine, Lock, Radio, Trash2 } from 'lucide-svelte';
	import { Badge, Button, ConfirmModal, PingButton, Toggle, TrafficChartModal } from '$lib/components/ui';
	import TunnelReferencedModal from '../TunnelReferencedModal.svelte';
	import { watchLinkChecks } from '../linkChecks.svelte';
	import { tunnels } from '$lib/stores/tunnels';
	import { formatBytes, formatDuration, formatRelativeTime, secondsSince } from '$lib/utils/format';
	import { checkTunnelLink, removeTunnel, toggleTunnel } from '$lib/utils/tunnelActions';
	import { linkCheckEnabled, TONE_BADGE, tunnelPing, tunnelState } from '$lib/utils/tunnelState';
	import { isTunnelOn } from '$lib/utils/tunnelStatus';
	import { m } from '$lib/i18n';
	import type { TunnelListItem, TunnelReferencedError } from '$lib/types';

	interface Props {
		/** Живая строка туннеля из общего списка. */
		tunnel: TunnelListItem;
		ondeleted: () => void;
	}

	let { tunnel: t, ondeleted }: Props = $props();

	const connectivity = tunnels.connectivityMap;
	let now = $state(Date.now());
	let busy = $state(false);
	let checking = $state(false);
	let deleting = $state(false);
	let askDelete = $state(false);
	let chartOpen = $state(false);
	let referenced = $state<TunnelReferencedError | null>(null);

	watchLinkChecks(() => [t], () => $connectivity);

	$effect(() => {
		const timer = setInterval(() => (now = Date.now()), 1000);
		return () => clearInterval(timer);
	});

	const conn = $derived($connectivity.get(t.id));
	const on = $derived(isTunnelOn(t.status));
	const st = $derived(tunnelState(t, conn, now));
	const ping = $derived(tunnelPing(t, conn));
	const canCheck = $derived((t.status === 'running' || t.status === 'broken') && !t.hasAddressConflict && linkCheckEnabled(t));
	const handshake = $derived.by(() => {
		void now;
		return t.lastHandshake ? formatRelativeTime(t.lastHandshake) : m.tunnel_status_no_handshake_yet();
	});
	const uptime = $derived.by(() => {
		void now;
		return t.startedAt ? formatDuration(secondsSince(t.startedAt)) : '';
	});
	const lockNote = $derived(t.locked ? m.tunnels_card_locked_title() : undefined);

	async function toggle(): Promise<void> {
		busy = true;
		await toggleTunnel(t);
		busy = false;
	}

	async function check(): Promise<void> {
		checking = true;
		await checkTunnelLink(t.id, t.name);
		checking = false;
	}

	async function remove(): Promise<void> {
		askDelete = false;
		deleting = true;
		const r = await removeTunnel(t);
		deleting = false;
		if (r === 'deleted') ondeleted();
		else if (r !== 'failed') referenced = r;
	}
</script>

<section class="card status" aria-label={m.tunnels_col_state()}>
	<div class="status-main">
		<Toggle
			checked={on}
			onchange={toggle}
			loading={busy}
			disabled={t.locked || t.hasAddressConflict}
			ariaLabel={t.name}
			spinner="overlay"
			controlled
		/>
		<Badge state={TONE_BADGE[st.tone]} size="md">{st.label}</Badge>
		{#if st.reason}<span class="reason">{st.reason}</span>{/if}
		{#if t.locked}<span class="locked"><Lock size={13} aria-hidden="true" /> {lockNote}</span>{/if}
	</div>

	<dl class="facts">
		{#if ping}
			<div>
				<dt>{m.tunnel_ping_label()}</dt>
				<dd>
					<PingButton
						label={ping.label}
						state={ping.state}
						title={ping.title}
						{checking}
						ariaLabel={m.tunnel_ping_aria({ name: t.name, ping: ping.label })}
						refreshIcon
						onclick={() => void check()}
					/>
				</dd>
			</div>
		{/if}
		<div>
			<dt>{m.tunnel_status_last_link()}</dt>
			<dd>{handshake}</dd>
		</div>
		{#if on && uptime}
			<div>
				<dt>{m.tunnel_status_uptime()}</dt>
				<dd>{uptime}</dd>
			</div>
		{/if}
		<div>
			<dt>{m.overview_traffic_rx()}</dt>
			<dd>{formatBytes(t.rxBytes ?? 0)}</dd>
		</div>
		<div>
			<dt>{m.overview_traffic_tx()}</dt>
			<dd>{formatBytes(t.txBytes ?? 0)}</dd>
		</div>
	</dl>

	<div class="actions">
		{#if canCheck}
			<Button variant="secondary" size="sm" loading={checking} onclick={() => void check()}>
				{#snippet iconBefore()}<Radio size={14} aria-hidden="true" />{/snippet}
				{m.tunnels_menu_check()}
			</Button>
		{/if}
		<Button variant="secondary" size="sm" onclick={() => (chartOpen = true)}>
			{#snippet iconBefore()}<ChartLine size={14} aria-hidden="true" />{/snippet}
			{m.tunnels_menu_traffic_chart()}
		</Button>
		<Button variant="outline-danger" size="sm" disabled={t.locked} title={lockNote} loading={deleting} onclick={() => (askDelete = true)}>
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

<TunnelReferencedModal open={referenced !== null} details={referenced} tunnelName={t.name} onclose={() => (referenced = null)} />

{#if chartOpen}
	<TrafficChartModal open tunnelId={t.id} tunnelName={t.name} ifaceName={t.interfaceName ?? ''} onclose={() => (chartOpen = false)} />
{/if}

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

	.reason,
	.locked {
		font-size: 14px;
		color: var(--color-text-secondary);
	}

	.locked {
		display: inline-flex;
		align-items: center;
		gap: 4px;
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

	/* Высота кнопки пинга: без неё строка значений прыгает, когда пинг появляется. */
	.facts dd {
		display: flex;
		align-items: center;
		min-height: 24px;
		margin: 0;
		font-size: 14px;
		color: var(--color-text-primary);
	}

	.facts dd :global(.ping-btn) {
		max-width: none;
		margin-left: -7px;
	}

	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
	}
</style>
