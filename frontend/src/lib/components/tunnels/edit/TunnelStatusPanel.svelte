<!-- Верх карточки туннеля: состояние словами, связь, трафик и действия над туннелем. -->
<script lang="ts">
	import { Button, Badge, ConfirmModal, KvRow, Toggle } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import type { SystemInfo, Tunnel } from '$lib/api/tunnels';
	import { backendUnavailable } from '$lib/utils/backendAvailability';
	import ConvertBackend from './ConvertBackend.svelte';
	import { canCheck } from '$lib/components/tunnels/sections/awgRows';
	import { phobosTroubles } from '$lib/components/tunnels/phobos/state.svelte';
	import TunnelDiagModal from '$lib/components/tunnels/TunnelDiagModal.svelte';
	import TunnelSpeedModal from '$lib/components/tunnels/speed/TunnelSpeedModal.svelte';
	import { ticking } from '$lib/utils/countdown.svelte';
	import { formatBytes, formatRelativeTime, formatUptimeClock } from '$lib/utils/format';
	import { latencyText } from '$lib/utils/latencyText';
	import { serverNow } from '$lib/utils/serverClock';
	import { setTunnelEnabled } from '$lib/utils/setTunnelEnabled';
	import { checkLink, downloadConf, removeTunnel, restartTunnel } from '$lib/utils/tunnelActions';
	import { badgeState, holdNote, isLive, tunnelStatus } from '$lib/utils/tunnelState';
	import { m } from '$lib/i18n';

	interface Props {
		tunnel: Tunnel;
		/** Сведения о системе; `null` — ещё не пришли. */
		info?: SystemInfo | null;
		ondeleted: () => void;
	}

	let { tunnel: t, info = null, ondeleted }: Props = $props();

	/** Дольше WireGuard сеансом без нового рукопожатия не пользуется (REJECT_AFTER_TIME). */
	const HANDSHAKE_ALIVE_S = 180;

	let busy = $state(false);
	let acting = $state(false);
	let askDelete = $state(false);
	let diagnosing = $state(false);
	let measuring = $state(false);
	let converting = $state(false);

	const convertible = $derived(t.backend === 'kernel');
	const convertOff = $derived(backendUnavailable('nativewg', info));
	/** Модуль ядра роутеру не подходит, а прошивка поднимет туннель сама: предложить у причины. */
	const offerConvert = $derived(convertible && !!info && !info.backends.kernel.available && !convertOff);

	const trouble = phobosTroubles();
	const st = $derived(trouble(t) ?? tunnelStatus(t));
	const live = $derived(isLive(t));
	const held = $derived(holdNote(t));
	const clock = ticking(() => (live && t.upSince ? Infinity : 0));
	const latency = $derived(live ? latencyText(t.check) : '');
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

	async function run(job: (t: Tunnel) => Promise<unknown>): Promise<void> {
		acting = true;
		await job(t);
		acting = false;
	}

	async function remove(): Promise<void> {
		askDelete = false;
		acting = true;
		if (await removeTunnel(t)) ondeleted();
		acting = false;
	}
</script>

<section class="kv-section" aria-label={m.tunnels_col_state()}>
	<div class="status-main">
		<Toggle checked={t.enabled} onchange={toggle} loading={busy} disabled={busy} ariaLabel={t.name} spinner="overlay" controlled />
		<Badge state={badgeState(st.tone)} size="md">{st.text()}</Badge>
		{#if t.stale}<Badge state="warn" size="md">{m.tunnel_state_not_applied()}</Badge>{/if}
		{#if t.reason}<span class="reason">{t.reason}</span>{/if}
	</div>

	{#if offerConvert}
		<Plate class="convert-offer">
			{m.tunnel_convert_offer()}
			<Button variant="link" onclick={() => (converting = true)}>{m.tunnel_convert_action()}</Button>
		</Plate>
	{/if}
	{#if held}<p class="hint">{held}</p>{/if}
	{#if noInternet}<p class="hint">{m.tunnel_card_hint_check_down()}</p>{/if}

	{#if live && t.upSince}
		<KvRow label={m.tunnel_status_uptime()} value={formatUptimeClock(serverNow(clock.now) / 1000 - t.upSince)} />
	{/if}
	<KvRow label={m.tunnel_status_last_link()} value={handshake} />
	{#if latency}<KvRow label={m.tunnel_status_latency()} value={latency} />{/if}
	<KvRow label={m.tunnel_status_volume()} value={`${formatBytes(t.rx, 1)} / ${formatBytes(t.tx, 1)}`} />

	<div class="kv-links">
		{#if canCheck(t)}
			<Button variant="link" disabled={acting} onclick={() => void run(checkLink)}>{m.tunnels_menu_check()}</Button>
		{/if}
		<Button variant="link" onclick={() => (diagnosing = true)}>{m.tunnel_card_diagnose()}</Button>
		{#if canCheck(t)}
			<Button variant="link" onclick={() => (measuring = true)}>{m.tunnels_menu_speed()}</Button>
		{/if}
		{#if t.relayPort === undefined}
			<Button variant="link" disabled={acting} onclick={() => void run(downloadConf)}>{m.tunnels_menu_conf()}</Button>
		{/if}
		{#if t.enabled}
			<Button variant="link" disabled={acting} onclick={() => void run(restartTunnel)}>{m.tunnels_menu_restart()}</Button>
		{/if}
		{#if convertible}
			<Button variant="link" disabled={!!convertOff} title={convertOff || undefined} onclick={() => (converting = true)}>{m.tunnel_convert_action()}</Button>
		{/if}
		<Button variant="link-danger" disabled={acting} onclick={() => (askDelete = true)}>{m.common_delete()}</Button>
	</div>
	{#if convertible && convertOff}<p class="kv-desc">{m.tunnel_convert_action()}: {convertOff}</p>{/if}
</section>

{#if converting}
	<ConvertBackend tunnel={t} onclose={() => (converting = false)} />
{/if}

{#if diagnosing}
	<TunnelDiagModal tunnel={t} onclose={() => (diagnosing = false)} />
{/if}

{#if measuring}
	<TunnelSpeedModal tunnel={t} onclose={() => (measuring = false)} />
{/if}

<ConfirmModal
	open={askDelete}
	title={m.tunnels_modals_delete_tunnel_title()}
	message={`${m.tunnels_modals_delete_tunnel_lead()} «${t.name}»?`}
	secondary={m.tunnel_delete_sites()}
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

	/* Предложение перевода — голубое и над строками раздела: свой отступ снизу. */
	.status-main + :global(.convert-offer) {
		margin: 0 0 8px;
		border-color: transparent;
		background: var(--color-accent-tint);
	}

	.hint {
		margin: 0 0 8px;
		font-size: 14px;
		color: var(--color-warning);
		overflow-wrap: anywhere;
	}
</style>
