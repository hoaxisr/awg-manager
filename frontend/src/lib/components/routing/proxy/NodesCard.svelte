<!-- «Узлы» у обоих движков: состояние, задержка, скорость, выключатель и действия с узлом. -->
<script lang="ts" module>
	export interface NodeItem {
		key: string;
		/** Код страны; `null` — не узнали. */
		flag: string | null;
		name: string;
		dot: 'success' | 'warning' | 'error' | 'muted';
		state: string;
		/** Почему не отвечает или не используется. */
		why?: string;
		/** Слова движка под причиной, приглушённо. */
		whyMore?: string;
		ms?: number;
		mbps?: number;
		on: boolean;
		/** Движок его не берёт: проверять и мерить нечего. */
		skipped?: boolean;
		/** Узел, по которому идёт трафик: выключить — с вопросом. */
		carries?: boolean;
		/** Выбран человеком: выбирать его ещё раз незачем. */
		picked?: boolean;
	}
</script>

<script lang="ts">
	import { Button, ConfirmModal, Input } from '$lib/components/ui';
	import { dropPlace, type Edge } from '$lib/dnd';
	import { m } from '$lib/i18n';
	import { Moved } from '../moved.svelte';
	import PageCard from '../PageCard.svelte';
	import type { NodeOrder } from './nodeOrder';
	import NodeRow from './NodeRow.svelte';
	import { FOLD_OVER, nodesShown } from './nodesShown';

	interface Props {
		rows: NodeItem[];
		readonly?: boolean;
		/** Прокси выключен: проверить и измерить нечем. */
		off?: boolean;
		/** Ключи узлов, у которых выключатель пишется. */
		writing?: ReadonlySet<string>;
		probing?: boolean;
		/** Узлов нет — что об этом сказать. */
		empty?: string;
		onprobe: (key?: string) => void;
		/** Без него замера скорости нет: ни столбца, ни пункта меню. */
		onmeasure?: (key: string) => void;
		/** Есть — узел выбирают руками: нажатием по имени или из меню. */
		onpick?: (key: string) => void;
		/** Есть — порядок узлов меняет человек: места, ручки, стрелки и пункты меню. */
		order?: NodeOrder;
		/** Поле поиска по имени, когда узлов много. */
		search?: boolean;
		ontoggle: (key: string, on: boolean) => void;
	}

	/** Короткий список виден целиком: искать нечего. */
	const SEARCH_FROM = 9;

	let {
		rows,
		readonly = false,
		off = false,
		writing = new Set(),
		probing = false,
		empty,
		onprobe,
		onmeasure,
		onpick,
		order,
		search = false,
		ontoggle,
	}: Props = $props();

	let needle = $state('');
	const searching = $derived(search && rows.length >= SEARCH_FROM);
	let all = $state(false);
	const query = $derived(searching ? needle : '');
	const shown = $derived(nodesShown(rows, query, all));
	const places = $derived(new Map(rows.map((r, i) => [r.key, i + 1])));
	const scope = $props.id();
	const moved = new Moved<string>();
	const keys = () => rows.map((r) => r.key);
	let body = $state<HTMLTableSectionElement>();

	/** Стрелка: на место соседа по всему списку. */
	async function step(key: string, by: -1 | 1) {
		const at = places.get(key)! - 1;
		const done = order!.onmove(key, rows[at + by].key, by < 0 ? 'before' : 'after');
		await moved.after(done, keys, key, at + by, () => body?.querySelector(`tr[data-node="${key}"]`), by);
	}

	function drop(source: unknown, target: unknown, edge: Edge) {
		const place = dropPlace(keys(), source, target, edge);
		if (place) void moved.after(order!.onmove(source as string, target as string, edge), keys, source as string, place.to);
	}

	const pickable = (row: NodeItem) => !!onpick && !readonly && !off && !row.picked && row.on && !row.skipped;

	let leaving = $state.raw<NodeItem | null>(null);
	/** Последний работающий выключатель: без него прокси останется без узлов. */
	const last = (row: NodeItem) => row.on && !row.skipped && rows.filter((r) => r.on && !r.skipped).length === 1;
	const fastest = $derived(Math.max(0, ...rows.map((r) => r.mbps ?? 0)));
