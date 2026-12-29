<script lang="ts">
	// Прокси shoes (rust/crates/awgm-mod-shoes/BEHAVIOR.md, B73–B88).
	import { page } from '$app/state';
	import { ProxyGrid, type ProxyAction } from '$lib/components/routing/proxy';
	import { Button } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import type { Proxy } from '$lib/modules/shoes/proxy/api';
	import DeleteProxy from '$lib/modules/shoes/proxy/DeleteProxy.svelte';
	import { ProxyPageStore } from '$lib/modules/shoes/proxy/page.svelte';
	import ProxyFrame from '$lib/modules/shoes/proxy/ProxyFrame.svelte';
	import ProxyTile from '$lib/modules/shoes/proxy/ProxyTile.svelte';
	import { skippedText } from '$lib/modules/shoes/proxy/proxyWords';
	import { usedByOf } from '$lib/modules/shoes/proxy/rows';
	import SourceWindow from '$lib/modules/shoes/proxy/SourceWindow.svelte';

	const store = new ProxyPageStore();

	const list = $derived(store.proxies.list ?? []);
	/** `?add` — пришли за этим с «Обзора». */
	let adding = $state(page.url.searchParams.has('add'));
	let removing = $state.raw<Proxy | null>(null);

	function actionsOf(p: Proxy): ProxyAction[] {
		if (!p.enabled) return [];
		return [
			{
				label: m.m_proxy_probe_all(),
				onclick: () => void store.probe(p.id),
				busy: store.pending.has(`probe:${p.id}`),
				disabled: !store.state?.ready,
			},
		];
	}
</script>

<svelte:head><title>{m.m_proxy_page()} - AWG Manager</title></svelte:head>

<ProxyFrame {store} description={m.m_shoes_proxy_desc()}>
	<div class="add">
		<Button size="md" variant="primary" onclick={() => ((store.notice = ''), (adding = true))}>{m.m_proxy_add()}</Button>
	</div>
	{#if list.length === 0}
		<Plate>{m.m_proxy_none()}</Plate>
	{:else}
		<ProxyGrid>
			{#each list as p (p.id)}
				<ProxyTile
					proxy={p}
					nodes={store.nodes}
					ready={store.state?.ready}
					probes={store.probes}
					usedBy={usedByOf(p, store.model)}
					busy={store.pending.has(`write:${p.id}`)}
					actions={actionsOf(p)}
					ontoggle={(on) => void store.update(p.id, { enabled: on })}
					onremove={() => (removing = p)}
				/>
			{/each}
		</ProxyGrid>
	{/if}
</ProxyFrame>

{#if adding}
	<SourceWindow
		proxy={null}
		source={null}
		model={store.model}
		onsaved={(saved) => {
			adding = false;
			store.notice = skippedText(saved);
			void store.reload();
		}}
		onclose={() => (adding = false)}
	/>
{/if}
<DeleteProxy proxy={removing} model={store.model} onremove={(p) => void store.remove(p.id)} onclose={() => (removing = null)} />

<style>
	.add {
		display: flex;
		margin-bottom: 16px;
	}

	@media (max-width: 760px) {
		.add > :global(*) {
			flex: 1 1 auto;
		}
	}
</style>
