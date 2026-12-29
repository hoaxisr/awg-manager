<!-- «Обзор» → Прокси: строки включённого движка; данные даёт его модуль (ProxiesFeed). -->
<script lang="ts">
	import Notice from '$lib/components/routing/Notice.svelte';
	import type { OverviewProxies } from '$lib/components/routing/proxy/overview';
	import { Badge } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { formatMs } from '$lib/utils/format';
	import CardActions from './CardActions.svelte';
	import Latency from './Latency.svelte';
	import OverviewList from './OverviewList.svelte';
	import OverviewRow from './OverviewRow.svelte';

	let { view }: { view: OverviewProxies } = $props();
</script>

{#if view.error}<Notice tone="error">{view.error}</Notice>{/if}
<OverviewList>
	{#each view.rows as p (p.id)}
		<OverviewRow
			checked={p.on}
			ontoggle={(on) => view.toggle(p.id, on)}
			busy={p.busy}
			locked={p.locked}
			name={p.name}
			label={m.m_proxy_toggle({ name: p.name })}
			href={p.href}
			meta={p.meta}
			side={p.on && (p.ms !== undefined || p.silent) ? side : undefined}
		>
			{#snippet status()}
				{#if p.badge}<Badge state={p.badge.state}>{p.badge.text}</Badge>{/if}
				{#if p.via}<span class="via">{m.overview_proxy_via({ name: p.via })}</span>{/if}
			{/snippet}
		</OverviewRow>
		{#snippet side()}
			<Latency text={p.ms !== undefined ? formatMs(p.ms) : m.tunnel_check_silent()} silent={p.ms === undefined} />
		{/snippet}
	{/each}
</OverviewList>
<CardActions add={view.add} addText={m.m_proxy_add()} href={view.href} text={m.overview_proxies_all()} />

<style>
	.via {
		min-width: 0;
		color: var(--color-text-secondary);
		font-size: 0.8125rem;
		overflow-wrap: anywhere;
	}
</style>
