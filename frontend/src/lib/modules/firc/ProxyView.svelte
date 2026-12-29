<!-- Прокси с узлами: источники, узлы, выбор и путь к серверам; черновик и его сохранение. -->
<script lang="ts">
	import Columns from '$lib/components/routing/Columns.svelte';
	import ConflictNotice from '$lib/components/routing/ConflictNotice.svelte';
	import EngineBar from '$lib/components/routing/EngineBar.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { NodesCard, SourcesCard } from '$lib/components/routing/proxy';
	import { ConfirmModal, LeaveGuard, RowMenu, RowMenuItem, SaveBar } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { locale, m } from '$lib/i18n';
	import { serverNow } from '$lib/utils/serverClock';
	import { errorView } from './errors';
	import { rowsOf } from './nodeRows';
	import NodeSpeedModal from './NodeSpeedModal.svelte';
	import PortsDrawer from './PortsDrawer.svelte';
	import SelectCard from './SelectCard.svelte';
	import TuneDrawer from './TuneDrawer.svelte';
	import { badgeOf, cardOf, titleOf } from './tunnelCards';
	import { TunnelDraft } from './tunnelDraft.svelte';
	import type { TunnelsStore } from './tunnels.svelte';
	import { same } from './tunnelSame';
	import { restarts } from './tunnelSelect';
	import TunnelSourceDrawer from './TunnelSourceDrawer.svelte';
	import { sourceKey, sourceRows } from './tunnelSources';
	import UplinkCard from './UplinkCard.svelte';

	interface Props {
		store: TunnelsStore;
		/** Другой прокси — другой черновик: владелец создаёт компонент заново. */
		id: string;
		readonly: boolean;
	}

	let { store, id, readonly }: Props = $props();

	// svelte-ignore state_referenced_locally
	const draft = new TunnelDraft(store, id);
	const saved = $derived(draft.base);
	const tunnel = $derived(draft.draft);
	const live = $derived(store.states.find((s) => s.id === id));
	const tunnels = $derived(store.tunnels ?? []);
	const ctx = $derived({ interfaces: store.interfaces, tunnels, states: [], coreTunnels: store.coreTunnels });
	/** Часы роутера на момент чтения: без опроса «4 минуты» само не растёт. */
	const now = $derived.by(() => (store.states ? serverNow() : 0));
	const nodes = $derived(
		saved ? rowsOf(saved, { live, preview: store.previews[id] ?? [], probes: store.probes[id] ?? {} }, now / 1000) : [],
	);
	const sources = $derived(tunnel ? sourceRows(tunnel.sources ?? [], live, now, locale.current) : []);
	const writing = $derived(
		new Set([...store.pending].flatMap((k) => (k.startsWith(`node:${id}:`) ? [k.slice(`node:${id}:`.length)] : []))),
	);

	const refusal = $derived(store.actionError === null ? null : errorView(store.actionError));
	const refused = $derived(draft.refused && errorView(draft.refused.error));
	const place = $derived(draft.refused?.field.startsWith('sources') ? 'sources' : draft.refused?.field.match(/^(uplink|inbounds)/) ? 'uplink' : draft.refused?.field ? 'select' : null);
	const problemAt = (card: string) => (place === card && refused ? refused.details || refused.text : undefined);

	/** `null` — окно закрыто; `index: null` — новый источник. */
	let source = $state.raw<{ index: number | null } | null>(null);
	let tuning = $state(false);
	let ports = $state(false);
	let measuring = $state<string | null>(null);
	/** Что ждёт согласия на перезапуск. */
	let asking = $state.raw<(() => void) | null>(null);

	const indexOf = (key: string) => (tunnel?.sources ?? []).findIndex((s, i) => sourceKey(s, i) === key);

	function save(force = false) {
		const go = () => void draft.save(force);
		if (saved && tunnel && restarts(saved, tunnel, same)) asking = go;
		else go();
	}
</script>

