<script lang="ts">
	import { m } from '$lib/i18n';
	import { onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { servers } from '$lib/stores/servers';
	import { systemInfo } from '$lib/stores/system';
	import { PageContainer, PageHeader, EmptyState } from '$lib/components/layout';
	import { StoreStatusBadge, Button } from '$lib/components/ui';
	import {
		ManagedServerBackupToolbar,
		ManagedServerDriftBanner,
		ServersPageSkeleton,
	} from '$lib/components/servers';
	import WgServerSection from '$lib/components/servers/wireguard/WgServerSection.svelte';
	import WgServerEditor from '$lib/components/servers/wireguard/WgServerEditor.svelte';
	import { IngressData } from '$lib/components/servers/ingressData.svelte';
	import { dedupBy } from '$lib/utils/dedupBy';
	import { serversSkeletonCount, clampSkeletonCount } from '$lib/stores/skeletonCounts';

	const data = new IngressData();

	onMount(() => {
		const unsubServers = servers.subscribe(() => {});
		const unsubIngress = data.subscribe();
		void data.loadIngressSettings();
		void data.loadLanSegments();
		// Один запрос на страницу: адрес для клиентов во всех разделах и окнах.
		void api.getWANIP().then((ip) => (wanIP = ip)).catch(() => {});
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
		await data.ingressLock(async () => {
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
			notifications.error(e instanceof Error ? e.message : m.common_error());
		}
	}

</script>

<svelte:head>
	<title>{m.nav_item_srv_wireguard()} - AWG Manager</title>
</svelte:head>

<PageContainer width="full">
	<PageHeader title={m.nav_item_srv_wireguard()} description={m.servers_wireguard_page_desc()}>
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
		<EmptyState
			title={m.servers_page_load_error()}
			description={snap.error ?? m.servers_page_list_failed()}
		/>
	{:else if serverCount === 0}
		<EmptyState title={m.servers_page_empty_title()} description={m.servers_page_empty_desc()} />
	{:else}
		{#each managedServers as server (server.interfaceName)}
			<WgServerSection
				kind="managed"
				{server}
				stats={managedStatsMap[server.interfaceName] ?? null}
				{wanIP}
				{routerIP}
				onconfigure={() => (editing = { kind: 'managed', id: server.interfaceName })}
			/>
		{/each}
		{#each serverList as server (server.id)}
			<WgServerSection
				kind="system"
				{server}
				{wanIP}
				{routerIP}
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
			engine={data.engine}
			lanSegmentOptions={data.lanSegments}
			{wanIP}
			existingListenPorts={occupiedListenPorts}
			supportsAwg31={!!$systemInfo.data?.supportsWireguardASC3}
			{setIngress}
			onclose={() => (editing = null)}
		/>
	{/if}
</PageContainer>
