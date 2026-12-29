<!-- Прокси с узлами: источники, узлы, выбор и путь к серверам; черновик и его сохранение. -->
<script lang="ts">
	import Columns from '$lib/components/routing/Columns.svelte';
	import ConflictNotice from '$lib/components/routing/ConflictNotice.svelte';
	import EngineBar from '$lib/components/routing/EngineBar.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { NodesCard, nodeOrderOf, SourcesCard } from '$lib/components/routing/proxy';
	import { LeaveGuard, RowMenu, RowMenuItem, SaveBar } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { locale, m } from '$lib/i18n';
	import { serverNow } from '$lib/utils/serverClock';
	import DisableConfirm from './DisableConfirm.svelte';
	import { rowsOf } from './nodeRows';
	import NodeSpeedModal from './NodeSpeedModal.svelte';
	import PortsDrawer from './PortsDrawer.svelte';
	import RestartConfirm from './RestartConfirm.svelte';
	import SelectCard from './SelectCard.svelte';
	import TuneDrawer from './TuneDrawer.svelte';
	import { badgeOf, cardOf, offQuestion, titleOf } from './tunnelCards';
	import { TunnelDraft } from './tunnelDraft.svelte';
	import type { TunnelsStore } from './tunnels.svelte';
	import type { TunnelConfig } from './tunnelTypes';
	import { otherTunnel, tunnelRefusal } from './tunnelRefusal';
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

	const refusal = $derived(store.actionError === null ? null : tunnelRefusal(store.actionError, tunnels, id));
	const refused = $derived(draft.refused && tunnelRefusal(draft.refused.error, tunnels, id));
	/** Поле своего туннеля из отказа: чужое ничего здесь не подсвечивает. */
	const field = $derived(draft.refused && !otherTunnel(draft.refused.error, id) ? draft.refused.field : '');
	const place = $derived(field.startsWith('sources') ? 'sources' : /^(uplink|inbounds)/.test(field) ? 'uplink' : field ? 'select' : null);
	const problemAt = (card: string) => (place === card && refused ? refused.details || refused.text : undefined);

	// Окно помнит туннель, каким его открыли: чужая правка после этого — расхождение, а не затёртое молча.
	/** `null` — окно закрыто; `index: null` — новый источник. */
	let source = $state.raw<{ index: number | null; seen: TunnelConfig } | null>(null);
	let tuning = $state.raw<TunnelConfig | null>(null);
	let ports = $state.raw<TunnelConfig | null>(null);
	let measuring = $state<string | null>(null);
	/** Что ждёт согласия на перезапуск. */
	let asking = $state.raw<(() => void) | null>(null);

	const indexOf = (key: string) => (tunnel?.sources ?? []).findIndex((s, i) => sourceKey(s, i) === key);

	/** Выключить занятый группами — с вопросом. */
	let turningOff = $state.raw<{ name: string; groups: string; off: () => void } | null>(null);

	function turn(on: boolean) {
		const go = () => void store.toggle(id, on);
		turningOff = !on && saved ? offQuestion(saved, store.groups, go) : null;
		if (!turningOff) go();
	}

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
			title={saved.enable ? m.m_proxy_on() : m.tunnel_state_off()}
			label={m.m_proxy_toggle({ name: titleOf(saved) })}
			badge={badgeOf(saved, live)}
			busy={store.pending.has('write')}
			locked={readonly || store.saving}
			ontoggle={turn}
		>
			{#if !readonly && saved.enable}
				<RowMenu ariaLabel={m.m_proxy_menu({ name: titleOf(saved) })}>
					{#snippet menu(close: () => void)}
						<RowMenuItem {close} disabled={store.saving} onclick={() => (asking = () => void store.restart(id))}>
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
				off={!saved.enable}
				refreshing={store.pending.has(`refresh:${id}`)}
				problem={problemAt('sources')}
				onadd={() => (source = { index: null, seen: tunnel })}
				onopen={(key) => (source = { index: indexOf(key), seen: tunnel })}
				onrefresh={() => void store.refresh(id)}
				onremove={(key) => draft.edit({ sources: tunnel.sources?.filter((s, i) => sourceKey(s, i) !== key) })}
			/>
			<NodesCard
				rows={nodes}
				{readonly}
				off={!saved.enable}
				{writing}
				probing={store.pending.has(`probe:${id}`)}
				onprobe={(key) => void store.probe(id, key ? [key] : undefined)}
				onmeasure={(key) => (measuring = key)}
				order={(saved.select ?? 'order') === 'order'
					? nodeOrderOf(
							nodes.map((n) => n.key),
							saved.order ?? [],
							// Порядок, тронутый в окне источника, ещё не сохранён: второй поверх него — расхождение.
							store.saving || draft.isEdited('order'),
							(next) => store.reorder(id, next),
						)
					: undefined}
				ontoggle={(key, on) => void store.exclude(id, key, on)}
			/>
		{/snippet}
		{#snippet side()}
			<SelectCard {tunnel} base={saved} {readonly} problem={problemAt('select')} onedit={draft.edit} ontune={() => (tuning = tunnel)} />
			<UplinkCard {tunnel} {saved} {live} {tunnels} {ctx} {readonly} problem={problemAt('uplink')} onedit={draft.edit} onports={() => (ports = tunnel)} />
		{/snippet}
	</Columns>

	<SaveBar
		dirty={draft.dirty}
		saving={draft.saving}
		disabled={draft.conflict || store.saving}
		onsave={() => save()}
		oncancel={draft.cancel}
	>
		{#if draft.conflict}<ConflictNotice ontake={draft.cancel} onforce={() => save(true)} />{/if}
		{#if refused}<Notice tone="error" details={refused.details}>{refused.text}</Notice>{/if}
	</SaveBar>

	{#if source}
		<TunnelSourceDrawer
			{tunnel}
			index={source.index}
			{tunnels}
			{ctx}
			onedit={(change) => draft.edit(change, source!.seen)}
			onclose={() => (source = null)}
		/>
	{/if}
	{#if tuning}
		<TuneDrawer {tunnel} tcpOff={live?.tcpOff} refused={field} onedit={(change) => draft.edit(change, tuning!)} onclose={() => (tuning = null)} />
	{/if}
	{#if ports}
		<PortsDrawer
			inbounds={ports.inbounds ?? []}
			{nodes}
			{ctx}
			others={tunnels.filter((t) => t.id !== id)}
			ondone={(inbounds) => draft.edit({ inbounds }, ports!)}
			onclose={() => (ports = null)}
		/>
	{/if}
	{#if measuring}
		<NodeSpeedModal
			tunnel={saved}
			nodes={nodes.filter((n) => n.on && !n.skipped)}
			chosen={measuring}
			onclose={() => (measuring = null, void store.load())}
		/>
	{/if}
{/if}

<RestartConfirm action={asking} onclose={() => (asking = null)} />
<DisableConfirm asked={turningOff} onclose={() => (turningOff = null)} />

<LeaveGuard dirty={draft.dirty} text={m.m_firc_leave_text()} ondiscard={draft.cancel} />

<style>
	.top {
		margin-bottom: 18px;
	}
</style>
