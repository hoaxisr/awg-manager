<script lang="ts">
	import { m } from '$lib/i18n';
	import { onMount } from 'svelte';
	import { page } from '$app/stores';
	import { PageContainer, PageHeader, EmptyState } from '$lib/components/layout';
	import { Button } from '$lib/components/ui';
	import { CDNDispatcherCard, ExternalAccessWizard, ServersPageSkeleton } from '$lib/components/servers';
	import { EXTERNAL_ACCESS_LABELS } from '$lib/components/servers/external-access/connectionLabels';
	import { IngressData } from '$lib/components/servers/ingressData.svelte';

	const data = new IngressData();

	onMount(() => {
		const unsub = data.subscribe();
		void data.loadDispatcher();
		return unsub;
	});

	let wizardOpen = $state(false);

	// Диспетчер служебный: раздел нужен, пока он запущен, в нём есть маршруты
	// или на страницу перешли «к диспетчеру» из настроек VLESS/Telegram.
	// Показанный раз раздел остаётся до ухода со страницы: иначе «Стоп»
	// убрал бы карточку из-под руки вместе с кнопкой запуска.
	let dispatcherPinned = $state(false);
	let showDispatcher = $derived(
		dispatcherPinned ||
			$page.url.searchParams.get('focus') === 'dispatcher' ||
			!!data.dispatcher?.running ||
			(data.dispatcher?.routes?.length ?? 0) > 0,
	);
	$effect(() => {
		if (showDispatcher) dispatcherPinned = true;
	});
</script>

<svelte:head>
	<title>{m.nav_item_srv_external()} - AWG Manager</title>
</svelte:head>

<PageContainer width="full">
	<PageHeader title={m.nav_item_srv_external()} description={EXTERNAL_ACCESS_LABELS.sectionSubtitle}>
		{#snippet actions()}
			<Button variant="primary" size="md" onclick={() => (wizardOpen = true)}>
				{EXTERNAL_ACCESS_LABELS.wizardButton}
			</Button>
		{/snippet}
	</PageHeader>

	{#if data.dispatcher}
		{#if showDispatcher}
			<CDNDispatcherCard
				onStatusChange={(running) => {
					if (data.dispatcher) data.dispatcher = { ...data.dispatcher, running };
				}}
			/>
		{/if}
	{:else if data.loadError.dispatcher}
		<EmptyState title={m.servers_page_load_error()} description={data.loadError.dispatcher} />
	{:else}
		<ServersPageSkeleton count={1} />
	{/if}

	<ExternalAccessWizard
		bind:open={wizardOpen}
		onclose={() => {
			wizardOpen = false;
			void data.loadDispatcher();
		}}
		onapplied={() => void data.loadDispatcher()}
		onsettled={() => void data.loadDispatcher()}
	/>
</PageContainer>
