<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import {
		CORE_CARDS,
		ModuleCard,
		OverviewCard,
		OverviewGrid,
		overviewOrder,
		SystemCard,
		TrafficCard,
		TunnelsCard,
	} from '$lib/components/overview';
	import { Button } from '$lib/components/ui';
	import { modules } from '$lib/stores/modules';
	import { legacyTunnelsHref } from '$lib/utils/legacyRoutes';
	import { locale, m } from '$lib/i18n';

	const cards = $derived(($modules.data ?? []).filter((r) => r.card));
	const ids = $derived([...CORE_CARDS, ...cards.map((r) => r.name)]);

	onMount(() => {
		const href = legacyTunnelsHref($page.url);
		if (href) void goto(href, { replaceState: true });
	});
</script>

<PageContainer width="full">
	<PageHeader />

	<OverviewGrid {ids} {card} />
	<div class="ov-footer">
		<Button variant="link" onclick={() => overviewOrder.reset(ids)}>{m.overview_card_reset_order()}</Button>
	</div>
</PageContainer>

{#snippet card(id: string)}
	{#if id === 'tunnels'}
		<OverviewCard {id} title={m.overview_title_tunnels()} href="/tunnels"><TunnelsCard /></OverviewCard>
	{:else if id === 'traffic'}
		<OverviewCard {id} title={m.overview_title_traffic()}><TrafficCard /></OverviewCard>
	{:else if id === 'system'}
		<OverviewCard {id} title={m.overview_title_system()}><SystemCard /></OverviewCard>
	{:else}
		{@const row = cards.find((r) => r.name === id)}
		{#if row?.card}
			<OverviewCard {id} title={row.card.title[locale.current]} href={row.card.href}><ModuleCard {row} /></OverviewCard>
		{/if}
	{/if}
{/snippet}

<style>
	.ov-footer {
		display: flex;
		justify-content: flex-end;
	}
</style>