</script>

<PageCard id="nodes" title={m.m_proxy_nodes()}>
	{#snippet actions()}
		{#if !readonly}
			<Button size="md" loading={probing} disabled={off || !rows.length} onclick={() => onprobe()}>{m.m_proxy_probe_all()}</Button>
		{/if}
	{/snippet}
	{#if !rows.length}
		<p class="kv-muted">{empty ?? m.m_proxy_no_nodes()}</p>
	{:else}
		{#if searching}
			<Input type="search" ariaLabel={m.m_proxy_search()} placeholder={m.m_proxy_search()} value={needle} oninput={(v) => (needle = v)} fullWidth />
		{/if}
		<table class="kv-table">
			<thead>
				<tr>
					{#if order}<th></th>{/if}
					<th>{m.m_proxy_node()}</th>
					<th class="num">{m.m_proxy_latency()}</th>
					{#if onmeasure}<th class="num">{m.m_proxy_speed()}</th>{/if}
					{#if order}<th></th>{/if}
					<th></th>
					<th></th>
				</tr>
			</thead>
			<tbody bind:this={body}>
				{#each shown as row (row.key)}
					<NodeRow
						{row}
						{fastest}
						speed={!!onmeasure}
						{readonly}
						{off}
						{probing}
						loading={writing.has(row.key)}
						writing={writing.size > 0}
						pick={onpick && { can: pickable(row), run: () => onpick(row.key) }}
						onprobe={() => onprobe(row.key)}
						onmeasure={onmeasure && (() => onmeasure(row.key))}
						ontoggle={(on) => (!on && (row.carries || last(row)) ? (leaving = row) : ontoggle(row.key, on))}
						place={order && {
							...order,
							n: places.get(row.key)!,
							total: rows.length,
							movable: !query.trim() && rows.length > 1,
							locked: readonly || writing.size > 0 || order.busy,
							scope,
							onstep: (by) => void step(row.key, by),
							ondrop: drop,
						}}
					/>
				{/each}
			</tbody>
		</table>
		{#if !shown.length}<p class="kv-muted">{m.common_nothing_found()}</p>{/if}
		{#if (rows.length > FOLD_OVER && !query.trim()) || order?.pinned.size}
			<div class="kv-links">
				{#if rows.length > FOLD_OVER && !query.trim()}
					<Button variant="link" ariaExpanded={all} onclick={() => (all = !all)}>
						{all ? m.m_proxy_show_less() : m.m_proxy_show_all({ count: rows.length })}
					</Button>
				{/if}
				{#if order?.pinned.size && !readonly}
					<Button variant="link" disabled={writing.size > 0 || order.busy} onclick={order.onreset}>{m.m_proxy_reset_order()}</Button>
				{/if}
			</div>
		{/if}
		<p class="sr-only" aria-live="polite">{moved.at ? m.m_proxy_moved(moved.at) : ''}</p>
	{/if}
</PageCard>

<ConfirmModal
	open={leaving !== null}
	title={m.m_proxy_node_off_title({ name: leaving?.name ?? '' })}
	message={leaving && last(leaving) ? m.m_proxy_node_last_text() : m.m_proxy_node_off_text()}
	confirmLabel={m.m_proxy_node_off()}
	onConfirm={() => {
		const key = leaving!.key;
		leaving = null;
		ontoggle(key, false);
	}}
	onClose={() => (leaving = null)}
/>

<style>
	table {
		margin-top: 0;
	}

	th {
		padding-left: 0;
		padding-right: 12px;
	}

	.num {
		text-align: right;
		white-space: nowrap;
	}

	@media (max-width: 760px) {
		thead {
			display: none;
		}
	}
</style>
