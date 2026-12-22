<script lang="ts">
	import { m } from '$lib/i18n';
	import { onMount } from 'svelte';
	import { LoadError, PageContainer, PageHeader } from '$lib/components/layout';
	import { ServersPageSkeleton } from '$lib/components/servers';
	import TgProxySection from '$lib/components/servers/telegram/TgProxySection.svelte';
	import { EXTERNAL_ACCESS_LABELS } from '$lib/components/servers/external-access/connectionLabels';
	import { IngressData } from '$lib/components/servers/ingressData.svelte';

	const data = new IngressData();

	onMount(() => {
		const unsub = data.subscribe();
		void data.loadTg();
		return unsub;
	});
</script>

<svelte:head>
	<title>{m.nav_item_srv_telegram()} - AWG Manager</title>
</svelte:head>

<PageContainer width="full">
	<PageHeader title={m.nav_item_srv_telegram()} description={EXTERNAL_ACCESS_LABELS.telegramSubtitle} />

	{#if data.tg}
		<TgProxySection status={data.tg} onrefresh={() => data.loadTg()} />
	{:else if data.loadError.tg}
		<LoadError title={m.servers_tg_load_error()} error={data.loadError.tg} onretry={() => data.loadTg()} />
	{:else}
		<ServersPageSkeleton count={1} />
	{/if}
</PageContainer>
