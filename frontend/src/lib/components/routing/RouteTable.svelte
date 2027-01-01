<!-- Строки «что → куда» по порядку: первая подходящая действует. Порядок меняют ручкой и стрелками. -->
<script lang="ts" generics="K = string">
	import type { Snippet } from 'svelte';
	import { draggable, droppable, dropPlace, type Edge } from '$lib/dnd';
	import { Button, Checkbox, StatusDot } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { m } from '$lib/i18n';
	import DragHandle from './DragHandle.svelte';
	import IconStack from './IconStack.svelte';
	import { Moved } from './moved.svelte';
	import MoveButtons from './MoveButtons.svelte';
	import type { RouteRow, RouteTarget, RouteWords } from './routeRows';

	interface Props {
		rows: RouteRow<K>[];
		words: RouteWords;
		/** Галка вместо номера. */
		pick?: { chosen: ReadonlySet<K>; onpick: (key: K, on: boolean) => void };
		/** Галки и порядок — только на вид. */
		readonly?: boolean;
		/** Без него название — не ссылка. */
		onopen?: (key: K) => void;
		/** `to` — новое место строки, с нуля. Без него порядка не видно. */
		onmove?: (key: K, to: number) => void;
		/** В конце строки. */
		tail?: Snippet<[RouteRow<K>]>;
		/** Под подписью названия. */
		extra?: Snippet<[RouteRow<K>]>;
		/** Последняя строка — для всего, что не подошло: места не меняет. `text` — куда; без `onopen` название не ссылка. */
		rest?: Pick<RouteRow<K>, 'icons' | 'title' | 'note' | 'bad'> & { text: string; target?: Omit<RouteTarget, 'title'>; onopen?: () => void };
	}

	let { rows, words, pick, readonly = false, onopen, onmove, tail, extra, rest }: Props = $props();

	const scope = $props.id();
	const movable = $derived(onmove !== undefined && !readonly && rows.length > 1);

	let body = $state<HTMLTableSectionElement>();
	const moved = new Moved<K>();

	/** `by` — стрелка, которой двигали: фокус едет за строкой. */
	function move(key: K, to: number, by?: -1 | 1) {
		void moved.after(onmove?.(key, to), () => rows.map((r) => r.key), key, to, () => body?.rows[to], by);
	}

	function drop(source: unknown, target: unknown, edge: Edge) {
		const place = dropPlace(rows.map((r) => r.key), source, target, edge);
		if (place) move(rows[place.from].key, place.to);
	}
</script>

