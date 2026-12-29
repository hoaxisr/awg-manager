<script lang="ts">
	// Страница прокси с узлами: `/engine/firc/proxy/<id>`. У обхода без сервера своей страницы ещё нет.
	import { page } from '$app/stores';
	import { untrack } from 'svelte';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { FircFrame } from '$lib/modules/firc';
	import ProxyView from '$lib/modules/firc/ProxyView.svelte';
	import { titleOf } from '$lib/modules/firc/tunnelCards';
	import { TunnelsStore } from '$lib/modules/firc/tunnels.svelte';

	const store = new TunnelsStore();
	const run = () => untrack(() => store.start());

	const id = $derived($page.params.id ?? '');
	const tunnel = $derived(store.tunnels?.find((t) => t.id === id && !t.desync));
	const title = $derived(tunnel ? titleOf(tunnel) : m.m_firc_proxy_page());
</script>

<svelte:head><title>{title} - AWG Manager</title></svelte:head>

<FircFrame {title} back={{ href: '/engine/firc/proxy', label: m.m_firc_proxy_back() }}>
	{#snippet children(view)}
		{#if !view.on}
			<Plate>{m.m_firc_proxy_off()}</Plate>
		{:else}
			<span hidden {@attach run}></span>
			{#if store.error}
				<LoadError title={m.m_firc_proxy_load()} error={store.error} onretry={store.load} />
			{/if}
			{#if tunnel}
				{#key id}<ProxyView {store} {id} readonly={view.readonly} />{/key}
			{:else if store.tunnels}
				<Plate>{m.m_firc_proxy_missing()}</Plate>
			{:else if !store.error}
				<LoadingSpinner />
			{/if}
		{/if}
	{/snippet}
</FircFrame>
