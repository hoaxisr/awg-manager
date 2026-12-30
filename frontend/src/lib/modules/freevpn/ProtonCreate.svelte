<!-- Аккаунт ProtonVPN есть, подключения нет: сервер, через что и как подключаться. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { system, type SystemInfo, type WanEntry } from '$lib/api/tunnels';
	import { wanOptions, wanRef } from '$lib/components/tunnels/edit/model';
	import { Button, Dropdown, FormToggle, KvRow } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { autoBackend, backendLabel, backendUnavailable } from '$lib/utils/backendAvailability';
	import { formatMs } from '$lib/utils/format';
	import type { TunnelTarget } from './api';
	import { PROTON_ADDRESS, addressTaken, loadsKnown, parentTunnels, serverPlaceLabel } from './proton';
	import type { ProtonControls } from './proton.svelte';
	import type { ProtonServer } from './protonApi';
	import ProtonServers from './ProtonServers.svelte';
	import Rows from './Rows.svelte';
	import StateNotice from './StateNotice.svelte';

	interface Props {
		controls: ProtonControls;
		servers: ProtonServer[];
		targets: TunnelTarget[];
		usedIpv4: string[];
		wans: WanEntry[];
		/** Туннель, через который вошли: через него и подключаться. */
		preferred: string;
		/** Почему подключить сейчас нельзя; пусто — можно. */
		blocked: string;
		locale: string;
	}

	let { controls, servers, targets, usedIpv4, wans, preferred, blocked, locale }: Props = $props();

	let info = $state.raw<SystemInfo | null>(null);
	// Без ответа вид — средствами Keenetic: откажет само ядро, с причиной.
	onMount(() => void system().then((i) => (info = i), () => {}));

	let picking = $state(false);
	/** Выбор человека; нет — первый в списке: после замера это самый быстрый. */
	let chosen = $state('');
	let through = $state('');
	let kind = $state<'nativewg' | 'kernel' | ''>('');
	let autoswap = $state(true);

	const server = $derived(servers.find((s) => s.endpoint === chosen) ?? servers[0]);
	const loads = $derived(loadsKnown(servers));
	const about = $derived(
		[server?.name, loads && m.m_freevpn_proton_load_is({ load: server.load }), server?.pingMs !== undefined && formatMs(server.pingMs)].filter(Boolean).join(', '),
	);
	const measured = $derived(servers.some((s) => s.pingMs !== undefined));
	const parents = $derived(parentTunnels(targets));
	const options = $derived(wanOptions(wans, parents));
	/** Выбранное могли удалить. */
	const wan = $derived([through, `tunnel:${preferred}`].find((v) => options.some((o) => o.value === v)) ?? 'auto');
	/** WARP, через который подключить нельзя, хотя он на странице есть. */
	const unfit = $derived(targets.find((t) => t.owned && t.isWarp && t.mode === 'kernel'));

	const backend = $derived(kind || autoBackend(info));
	const kinds = $derived(
		(['nativewg', 'kernel'] as const).map((value) => ({ value, label: backendLabel(value), disabled: backendUnavailable(value, info) !== '' })),
	);

	const taken = $derived(addressTaken(targets, usedIpv4));
	const takenBy = $derived(controls.takenBy.join(', ') || taken?.name || '');

	const wanName = $derived(options.find((o) => o.value === wan)?.label ?? '');

	function connect(): void {
		void controls.create(
			{ endpoint: server.endpoint, colo: server.city, mode: backend === 'kernel' ? 'kernel' : 'native', wan: wanRef(wan) },
			autoswap,
		);
	}
</script>

{#if server}
	{#if !blocked}<p class="kv-desc">{m.m_freevpn_proton_ready()}</p>{/if}
	<div class="server">
		<Rows>
			<KvRow label={m.m_freevpn_server()}>
				<span>{serverPlaceLabel(server, locale)}</span>
				<span class="kv-muted">
					{about}
				</span>
				<Button variant="link" onclick={() => (picking = true)}>{m.m_freevpn_proton_pick_other({ count: servers.length })}</Button>
				<Button variant="link" disabled={controls.pinging || controls.acting !== null} onclick={() => controls.ping(wanRef(wan))}>
					{controls.pinging ? m.common_in_progress() : m.m_freevpn_proton_ping()}
				</Button>
			</KvRow>
		</Rows>
		{#if controls.silent}
			<StateNotice tone="warn" text={m.m_freevpn_proton_silent_text()}>{m.m_freevpn_proton_silent()}</StateNotice>
		{:else if loads && !measured}
			<p class="kv-desc">{m.m_freevpn_proton_least_loaded()}</p>
		{/if}
	</div>

	<div class="kv-fields kv-fields-narrow fields">
		<Dropdown
			label={m.m_freevpn_proton_through()}
			value={wan}
			{options}
			hint={m.m_freevpn_proton_through_hint()}
			disabled={controls.acting !== null}
			fullWidth
			onchange={(v) => {
				through = v;
				// Молчали серверы через прежнее подключение.
				controls.silent = false;
			}}
		/>
		{#if unfit}<p class="kv-desc">{m.m_freevpn_proton_through_kernel({ name: unfit.name })}</p>{/if}
		<Dropdown
			label={m.tunnel_edit_kind()}
			value={backend}
			options={kinds}
			disabled={controls.acting !== null}
			fullWidth
			onchange={(v) => (kind = v)}
		/>
		<FormToggle
			size="sm"
			label={m.m_freevpn_if_down_toggle()}
			hint={m.m_freevpn_proton_autoswap_hint()}
			bind:checked={autoswap}
			disabled={controls.acting !== null}
		/>
	</div>

	{#if taken || takenBy}
		<StateNotice tone="warn" text={m.m_freevpn_proton_taken_text()}>
			{takenBy ? m.m_freevpn_proton_taken_by({ address: PROTON_ADDRESS, name: takenBy }) : m.m_freevpn_proton_taken({ address: PROTON_ADDRESS })}
			{#snippet action()}
				<a class="kv-link" href={taken?.id ? `/tunnels/${encodeURIComponent(taken.id)}` : '/tunnels'}>{taken?.id ? m.m_freevpn_proton_delete_open() : m.m_freevpn_proton_taken_open()}</a>
			{/snippet}
		</StateNotice>
	{/if}

	<div class="kv-actions connect">
		<Button variant="primary" size="md" loading={controls.acting === 'create'} disabled={controls.acting !== null || blocked !== ''} onclick={connect}>
			{m.m_freevpn_proton_connect()}
		</Button>
		{#if blocked}<p class="kv-desc">{blocked}</p>{/if}
	</div>
{/if}

{#if picking}
	<ProtonServers
		title={m.m_freevpn_proton_pick_title()}
		{servers}
		current={server?.endpoint ?? ''}
		currentLabel={m.m_freevpn_proton_picked()}
		pickLabel={m.m_freevpn_proton_pick()}
		via={wanName}
		pinging={controls.pinging}
		silent={controls.silent}
		busy={controls.acting !== null}
		{locale}
		onping={() => controls.ping(wanRef(wan))}
		onpick={(s) => {
			chosen = s.endpoint;
			picking = false;
		}}
		onclose={() => (picking = false)}
	/>
{/if}

<style>
	.server {
		margin-top: 10px;
	}
	.server :global(.kv-value) {
		column-gap: 14px;
	}
	.fields {
		margin-top: 18px;
		gap: 16px;
	}
	.connect {
		margin-top: 20px;
	}
</style>