{#snippet what(x: Pick<RouteRow<K>, 'icons' | 'title' | 'note' | 'bad' | 'off'>, open: (() => void) | undefined, row?: RouteRow<K>)}
	<div class="cell" class:off={x.off}>
		<IconStack names={x.icons} />
		<div class="text">
			{#if open}
				<Button variant="link" onclick={open}>{x.title}</Button>
			{:else}<span>{x.title}</span>{/if}
			{#if x.note}<small>{x.note}</small>{/if}
			{#if x.bad}<small class="bad">{x.bad}</small>{/if}
			{#if row}{@render extra?.(row)}{/if}
		</div>
	</div>
{/snippet}

{#snippet where(target: Omit<RouteTarget, 'title'>, title: Snippet, off?: boolean)}
	<div class="cell" class:off>
		<span class="arrow" aria-hidden="true">→</span>
		{#if target.icon}<EntityIcon name={target.icon} size={28} />{/if}
		{#if target.dot}<span class="dot" class:alone={!target.icon}><StatusDot variant={target.dot} /></span>{/if}
		<div class="text">
			{@render title()}
			{#if target.note}<small class:warn={target.warn}>{target.note}</small>{/if}
		</div>
	</div>
{/snippet}

<table class="kv-table" class:picking={pick} class:tailed={tail}>
	<thead class="sr-only">
		<tr>
			<th></th>
			<th>{words.what}</th>
			<th>{words.where}</th>
			{#if onmove}<th></th>{/if}
			{#if tail}<th></th>{/if}
		</tr>
	</thead>
	<tbody bind:this={body}>
		{#each rows as row, i (row.key)}
			<tr
				use:draggable={{ data: row.key, scope, handle: '.handle', chip: () => ({ grip: true, parts: [row.title] }), onDrop: drop }}
				use:droppable={{ data: row.key, scope, canDrop: (source) => source !== row.key }}
			>
				<td class="n">
					{#if pick}
						<Checkbox label={row.title} hideLabel checked={pick.chosen.has(row.key)} disabled={readonly} onchange={(on) => pick.onpick(row.key, on)} />
					{:else}{row.n ?? i + 1}{/if}
				</td>
				<td class="what">{@render what(row, onopen && (() => onopen(row.key)), row)}</td>
				<td class="where">
					{#snippet title()}<span class="sr-only">{words.where}:</span> {row.target.title}{/snippet}
					{@render where(row.target, title, row.off)}
					{#if movable}<DragHandle />{/if}
				</td>
				{#if onmove}
					<td class="order">
						<MoveButtons
							up={words.up(row.n ?? i + 1)}
							down={words.down(row.n ?? i + 1)}
							first={readonly || i === 0}
							last={readonly || i === rows.length - 1}
							onmove={(by) => move(row.key, i + by, by)}
						/>
					</td>
				{/if}
				{#if tail}<td class="tail">{@render tail(row)}</td>{/if}
			</tr>
		{/each}
		{#if rest}
			<tr class="rest">
				<td class="n"></td>
				<td class="what">{@render what(rest, rest.onopen)}</td>
				<td class="where" colspan={1 + Number(onmove !== undefined) + Number(tail !== undefined)}>
					{#snippet title()}<span class="sr-only">{words.where}:</span> {rest.text}{/snippet}
					{@render where(rest.target ?? {}, title)}
				</td>
			</tr>
		{/if}
	</tbody>
</table>
<p class="sr-only" aria-live="polite">{moved.at ? words.moved(moved.at) : ''}</p>

<style>
	.kv-table {
		margin-top: 0;
		border-top: 1px solid var(--color-border);
	}

	.kv-table td {
		padding: 8px 12px;
		overflow-wrap: anywhere;
	}

	.cell {
		display: flex;
		align-items: center;
		gap: 12px;
	}

	.off {
		opacity: 0.55;
	}

	.text {
		flex: 1;
		min-width: 0;
	}

	.text :global(.kv-link) {
		text-align: left;
	}

	small {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	small.bad {
		color: var(--color-error);
	}

	small.warn {
		color: var(--color-warning);
	}

	.n {
		width: 1%;
		color: var(--color-text-muted);
	}

	.what {
		width: 52%;
	}

	/* Место под конец строки. */
	.tailed .what {
		width: 42%;
	}

	.where {
		position: relative;
	}

	.arrow {
		color: var(--color-text-muted);
	}

	/* В отступах двух ячеек, вплотную к стрелкам: раскладка строки — как без ручки. */
	.where :global(.handle) {
		position: absolute;
		inset: 0 -12px 0 auto;
		width: 24px;
	}

	.dot {
		display: inline-flex;
		flex: none;
		justify-content: center;
	}

	/* Место значка. */
	.alone {
		width: 28px;
	}

	.order,
	.tail {
		width: 1%;
	}

	.rest td {
		background: var(--color-bg-tertiary);
	}

	/* Телефон: строка — блоком, «куда» — под названием, ручка — на пустом месте под значком. */
	@media (max-width: 760px) {
		.kv-table tr {
			grid-template: 'what move' auto 'where move' auto / minmax(0, 1fr) auto;
		}

		.kv-table.tailed tr {
			grid-template-areas: 'what tail' 'where move';
		}

		.kv-table.picking tr {
			grid-template: 'n what move' auto 'n where move' auto / auto minmax(0, 1fr) auto;
		}

		.kv-table.picking.tailed tr {
			grid-template-areas: 'n what tail' 'n where move';
		}

		.kv-table td {
			padding: 0;
		}

		.n {
			display: none;
		}

		.picking .n {
			display: block;
			grid-area: n;
			width: auto;
		}

		.what,
		.tailed .what {
			grid-area: what;
			width: auto;
		}

		.kv-table .where {
			grid-area: where;
			padding-left: 40px;
		}

		.where :global(.handle) {
			inset: -8px auto -8px -4px;
			width: 40px;
		}

		.order {
			grid-area: move;
			width: auto;
		}

		.tail {
			grid-area: tail;
			justify-self: end;
			width: auto;
		}

		.rest td {
			background: none;
		}
	}
</style>
