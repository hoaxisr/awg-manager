<!-- Раздел «ProtonVPN»: вход, подключение и ключ. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { wan as readWans, type WanEntry } from '$lib/api/tunnels';
	import MoreSettings from '$lib/components/routing/MoreSettings.svelte';
	import { Button } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import { notifyFailed, type TunnelControls } from './controls.svelte';
	import { addressTaken, keyNotice, tunnelRoute, wanLabel } from './proton';
	import type { ProtonControls } from './proton.svelte';
	import ProtonAdvanced from './ProtonAdvanced.svelte';
	import ProtonCreate from './ProtonCreate.svelte';
	import ProtonImport from './ProtonImport.svelte';
	import ProtonLogin from './ProtonLogin.svelte';
	import ProtonServers from './ProtonServers.svelte';
	import Rows from './Rows.svelte';
	import type { VpnRow } from './rows';
	import { scanViaLabel } from './scanVia';
	import ScanViaEditor from './ScanViaEditor.svelte';
	import StateNotice from './StateNotice.svelte';
	import type { FreeVpnState } from './state.svelte';
	import VpnDetail from './VpnDetail.svelte';

	interface Props {
		st: FreeVpnState;
		controls: TunnelControls;
		/** Действия над аккаунтом и подключением ProtonVPN. */
		pc: ProtonControls;
		/** Подключение одно: у ключа один адрес, второго модуль не создаст. */
		row?: VpnRow;
	}

	let { st, controls, pc, row }: Props = $props();

	let wans = $state.raw<WanEntry[]>([]);
	onMount(() => void readWans().then((w) => (wans = w), notifyFailed));

	let editing = $state<'servers' | 'import' | 'via' | null>(null);

	const account = $derived(st.data?.proton ?? null);
	const route = $derived(st.data?.config.protonApiRoute?.ifname ?? '');
	const busy = $derived(pc.acting !== null);
	const notice = $derived(account && st.data ? keyNotice(account, st.data, tunnelRoute(st.routes, route) !== undefined) : null);
	/** Почему туннель сейчас не создать и не переключить: модуль занят WARP либо ключ негоден. */
	const blocked = $derived.by(() => {
		if (st.data?.getWarp.running) return m.m_freevpn_proton_blocked();
		return notice?.tone === 'error' ? m.m_freevpn_proton_key_first() : '';
	});
	const wan = $derived(st.coreTunnels.find((t) => t.id === row?.id)?.wan ?? 'auto');
	const wanName = $derived(wanLabel(wan, wans, st.coreTunnels));
	const direct = $derived(wan === 'auto' || 'iface' in wan);

	const FIX = {
		rekey: { label: m.m_freevpn_proton_rekey, act: () => pc.rekey() },
		refresh: { label: m.m_freevpn_proton_refresh, act: () => pc.refresh() },
		import: { label: m.m_freevpn_proton_import_again, act: openImport },
	};

	function openImport(): void {
		pc.importError = null;
		editing = 'import';
	}
	function openVia(): void {
		editing = 'via';
		// Подключение могло появиться или упасть без события для этой страницы.
		void st.reloadTunnels();
	}
</script>

{#snippet fixKey()}
	{#if notice?.fix}
		{@const fix = FIX[notice.fix]}
		<Button variant={notice.tone === 'error' ? 'primary' : 'secondary'} size="md" loading={pc.acting === notice.fix} disabled={busy} onclick={fix.act}>
			{fix.label()}
		</Button>
	{/if}
	{#if notice?.detour}<Button variant="link" disabled={busy} onclick={openVia}>{m.m_freevpn_proton_cause_pick()}</Button>{/if}
{/snippet}

{#snippet escape()}
	{#if row && direct}<a class="kv-link" href="/tunnels/{encodeURIComponent(row.id)}?tab=routing">{m.m_freevpn_proton_through_tunnel()}</a>{/if}
{/snippet}

{#snippet advanced()}
	{#if account}
		<ProtonAdvanced controls={pc} {account} {row} wan={wanName} via={scanViaLabel(route, st.routes)} onvia={openVia} onimport={openImport} />
	{/if}
{/snippet}

<section class="kv-section">
	<h2 class="kv-title">ProtonVPN</h2>
	{#if !account}
		<ProtonLogin
			error={pc.loginError}
			loading={pc.acting === 'login'}
			{busy}
			{route}
			routes={st.routes}
			onlogin={(via) => pc.login(via)}
			onimport={openImport}
		/>
	{:else if notice}
		<StateNotice tone={notice.tone} text={notice.text} action={notice.fix || notice.detour ? fixKey : undefined}>{notice.title}</StateNotice>
	{/if}

	{#if row}
		<VpnDetail
			{row}
			checks={st.checks[row.id] ?? []}
			locale={locale.current}
			busy={busy || !account}
			{blocked}
			explained={notice?.tone === 'error'}
			switching={pc.acting === 'swap'}
			{...controls.for(row.id)}
			onswitch={() => (editing = 'servers')}
			{escape}
		>
			{@render advanced()}
		</VpnDetail>
	{:else if account}
		<ProtonCreate
			controls={pc}
			servers={account.servers}
			targets={st.targets}
			taken={addressTaken(st.usedIpv4, st.usedIpv4By)}
			{wans}
			info={st.system}
			preferred={st.routes.find((r) => r.name === route)?.tunnelId ?? ''}
			{blocked}
			locale={locale.current}
		/>
		<div class="more"><Rows><MoreSettings>{@render advanced()}</MoreSettings></Rows></div>
	{/if}
</section>

{#if editing === 'servers' && row && account}
	<ProtonServers
		title={m.m_freevpn_switch()}
		servers={account.servers}
		current={row.endpoint}
		currentLabel={m.m_freevpn_proton_current()}
		pickLabel={m.m_freevpn_proton_pick()}
		via={wanName}
		pinging={pc.pinging}
		silent={pc.silent}
		{busy}
		locale={locale.current}
		onping={() => pc.ping(wan)}
		onpick={async (server) => {
			if (await pc.swap(row, server)) editing = null;
		}}
		onclose={() => (editing = null)}
	/>
{/if}

{#if editing === 'import'}
	<ProtonImport
		saving={pc.acting === 'import'}
		error={pc.importError}
		replaces={account !== null}
		onsave={async (confs) => {
			if ((await pc.import(confs)) || !pc.importError) editing = null;
		}}
		onclose={() => (editing = null)}
	/>
{/if}

<ScanViaEditor
	open={editing === 'via'}
	title={m.m_freevpn_proton_via()}
	desc={m.m_freevpn_proton_via_desc()}
	value={route}
	routes={st.routes}
	saving={pc.acting === 'route'}
	onsave={async (via) => {
		if (await pc.saveRoute(via)) editing = null;
	}}
	onclose={() => (editing = null)}
/>

<style>
	.more {
		margin-top: 20px;
	}
</style>
