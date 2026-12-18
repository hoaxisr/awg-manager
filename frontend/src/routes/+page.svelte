<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import Button from '$lib/components/ui/Button.svelte';
	import { OverviewCard, overviewOrder, OverviewGrid, RoutingCard, SystemCard, TrafficCard, TunnelsCard, type OverviewCardId } from '$lib/components/overview';
	import { legacySubscriptionsHref, legacyTunnelsHref } from '$lib/utils/legacyRoutes';
	import { m } from '$lib/i18n';

	const CARDS: Record<OverviewCardId, { title: () => string; href: string }> = {
		tunnels: { title: m.overview_title_tunnels, href: '/tunnels' },
		system: { title: m.overview_title_system, href: '/diagnostics?tab=system' },
		// До «Монитора трафика» (шаг 2b) заголовок ведёт на список туннелей.
		traffic: { title: m.overview_title_traffic, href: '/tunnels' },
		routing: { title: m.overview_title_routing, href: '/routing' },
	};

	onMount(() => {
		const href = legacyTunnelsHref($page.url);
		if (href) void goto(legacySubscriptionsHref(new URL(href, $page.url)) ?? href, { replaceState: true });
	});
</script>

<svelte:head>
	<title>{m.nav_item_overview()} - AWG Manager</title>
</svelte:head>

{#snippet card(id: OverviewCardId)}
	<OverviewCard {id} title={CARDS[id].title()} href={CARDS[id].href}>
		{#if id === 'tunnels'}
			<TunnelsCard />
		{:else if id === 'system'}
			<SystemCard />
		{:else if id === 'traffic'}
			<TrafficCard />
		{:else}
			<RoutingCard />
		{/if}
	</OverviewCard>
{/snippet}

<PageContainer width="full">
	<PageHeader title={m.nav_item_overview()} />

	<OverviewGrid {card} />

	<div class="ov-footer">
		<Button variant="secondary" size="sm" onclick={() => overviewOrder.reset()}>{m.overview_card_reset()}</Button>
	</div>
</PageContainer>

<style>
	.ov-footer {
		display: flex;
		justify-content: flex-end;
		margin-top: 1rem;
	}
</style>
