<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { legacyTunnelsHref } from '$lib/utils/legacyRoutes';
	import { m } from '$lib/i18n';

	onMount(() => {
		const href = legacyTunnelsHref($page.url);
		if (href) void goto(href, { replaceState: true });
	});
</script>

<svelte:head>
	<title>{m.nav_item_overview()} - AWG Manager</title>
</svelte:head>

<PageContainer width="full">
	<PageHeader title={m.nav_item_overview()} />
</PageContainer>
