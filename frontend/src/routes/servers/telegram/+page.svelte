<script lang="ts">
	import { m } from '$lib/i18n';
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { PageContainer, PageHeader, EmptyState } from '$lib/components/layout';
	import { TelegramWebProxyCard, ServersPageSkeleton } from '$lib/components/servers';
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
		<TelegramWebProxyCard
			initialStatus={data.tg}
			onOpenDispatcher={() => goto('/servers/external?focus=dispatcher')}
			onRefreshParent={() => void data.loadTg()}
		/>
	{:else if data.loadError.tg}
		<EmptyState title={m.servers_page_load_error()} description={data.loadError.tg} />
	{:else}
		<ServersPageSkeleton count={1} />
	{/if}
</PageContainer>