{#if saved && tunnel}
	{#snippet lead()}<EntityIcon name={cardOf(saved).icon} size={36} />{/snippet}
	<div class="top">
		<EngineBar
			{lead}
			on={saved.enable}
			title={saved.enable ? m.m_firc_proxy_on() : m.tunnel_state_off()}
			label={m.m_proxy_toggle({ name: titleOf(saved) })}
			badge={badgeOf(saved, live)}
			busy={store.pending.has('write')}
			locked={readonly || store.pending.size > 0}
			ontoggle={(on) => void store.toggle(id, on)}
		>
			{#if !readonly && saved.enable}
				<RowMenu ariaLabel={m.m_proxy_menu({ name: titleOf(saved) })}>
					{#snippet menu(close: () => void)}
						<RowMenuItem {close} disabled={store.pending.size > 0} onclick={() => (asking = () => void store.restart(id))}>
							{m.m_proxy_restart()}
						</RowMenuItem>
					{/snippet}
				</RowMenu>
			{/if}
		</EngineBar>
		{#if refusal}<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>{/if}
	</div>

	<Columns disabled={draft.saving}>
		{#snippet main()}
			<SourcesCard
				rows={sources}
				{readonly}
				refreshing={store.pending.has(`refresh:${id}`)}
				problem={problemAt('sources')}
				onadd={() => (source = { index: null })}
				onopen={(key) => (source = { index: indexOf(key) })}
				onrefresh={() => void store.refresh(id)}
				onremove={(key) => draft.edit({ sources: tunnel.sources?.filter((s, i) => sourceKey(s, i) !== key) })}
			/>
			<NodesCard
				rows={nodes}
				{readonly}
				{writing}
				probing={store.pending.has(`probe:${id}`)}
				onprobe={(key) => void store.probe(id, key ? [key] : undefined)}
				onmeasure={(key) => (measuring = key)}
				ontoggle={(key, on) => void store.exclude(id, key, on)}
			/>
		{/snippet}
		{#snippet side()}
			<SelectCard {tunnel} {readonly} problem={problemAt('select')} onedit={draft.edit} ontune={() => (tuning = true)} />
			<UplinkCard {tunnel} {tunnels} {ctx} {readonly} problem={problemAt('uplink')} onedit={draft.edit} onports={() => (ports = true)} />
		{/snippet}
	</Columns>

	<SaveBar
		dirty={draft.dirty}
		saving={draft.saving}
		disabled={draft.conflict || store.pending.size > 0}
		onsave={() => save()}
		oncancel={draft.cancel}
	>
		{#if draft.conflict}<ConflictNotice ontake={draft.cancel} onforce={() => save(true)} />{/if}
		{#if refused}<Notice tone="error" details={refused.details}>{refused.text}</Notice>{/if}
	</SaveBar>

	{#if source}
		<TunnelSourceDrawer {tunnel} index={source.index} {tunnels} {ctx} onedit={draft.edit} onclose={() => (source = null)} />
	{/if}
	{#if tuning}
		<TuneDrawer {tunnel} tcpOff={live?.tcpOff} refused={draft.refused?.field} onedit={draft.edit} onclose={() => (tuning = false)} />
	{/if}
	{#if ports}
		<PortsDrawer
			inbounds={tunnel.inbounds ?? []}
			{nodes}
			ondone={(inbounds) => draft.edit({ inbounds })}
			onclose={() => (ports = false)}
		/>
	{/if}
	{#if measuring}
		<NodeSpeedModal
			tunnel={saved}
			nodes={nodes.filter((n) => n.on)}
			chosen={measuring}
			onclose={() => (measuring = null, void store.load())}
		/>
	{/if}
{/if}

<ConfirmModal
	open={asking !== null}
	title={m.m_firc_restart_title()}
	message={m.m_firc_restart_text()}
	confirmLabel={m.m_proxy_restart()}
	onConfirm={() => {
		const go = asking!;
		asking = null;
		go();
	}}
	onClose={() => (asking = null)}
/>

<LeaveGuard dirty={draft.dirty} text={m.m_firc_leave_text()} ondiscard={draft.cancel} />

<style>
	.top {
		margin-bottom: 18px;
	}
</style>
