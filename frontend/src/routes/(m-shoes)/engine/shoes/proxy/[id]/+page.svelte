<script lang="ts">
	// Один прокси shoes: `/engine/shoes/proxy/<id>`.
	import { page } from '$app/stores';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { ProxyPageStore } from '$lib/modules/shoes/proxy/page.svelte';
	import ProxyFrame from '$lib/modules/shoes/proxy/ProxyFrame.svelte';
	import ProxyView from '$lib/modules/shoes/proxy/ProxyView.svelte';

	const store = new ProxyPageStore();

	const id = $derived($page.params.id ?? '');
	const proxy = $derived(store.proxies.list?.find((p) => p.id === id));
	const title = $derived(proxy?.title ?? m.m_shoes_proxy_unnamed());
</script>

<svelte:head><title>{title} - AWG Manager</title></svelte:head>

<ProxyFrame {store} {title} back={{ href: '/engine/shoes/proxy', label: m.m_firc_proxy_back() }}>
	{#if proxy}
		{#key id}<ProxyView {store} {proxy} />{/key}
	{:else}
		<Plate>{m.m_firc_proxy_missing()}</Plate>
	{/if}
</ProxyFrame>
