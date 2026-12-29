<!-- Прокси shoes карточкой списка: действующий узел, подписки с расходом и где используется. -->
<script lang="ts">
	import { NodeLine, ProxyCard, ReserveLine, UsageMeter, type ProxyAction, type ProxyUse } from '$lib/components/routing/proxy';
	import { m } from '$lib/i18n';
	import { serverNow } from '$lib/utils/serverClock';
	import type { Nodes } from '../api';
	import type { Proxy } from './api';
	import { badgeOf, cardOf, currentKey, delayOf, sourceRows, answerOf } from './rows';
	import type { Probe } from './page.svelte';

	interface Props {
		proxy: Proxy;
		nodes: Nodes | null;
		ready: boolean | undefined;
		probes: Record<string, Probe>;
		usedBy: ProxyUse[];
		busy: boolean;
		actions: ProxyAction[];
		ontoggle: (on: boolean) => void;
		onremove: () => void;
	}

	let { proxy, nodes, ready, probes, usedBy, busy, actions, ontoggle, onremove }: Props = $props();

	const answer = $derived(answerOf(nodes, proxy.id));
	const key = $derived(currentKey(proxy, answer));
	const node = $derived(proxy.nodes.find((n) => n.key === key && n.enabled && !n.unsupported));
	const probe = $derived(key ? probes[`${proxy.id}:${key}`] : undefined);
	const spare = $derived(proxy.nodes.filter((n) => n.enabled && !n.unsupported && n.key !== node?.key).map((n) => n.name));
	/** Часы роутера на момент чтения: без опроса «4 минуты» само не растёт. */
	const now = $derived.by(() => (proxy ? serverNow() : 0));
	const subscriptions = $derived(sourceRows(proxy.sources.filter((s) => s.kind === 'subscription'), now));
</script>

<ProxyCard
	{...cardOf(proxy)}
	href={`/engine/shoes/proxy/${proxy.id}`}
	badge={badgeOf(proxy, ready, answer, probe)}
	enabled={proxy.enabled}
	{busy}
	{usedBy}
	{actions}
	{ontoggle}
	{onremove}
>
	{#if proxy.enabled}
		{#if node && key}
			<NodeLine name={node.name} ms={delayOf(answer, key, probe)} why={probe && probe.outcome !== 'ok' && delayOf(answer, key, probe) === undefined ? m.m_shoes_proxy_silent() : undefined} />
		{/if}
		{#if spare.length}<ReserveLine names={spare} />{/if}
		{#each subscriptions as sub (sub.key)}
			<div class="sub">
				<small>{sub.title}</small>
				{#if sub.usage}<UsageMeter {...sub.usage} />{/if}
				{#if sub.bad}<small class="bad">{sub.bad}</small>{/if}
			</div>
		{/each}
	{/if}
</ProxyCard>

<style>
	.sub {
		overflow-wrap: anywhere;
	}

	small {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	small.bad {
		color: var(--color-error);
	}
</style>
