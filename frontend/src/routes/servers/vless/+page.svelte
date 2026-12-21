<script lang="ts">
	import { m } from '$lib/i18n';
	import { onMount } from 'svelte';
	import { PageContainer, PageHeader, EmptyState } from '$lib/components/layout';
	import { ServersPageSkeleton } from '$lib/components/servers';
	import VlessServerSection from '$lib/components/servers/vless/VlessServerSection.svelte';
	import { EXTERNAL_ACCESS_LABELS } from '$lib/components/servers/external-access/connectionLabels';
	import { IngressData } from '$lib/components/servers/ingressData.svelte';

	const data = new IngressData();

	onMount(() => {
		const unsub = data.subscribe();
		void data.loadXray();
		return unsub;
	});
</script>

<svelte:head>
	<title>{m.nav_item_srv_vless()} - AWG Manager</title>
</svelte:head>

<PageContainer width="full">
	<PageHeader title={m.nav_item_srv_vless()} description={EXTERNAL_ACCESS_LABELS.vlessSubtitle} />

	{#if data.xray}
		<VlessServerSection status={data.xray} onrefresh={() => data.loadXray()} />
	{:else if data.loadError.xray}
		<EmptyState title={m.servers_page_load_error()} description={data.loadError.xray} />
	{:else}
		<ServersPageSkeleton count={1} />
	{/if}
</PageContainer>
