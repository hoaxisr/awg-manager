<script lang="ts">
	// Прокси FIRC (rust/crates/awgm-mod-firc/BEHAVIOR.md).
	import { untrack } from 'svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { NewProxyDrawer, ProxyGrid, type ProxyAction } from '$lib/components/routing/proxy';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import { Button, ConfirmModal } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { FircFrame } from '$lib/modules/firc';
	import DisableConfirm from '$lib/modules/firc/DisableConfirm.svelte';
	import NodeSpeedModal from '$lib/modules/firc/NodeSpeedModal.svelte';
	import ProxyTile from '$lib/modules/firc/ProxyTile.svelte';
	import RestartConfirm from '$lib/modules/firc/RestartConfirm.svelte';
	import { titleOf, usedBy } from '$lib/modules/firc/tunnelCards';
	import { MAX_TUNNELS, newProxyProblem, tunnelOf } from '$lib/modules/firc/tunnelEdit';
	import { nodeName } from '$lib/modules/firc/tunnelSources';
	import { tunnelRefusal } from '$lib/modules/firc/tunnelRefusal';
	import { TunnelsStore } from '$lib/modules/firc/tunnels.svelte';
	import type { TunnelConfig } from '$lib/modules/firc/tunnelTypes';

	const store = new TunnelsStore();
	const run = () => untrack(() => store.start());

	const tunnels = $derived(store.tunnels ?? []);
	const writing = $derived(store.pending.has('write'));
	const full = $derived(tunnels.length >= MAX_TUNNELS);
	/** Под чьим выключателем крутится значок. */
	let changing = $state<string | null>(null);
	let adding = $state(false);
	let removing = $state.raw<TunnelConfig | null>(null);
	/** Перезапуск ждёт согласия. */
	let restarting = $state.raw<(() => void) | null>(null);
	const refusal = $derived(store.actionError === null ? null : tunnelRefusal(store.actionError, tunnels));
	const groupsOfRemoved = $derived(removing ? usedBy(removing, store.groups).map((u) => u.title) : []);

	const ctx = $derived({ interfaces: store.interfaces, tunnels, states: [], coreTunnels: store.coreTunnels });
	/** Замер и «искать заново» ждут подтверждения или окна. */
	let measuring = $state.raw<TunnelConfig | null>(null);
	let clearing = $state.raw<TunnelConfig | null>(null);

	const live = (id: string) => store.states.find((s) => s.id === id);
	const nodesOf = (t: TunnelConfig) =>
		(store.previews[t.id] ?? []).filter((n) => !n.excluded && !n.skipReason).map((n) => ({ key: n.key, name: nodeName(n, t.sources) }));

	function actionsOf(t: TunnelConfig): ProxyAction[] {
		if (!t.enable) return [];
		if (t.desync) return [{ label: m.m_firc_search_again(), onclick: () => (clearing = t), busy: store.pending.has(`clear:${t.id}`) }];
		return [
			{ label: m.m_proxy_probe_all(), onclick: () => void store.probe(t.id), busy: store.pending.has(`probe:${t.id}`) },
			{ label: m.m_proxy_measure(), onclick: () => (measuring = t), disabled: !nodesOf(t).length },
		];
	}

	function change(id: string, write: () => Promise<void>) {
		changing = id;
		void write().then(() => (changing = null));
	}

	/** Выключить занятый группами — с вопросом. */
	let turningOff = $state.raw<{ name: string; groups: string; off: () => void } | null>(null);

	function turn(t: TunnelConfig, on: boolean) {
		const go = () => change(t.id, () => store.toggle(t.id, on));
		const groups = on ? [] : usedBy(t, store.groups).map((u) => u.title);
		if (groups.length) turningOff = { name: titleOf(t), groups: groups.join(', '), off: go };
		else go();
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
							<ProxyTile
								tunnel={t}
								live={live(t.id)}
								desync={store.desync[t.id] ?? []}
								preview={store.previews[t.id] ?? []}
								{ctx}
								usedBy={usedBy(t, store.groups)}
								busy={writing && changing === t.id}
								locked={view.readonly || writing}
								actions={view.readonly ? [] : actionsOf(t)}
								ontoggle={(on) => turn(t, on)}
								onrestart={() => (restarting = () => change(t.id, () => store.restart(t.id)))}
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

{#if measuring}
	<NodeSpeedModal
		tunnel={measuring}
		nodes={nodesOf(measuring)}
		onclose={() => {
			measuring = null;
			void store.load();
		}}
	/>
{/if}

<RestartConfirm action={restarting} onclose={() => (restarting = null)} />
<DisableConfirm asked={turningOff} onclose={() => (turningOff = null)} />

<ConfirmModal
	open={clearing !== null}
	title={m.m_firc_search_again_title({ name: clearing ? titleOf(clearing) : '' })}
	message={m.m_firc_search_again_text()}
	confirmLabel={m.m_firc_search_again()}
	onConfirm={() => {
		const id = clearing!.id;
		clearing = null;
		void store.clear(id);
	}}
	onClose={() => (clearing = null)}
/>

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
