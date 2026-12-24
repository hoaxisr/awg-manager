<script lang="ts">
	import { m } from '$lib/i18n';
	import { onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { servers } from '$lib/stores/servers';
	import { systemInfo } from '$lib/stores/system';
	import { LoadError, PageContainer, PageHeader } from '$lib/components/layout';
	import { StoreStatusBadge, Button } from '$lib/components/ui';
	import {
		ManagedServerBackupToolbar,
		ManagedServerDriftBanner,
		ServersPageSkeleton,
	} from '$lib/components/servers';
	import WgServerSection from '$lib/components/servers/wireguard/WgServerSection.svelte';
	import WgServerEditor from '$lib/components/servers/wireguard/WgServerEditor.svelte';
	import { IngressData } from '$lib/components/servers/ingressData.svelte';
	import { withSettingsLock } from '$lib/components/sb-router/settingsActions';
	import { notifyFailure } from '$lib/utils/failure';
	import { dedupBy } from '$lib/utils/dedupBy';
	import { serversSkeletonCount, clampSkeletonCount } from '$lib/stores/skeletonCounts';

	const data = new IngressData();

	onMount(() => {
		const unsubServers = servers.subscribe(() => {});
		const unsubIngress = data.subscribe();
		void data.loadIngressSettings();
		void data.loadLanSegments();
		// Один запрос на страницу: адрес для клиентов во всех разделах и окнах.
		void api
			.getWANIP()
			.then((ip) => (wanIP = ip))
			.catch(() => (wanFailed = true));
		// Имя KeenDNS попадает в .conf только при прямом доступе. Не прочитали —
		// показываем WAN IP: сам .conf собирает бэкенд, он спросит роутер заново.
		void api
			.getWizardKeenDNS('xray')
			.then((d) => (keenDns = d.mode === 'direct' ? d.domain : ''))
			.catch(() => {});
		return () => {
			unsubServers();
			unsubIngress();
		};
	});

	let snap = $derived($servers);
	// Дубликат ключа в keyed each роняет страницу целиком — отбрасываем, как рельс.
	let serverList = $derived(dedupBy(snap.data?.servers ?? [], (s) => s.id, { warnTag: 'system server' }));
	let managedServers = $derived(
		dedupBy(snap.data?.managed ?? [], (s) => s.interfaceName, { warnTag: 'managed server' }),
	);
	let managedStatsMap = $derived(snap.data?.managedStats ?? {});
	let loading = $derived(snap.status === 'idle' || snap.status === 'loading');
	let routerIP = $derived($systemInfo.data?.routerIP ?? '');
	let serverCount = $derived(managedServers.length + serverList.length);

	let wanIP = $state('');
	let wanFailed = $state(false);
	let keenDns = $state('');
	// Открытое окно сервера; id null — создание.
	let editing = $state<{ kind: 'managed' | 'system'; id: string | null } | null>(null);

	// Память формы скелетона: число серверов прошлого визита.
	$effect(() => {
		if (serverCount > 0) serversSkeletonCount.set(clampSkeletonCount(serverCount, 2));
	});

	let occupiedListenPorts = $derived.by<number[]>(() => {
		const ports = new Set<number>();
		for (const s of [...managedServers, ...serverList]) {
			if (Number.isInteger(s.listenPort) && s.listenPort > 0) ports.add(s.listenPort);
		}
		return [...ports];
	});

	async function setIngress(ref: string, enabled: boolean) {
		await withSettingsLock(async () => {
			const s = await api.singboxRouterGetSettings();
			const set = new Set(s.ingressInterfaces ?? []);
			if (enabled) set.add(ref);
			else set.delete(ref);
			const next = [...set];
			await api.singboxRouterPutSettings({ ...s, ingressInterfaces: next });
			data.singboxIngress = next;
		});
	}

	async function unmarkServer(id: string) {
		try {
			const fresh = await api.unmarkServerInterface(id);
			servers.applyMutationResponse(fresh);
			notifications.success(m.servers_page_unmarked({ id }));
		} catch (e) {
			const name = serverList.find((s) => s.id === id)?.description || id;
			notifyFailure((reason) => m.servers_wg_unmark_failed({ name, reason }), e);
		}
	}

</script>

<PageContainer width="full">
	<PageHeader description={m.servers_wireguard_page_desc()}>
		{#snippet actions()}
			<Button variant="primary" size="md" onclick={() => (editing = { kind: 'managed', id: null })}>{m.servers_page_add()}</Button>
			<ManagedServerBackupToolbar showExport={managedServers.length > 0} />
			<StoreStatusBadge store={servers} />
		{/snippet}
	</PageHeader>

	<ManagedServerDriftBanner />

	{#if loading}
		<ServersPageSkeleton count={$serversSkeletonCount} />
	{:else if snap.status === 'error' && !snap.data}
		<LoadError title={m.servers_page_load_error()} error={snap.error} onretry={() => servers.refetch()} />
	{:else if serverCount === 0}
		<div class="kv-plate">
			<b>{m.servers_page_empty_title()}</b>
			<span>{m.servers_page_empty_desc()}</span>
			<div class="kv-actions">
				<Button variant="primary" onclick={() => (editing = { kind: 'managed', id: null })}>
					{m.servers_page_add()}
				</Button>
			</div>
		</div>
	{:else}
		{#each managedServers as server (server.interfaceName)}
			<WgServerSection
				kind="managed"
				{server}
				stats={managedStatsMap[server.interfaceName] ?? null}
				{wanIP}
				{wanFailed}
				{keenDns}
				{routerIP}
				lanSegmentOptions={data.lanSegments}
				onconfigure={() => (editing = { kind: 'managed', id: server.interfaceName })}
			/>
		{/each}
		{#each serverList as server (server.id)}
			<WgServerSection
				kind="system"
				{server}
				{wanIP}
				{wanFailed}
				{keenDns}
				{routerIP}
				lanSegmentOptions={data.lanSegments}
				onconfigure={() => (editing = { kind: 'system', id: server.id })}
				onunmark={unmarkServer}
			/>
		{/each}
	{/if}

	{#if editing}
		<WgServerEditor
			kind={editing.kind}
			serverId={editing.id}
			ingressRefs={data.singboxIngress}
			ingressLoaded={data.ingressLoaded}
			engine={data.engine}
			lanSegmentOptions={data.lanSegments}
			{wanIP}
			{wanFailed}
			{keenDns}
			{routerIP}
			existingListenPorts={occupiedListenPorts}
			supportsAwg31={!!$systemInfo.data?.supportsWireguardASC3}
			{setIngress}
			onclose={() => (editing = null)}
		/>
	{/if}
</PageContainer>
