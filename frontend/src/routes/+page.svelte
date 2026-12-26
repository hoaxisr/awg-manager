<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { OverviewCard, TunnelsCard } from '$lib/components/overview';
	import { legacySubscriptionsHref, legacyTunnelsHref } from '$lib/utils/legacyRoutes';
	import { m } from '$lib/i18n';

	onMount(() => {
		const href = legacyTunnelsHref($page.url);
		if (href) void goto(legacySubscriptionsHref(new URL(href, $page.url)) ?? href, { replaceState: true });
	});
</script>

<PageContainer width="full">
	<PageHeader />

	<OverviewCard title={m.overview_title_tunnels()} href="/tunnels">
		<TunnelsCard />
	</OverviewCard>
</PageContainer>
