<!-- Один прокси: включение, источники, узлы, выбор узла и путь к серверам. Правки пишутся сразу. -->
<script lang="ts">
	import { goto } from '$app/navigation';
	import Columns from '$lib/components/routing/Columns.svelte';
	import EngineBar from '$lib/components/routing/EngineBar.svelte';
	import NameIconDrawer from '$lib/components/routing/NameIconDrawer.svelte';
	import { NodesCard, nodeOrderOf, SelectCard, SourcesCard, UplinkCard } from '$lib/components/routing/proxy';
	import { RowMenu, RowMenuItem } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { m } from '$lib/i18n';
	import { serverNow } from '$lib/utils/serverClock';
	import type { Pick, Proxy } from './api';
	import DeleteProxy from './DeleteProxy.svelte';
	import { probeKey, type ProxyPageStore } from './page.svelte';
	import { answerOf, badgeOf, cardOf, currentKey, nodeRows, sourceRows } from './rows';
	import { exitOptions } from '../words';
	import { skippedText } from './proxyWords';
	import SourceWindow from './SourceWindow.svelte';

	interface Props {
		store: ProxyPageStore;
		proxy: Proxy;
	}

	let { store, proxy }: Props = $props();

	const ready = $derived(store.state?.ready);
	const answer = $derived(answerOf(store.nodes, proxy.id));
	const key = $derived(currentKey(proxy, answer));
	const badge = $derived(badgeOf(proxy, ready, answer, key ? store.probes[probeKey(proxy.id, key)] : undefined));
	const nodes = $derived(nodeRows(proxy, answer, store.probes));
	/** Часы роутера на момент чтения: без опроса «4 минуты» само не растёт. */
	const now = $derived.by(() => (proxy ? serverNow() : 0));
	const sources = $derived(sourceRows(proxy.sources, now));
	const writing = $derived(
		new Set([...store.pending].flatMap((k) => (k.startsWith(`node:${proxy.id}:`) ? [k.slice(`node:${proxy.id}:`.length)] : []))),
	);
	const busy = $derived(store.pending.has(`write:${proxy.id}`));
	/** Выбранный остаётся, даже если его уже нет. */
	const exits = $derived(
		exitOptions([...new Set([...(store.tunnels ?? []).map((t) => t.id), ...(proxy.uplink ? [proxy.uplink] : [])])], store.state, store.tunnels),
	);

	/** Окно источника; `id: null` — новый. */
	let source = $state.raw<{ id: string | null } | null>(null);
	let naming = $state(false);
	let removing = $state.raw<Proxy | null>(null);

	async function remove(p: Proxy) {
		if (await store.remove(p.id)) void goto('/engine/shoes/proxy', { replaceState: true });
	}
</script>

{#snippet lead()}<EntityIcon name={cardOf(proxy).icon} size={36} />{/snippet}
<div class="top">
	<EngineBar
		{lead}
		on={proxy.enabled}
		title={proxy.enabled ? m.m_proxy_on() : m.tunnel_state_off()}
		label={m.m_proxy_toggle({ name: proxy.title })}
		{badge}
		{busy}
		locked={busy}
		ontoggle={(on) => void store.update(proxy.id, { enabled: on })}
	>
		<RowMenu ariaLabel={m.m_proxy_menu({ name: proxy.title })}>
			{#snippet menu(close: () => void)}
				<RowMenuItem {close} onclick={() => (naming = true)}>{m.m_proxy_name_icon()}</RowMenuItem>
				<RowMenuItem {close} danger divider onclick={() => (removing = proxy)}>{m.common_delete()}</RowMenuItem>
			{/snippet}
		</RowMenu>
	</EngineBar>
</div>

<Columns>
	{#snippet main()}
		<SourcesCard
			rows={sources}
			off={false}
			refreshing={store.pending.has(`refresh:${proxy.id}`)}
			removeText={m.m_shoes_proxy_source_delete_text()}
			onadd={() => ((store.notice = ''), (source = { id: null }))}
			onopen={(id) => ((store.notice = ''), (source = { id }))}
			onrefresh={(id) => void store.refresh(proxy.id, id)}
			onremove={(id) => void store.removeSource(proxy.id, id)}
		/>
		<NodesCard
			rows={nodes}
			off={!proxy.enabled || !ready}
			{writing}
			search
			probing={store.pending.has(`probe:${proxy.id}`)}
			onprobe={(node) => void store.probe(proxy.id, node)}
			onpick={proxy.pick === 'manual' ? (node) => void store.pickNode(proxy.id, node) : undefined}
			order={proxy.pick === 'first'
				? nodeOrderOf(
						proxy.nodes.map((n) => n.key),
						proxy.nodeOrder,
						store.pending.has(`pin:${proxy.id}`),
						(next) => store.pin(proxy.id, next),
					)
				: undefined}
			ontoggle={(node, on) => void store.setNode(proxy.id, node, on)}
		/>
	{/snippet}
	{#snippet side()}
		<SelectCard
			title={m.m_proxy_select()}
			value={proxy.pick}
			options={[
				{ value: 'manual', label: m.m_shoes_proxy_pick_manual() },
				{ value: 'fastest', label: m.m_shoes_proxy_pick_fastest() },
				{ value: 'first', label: m.m_proxy_select_order() },
			]}
			onchange={(v) => void store.update(proxy.id, { pick: v as Pick })}
		>
			<p class="kv-muted">{proxy.pick === 'manual' ? m.m_shoes_proxy_pick_manual_hint() : proxy.pick === 'fastest' ? m.m_shoes_proxy_pick_fastest_hint() : m.m_shoes_proxy_pick_first_hint()}</p>
		</SelectCard>
		<UplinkCard
			title={m.m_proxy_uplink()}
			help={m.m_shoes_uplink_help()}
			value={proxy.uplink ?? ''}
			options={[{ value: '', label: m.m_proxy_uplink_auto() }, ...exits]}
			onchange={(v) => void store.update(proxy.id, { uplink: v || null })}
		/>
	{/snippet}
</Columns>

{#if source}
	{@const edited = proxy.sources.find((s) => s.id === source!.id) ?? null}
	<SourceWindow
		{proxy}
		source={edited}
		model={store.model}
		onsaved={(saved) => {
			source = null;
			store.notice = skippedText(saved);
			void store.reload();
		}}
		onclose={() => (source = null)}
	/>
{/if}
{#if naming}
	<NameIconDrawer
		name={proxy.title}
		icon={proxy.icon}
		ondone={({ name, icon }) => {
			naming = false;
			void store.update(proxy.id, { title: name, icon: icon || null });
		}}
		onclose={() => (naming = false)}
	/>
{/if}
<DeleteProxy proxy={removing} model={store.model} onremove={(p) => void remove(p)} onclose={() => (removing = null)} />

<style>
	.top {
		margin-bottom: 18px;
	}

	p {
		margin: 0;
	}
</style>
