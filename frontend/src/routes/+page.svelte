<script lang="ts">
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import {
		CORE_CARDS,
		FEEDS,
		ModuleCard,
		OverviewCard,
		OverviewGrid,
		overviewOrder,
		ProxiesCard,
		ProxiesFeed,
		SystemCard,
		TrafficCard,
		TunnelsCard,
	} from '$lib/components/overview';
	import { Button } from '$lib/components/ui';
	import type { OverviewProxies } from '$lib/components/routing/proxy/overview';
	import { modules } from '$lib/stores/modules';
	import { traffic } from '$lib/stores/traffic.svelte';
	import { locale, m } from '$lib/i18n';

	const cards = $derived(($modules.data ?? []).filter((r) => r.card));
	/** Движок маршрутизации, что сейчас работает: у него берутся прокси. */
	const engine = $derived($modules.data?.find((r) => r.state === 'running' && FEEDS.includes(r.name))?.name);
	let proxies = $state.raw<OverviewProxies | null>(null);
	// `null` от движка — прокси нет, и карточки нет.
	const ids = $derived([...CORE_CARDS, ...(proxies ? ['proxies'] : []), ...cards.map((r) => r.name)]);
</script>

<PageContainer width="full">
	<!-- Видимого заголовка нет (владелец, 30.12.2026): вкладке браузера и диктору он нужен. -->
	<div class="sr-only"><PageHeader /></div>

	<OverviewGrid {ids} {card} />
	<div class="ov-footer">
		<Button variant="link" onclick={() => overviewOrder.reset(ids)}>{m.overview_card_reset_order()}</Button>
	</div>
</PageContainer>

{#if engine}
	{#key engine}<ProxiesFeed name={engine} report={(view) => (proxies = view)} />{/key}
{/if}

{#snippet card(id: string)}
	{#if id === 'tunnels'}
		<OverviewCard {id} title={m.overview_title_tunnels()} href="/tunnels"><TunnelsCard /></OverviewCard>
	{:else if id === 'traffic'}
		<OverviewCard {id} title={traffic.data?.proxies?.length ? m.overview_title_traffic_proxies() : m.overview_title_traffic()}><TrafficCard /></OverviewCard>
	{:else if id === 'proxies' && proxies}
		<OverviewCard {id} title={m.overview_title_proxies()} href={proxies.href}><ProxiesCard view={proxies} engine={engine!} /></OverviewCard>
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
