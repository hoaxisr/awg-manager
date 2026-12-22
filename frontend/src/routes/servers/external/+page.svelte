<script lang="ts">
	import { m } from '$lib/i18n';
	import { onMount, tick } from 'svelte';
	import { page } from '$app/stores';
	import { api } from '$lib/api/client';
	import { LoadError, PageContainer, PageHeader } from '$lib/components/layout';
	import { ExternalAccessWizard } from '$lib/components/servers';
	import KeenDnsSection from '$lib/components/servers/external/KeenDnsSection.svelte';
	import PublishedTable from '$lib/components/servers/external/PublishedTable.svelte';
	import DispatcherSection from '$lib/components/servers/external/DispatcherSection.svelte';
	import { IngressData } from '$lib/components/servers/ingressData.svelte';
	import type { KeenDNSDiscovery } from '$lib/types/serverWizard';

	const data = new IngressData();

	// Разведка KeenDNS — один запрос за открытие страницы, без опроса.
	let discovery = $state<KeenDNSDiscovery | null>(null);
	let discoveryError = $state('');

	function loadDiscovery(): void {
		api.getWizardKeenDNS('xray').then(
			(d) => {
				discovery = d;
				discoveryError = '';
			},
			(e) => (discoveryError = e instanceof Error ? e.message : m.common_error()),
		);
	}

	onMount(() => {
		const unsub = data.subscribe();
		void data.loadXray();
		void data.loadTg();
		void data.loadDispatcher();
		loadDiscovery();
		return unsub;
	});

	let wizardOpen = $state(false);
	// Мастер мог завести имя KeenDNS или публикацию: после применения —
	// одно повторное чтение разведки при закрытии (это не опрос).
	let wizardApplied = $state(false);

	// Диспетчер служебный: раздел нужен, пока он запущен, в нём есть маршруты
	// или на страницу перешли «к диспетчеру» из настроек VLESS/Telegram.
	// Показанный раз раздел остаётся до ухода со страницы: иначе «Стоп»
	// убрал бы карточку из-под руки вместе с кнопкой запуска.
	const focusDispatcher = $derived($page.url.searchParams.get('focus') === 'dispatcher');
	let dispatcherPinned = $state(false);
	let showDispatcher = $derived(
		dispatcherPinned ||
			focusDispatcher ||
			!!data.dispatcher?.running ||
			(data.dispatcher?.routes?.length ?? 0) > 0,
	);
	$effect(() => {
		if (showDispatcher) dispatcherPinned = true;
	});

	// Переход «к диспетчеру» (в том числе с этой же страницы, из окна Telegram) — к разделу.
	// Один раз на переход: ключ — объект URL навигации и факт «раздел есть»;
	// SSE-перечитывание меняет data.dispatcher, но не их.
	const focusUrl = $derived(focusDispatcher ? $page.url : null);
	const hasDispatcher = $derived(Boolean(data.dispatcher));
	$effect(() => {
		if (focusUrl && hasDispatcher) {
			void tick().then(() => document.getElementById('dispatcher')?.scrollIntoView?.({ block: 'start' }));
		}
	});
</script>

<svelte:head>
	<title>{m.nav_item_srv_external()} - AWG Manager</title>
</svelte:head>

<PageContainer width="full">
	<PageHeader title={m.nav_item_srv_external()} description={m.servers_ext_page_desc()} />

	<KeenDnsSection {discovery} error={discoveryError} onretry={loadDiscovery} />

	<PublishedTable
		xrayStatus={data.xray}
		xrayError={data.loadError.xray ?? ''}
		tgStatus={data.tg}
		tgError={data.loadError.tg ?? ''}
		keendnsDiscovery={discovery}
		onadd={() => (wizardOpen = true)}
		onopenwizard={() => (wizardOpen = true)}
		onrefreshxray={() => data.loadXray()}
		onrefreshtg={() => data.loadTg()}
	/>

	{#if data.dispatcher}
		{#if showDispatcher}
			<DispatcherSection
				config={data.dispatcher}
				onsaved={() => void data.loadDispatcher()}
				onrefresh={() => void data.loadDispatcher()}
				error={data.loadError.dispatcher ?? ''}
			/>
		{/if}
	{:else if data.loadError.dispatcher}
		<!-- Нужен ли раздел, без конфига не узнать: причину показываем всегда. -->
		<LoadError
			title={m.servers_ext_dispatcher_load_error()}
			error={data.loadError.dispatcher}
			onretry={() => data.loadDispatcher()}
		/>
	{/if}

	<ExternalAccessWizard
		bind:open={wizardOpen}
		onclose={() => {
			wizardOpen = false;
			void data.loadXray();
			void data.loadTg();
			void data.loadDispatcher();
			if (wizardApplied) {
				wizardApplied = false;
				loadDiscovery();
			}
		}}
		onapplied={() => {
			wizardApplied = true;
			void data.loadDispatcher();
		}}
		onsettled={() => void data.loadDispatcher()}
	/>
</PageContainer>
