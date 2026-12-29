<!-- Прокси FIRC карточкой списка: подписка и ссылки — узлами, обход без сервера — сайтами. -->
<script lang="ts">
	import { NodeFlag, NodeLine, ProxyCard, ReserveLine, type ProxyAction, type ProxyUse } from '$lib/components/routing/proxy';
	import { m } from '$lib/i18n';
	import SiteLine from './SiteLine.svelte';
	import { badgeOf, cardOf, fallbackOf, nodesView, sitesView } from './tunnelCards';
	import type { TargetContext } from './targets';
	import type { DesyncRow, PreviewRow, TunnelConfig, TunnelLive } from './tunnelTypes';

	interface Props {
		tunnel: TunnelConfig;
		live: TunnelLive | undefined;
		desync: DesyncRow[];
		preview: PreviewRow[];
		ctx: TargetContext;
		usedBy: ProxyUse[];
		busy: boolean;
		locked: boolean;
		actions: ProxyAction[];
		ontoggle: (on: boolean) => void;
		onrestart: () => void;
		onremove: () => void;
	}

	let { tunnel, live, desync, preview, ctx, usedBy, busy, locked, actions, ontoggle, onrestart, onremove }: Props = $props();

	const nodes = $derived(nodesView(live, preview, tunnel.sources));
	const sites = $derived(sitesView(live?.desyncKeys, desync));
	const fallback = $derived(tunnel.desync ? fallbackOf(tunnel, ctx) : null);
</script>

<ProxyCard
	{...cardOf(tunnel)}
	href={tunnel.desync ? undefined : `/engine/firc/proxy/${tunnel.id}`}
	badge={badgeOf(tunnel, live)}
	enabled={tunnel.enable}
	{busy}
	{locked}
	{usedBy}
	{actions}
	{ontoggle}
	{onrestart}
	{onremove}
>
	{#if tunnel.enable && live}
		{#if tunnel.desync}
			{#each sites.sites as site (site.key)}<SiteLine {site} />{/each}
			{#if sites.rest || fallback}
				<div class="rest">
					<small>{sites.rest}</small>
					{#if fallback}
						<span class="via">
							<small>{live.fallback?.up ? m.m_firc_via_now() : m.m_firc_via()}</small>
							<NodeFlag code={fallback.code} size={24} />
							<span>{fallback.name}</span>
						</span>
					{/if}
				</div>
			{/if}
		{:else}
			{#each nodes.active as node (node.key)}<NodeLine {...node} fastest={nodes.fastest} />{/each}
			{#if nodes.more}<div class="rest"><small>{m.m_proxy_more_active({ count: nodes.more })}</small></div>{/if}
			{#if nodes.reserve.length}<ReserveLine names={nodes.reserve} />{/if}
			{#each nodes.down as node (node.key)}
				<NodeLine {...node} />
			{/each}
			<!-- Одинаковые отказы двух подписок — обычное дело: ключ по месту. -->
			{#each nodes.problems as problem, i (i)}<div class="down"><small>{problem}</small></div>{/each}
		{/if}
	{/if}
</ProxyCard>

<style>
	.rest,
	.via {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 4px 12px;
	}

	.rest > small:first-child {
		flex: 1 1 180px;
		min-width: 0;
	}

	.down {
		overflow-wrap: anywhere;
	}

	small {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.down small {
		color: var(--color-error);
	}
</style>
