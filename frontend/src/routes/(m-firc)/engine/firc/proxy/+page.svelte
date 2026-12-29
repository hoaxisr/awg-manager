<script lang="ts">
	// Прокси FIRC (rust/crates/awgm-mod-firc/BEHAVIOR.md). Страницы одного прокси ещё нет: названия — не ссылки.
	import { untrack } from 'svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { NewProxyDrawer, ProxyCard, ProxyGrid } from '$lib/components/routing/proxy';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import { Button, ConfirmModal } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { FircFrame } from '$lib/modules/firc';
	import { errorView } from '$lib/modules/firc/errors';
	import { cardOf, rowsOfTunnel, titleOf, usedBy } from '$lib/modules/firc/tunnelCards';
	import { MAX_TUNNELS, newProxyProblem, tunnelOf } from '$lib/modules/firc/tunnelEdit';
	import { TunnelsStore } from '$lib/modules/firc/tunnels.svelte';
	import type { TunnelConfig } from '$lib/modules/firc/tunnelTypes';

	const store = new TunnelsStore();
	const run = () => untrack(() => store.start());

	const tunnels = $derived(store.tunnels ?? []);
	const writing = $derived(store.pending.size > 0);
	const full = $derived(tunnels.length >= MAX_TUNNELS);
	/** Под чьим выключателем крутится значок. */
	let changing = $state<string | null>(null);
	let adding = $state(false);
	let removing = $state.raw<TunnelConfig | null>(null);
	const refusal = $derived(store.actionError === null ? null : errorView(store.actionError));
	const groupsOfRemoved = $derived(removing ? usedBy(removing, store.groups).map((u) => u.title) : []);

	const ctx = $derived({ interfaces: store.interfaces, tunnels, states: [], coreTunnels: store.coreTunnels });
	const rows = (t: TunnelConfig) =>
		rowsOfTunnel(t, store.states.find((s) => s.id === t.id), store.missed[t.id] ?? 0, ctx);

	function change(id: string, write: () => Promise<void>) {
		changing = id;
		void write().then(() => (changing = null));
	}

	/** Отказ остаётся в окне вместе с введённым. */
	async function add(tunnel: ReturnType<typeof tunnelOf>) {
		await store.add(tunnel);
		if (store.actionError === null) adding = false;
	}
</script>

<FircFrame description={m.m_firc_proxy_desc()}>
	{#snippet children(view)}
		{#if !view.on}
			{#if !view.locked}
				<Notice>
					{m.m_firc_proxy_off()}
					{#snippet actions()}
						<a class="kv-link" href="/engine/firc">{m.m_firc_to_routing()}</a>
					{/snippet}
				</Notice>
			{/if}
		{:else}
			<span hidden {@attach run}></span>
			{#if store.error}
				<LoadError title={m.m_firc_proxy_load()} error={store.error} onretry={store.load} />
			{/if}
			{#if refusal && !adding}
				<div class="gap"><Notice tone="error" details={refusal.details}>{refusal.text}</Notice></div>
			{/if}
			{#if !store.tunnels}
				{#if !store.error}<LoadingSpinner />{/if}
			{:else}
				{#if !view.readonly}
					<div class="add">
						<Button size="md" variant="primary" disabled={writing || full} onclick={() => ((store.actionError = null), (adding = true))}>
							{m.m_firc_proxy_add()}
						</Button>
						<Button size="md" disabled={writing || full} onclick={() => void store.add({ description: m.m_firc_desync_name(), desync: true })}>
							{m.m_firc_desync_add()}
						</Button>
					</div>
				{/if}
				{#if tunnels.length === 0}
					<Plate>{m.m_firc_proxy_none()}</Plate>
				{:else}
					<ProxyGrid>
						{#each tunnels as t (t.id)}
							<ProxyCard
								{...cardOf(t)}
								enabled={t.enable}
								busy={writing && changing === t.id}
								locked={view.readonly || writing}
								rows={rows(t)}
								usedBy={usedBy(t, store.groups)}
								ontoggle={(on) => change(t.id, () => store.toggle(t.id, on))}
								onrestart={() => change(t.id, () => store.restart(t.id))}
								onremove={() => (removing = t)}
							/>
						{/each}
					</ProxyGrid>
				{/if}
			{/if}
		{/if}
	{/snippet}
</FircFrame>

{#if adding}
	<NewProxyDrawer
		saving={writing}
		{refusal}
		check={newProxyProblem}
		onsave={(draft) => void add(tunnelOf(draft))}
		onclose={() => {
			adding = false;
			store.actionError = null;
		}}
	/>
{/if}

<ConfirmModal
	open={removing !== null}
	title={m.m_firc_proxy_delete_title({ name: removing ? titleOf(removing) : '' })}
	message={groupsOfRemoved.length
		? m.m_firc_proxy_delete_used({ groups: groupsOfRemoved.join(', ') })
		: m.m_firc_proxy_delete_text()}
	confirmLabel={m.common_delete()}
	variant="danger"
	onConfirm={() => {
		const id = removing!.id;
		removing = null;
		change(id, () => store.remove(id));
	}}
	onClose={() => (removing = null)}
/>

<style>
	.add {
		display: flex;
		flex-wrap: wrap;
		gap: 10px;
		margin-bottom: 16px;
	}

	.gap {
		margin-bottom: 12px;
	}

	@media (max-width: 760px) {
		.add > :global(*) {
			flex: 1 1 auto;
		}
	}
</style>
