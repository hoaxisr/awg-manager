<!-- Строка таблицы «Узлы»: место в порядке, узел, показатели, выключатель и меню. -->
<script lang="ts" module>
	import type { Edge } from '$lib/dnd';
	import type { NodeOrder } from './nodeOrder';

	export interface NodePlace extends NodeOrder {
		/** Место в полном списке, с единицы. */
		n: number;
		total: number;
		/** Есть ручка и стрелки: во время поиска соседей не видно. */
		movable: boolean;
		/** Как выключатель узла: пока что-то пишется. */
		locked: boolean;
		scope: string;
		onstep: (by: -1 | 1) => void;
		ondrop: (source: unknown, target: unknown, edge: Edge) => void;
	}
</script>

<script lang="ts">
	import { draggable, droppable } from '$lib/dnd';
	import { Button, RowMenu, RowMenuItem, StatusDot, Toggle } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import DragHandle from '../DragHandle.svelte';
	import MoveButtons from '../MoveButtons.svelte';
	import Latency from './Latency.svelte';
	import NodeFlag from './NodeFlag.svelte';
	import type { NodeItem } from './NodesCard.svelte';
	import Speed from './Speed.svelte';

	interface Props {
		row: NodeItem;
		fastest: number;
		/** Есть столбец скорости. */
		speed: boolean;
		readonly: boolean;
		off: boolean;
		probing: boolean;
		/** Этот выключатель пишется. */
		loading: boolean;
		/** Пишется хоть один. */
		writing: boolean;
		/** Узел выбирают руками. */
		pick?: { can: boolean; run: () => void };
		/** Порядок меняет человек. */
		place?: NodePlace;
		onprobe: () => void;
		onmeasure?: () => void;
		ontoggle: (on: boolean) => void;
	}

	let { row, fastest, speed, readonly, off, probing, loading, writing, pick, place, onprobe, onmeasure, ontoggle }: Props = $props();

	const pinned = $derived(place?.pinned.has(row.key) ?? false);
</script>

<tr
	class:off={!row.on}
	class:ordered={place}
	data-node={row.key}
	use:draggable={{ data: row.key, scope: place?.scope ?? '', handle: '.handle', chip: () => ({ grip: true, parts: [row.name] }), onDrop: place?.ondrop }}
	use:droppable={{ data: row.key, scope: place?.scope ?? '', canDrop: (source) => source !== row.key }}
>
	{#if place}
		<td class="n">
			{#if place.movable && !readonly && !place.locked}<DragHandle />{/if}
			<span>{place.n}</span>
		</td>
	{/if}
	<td class="node">
		<div class="cell">
			<NodeFlag code={row.flag} />
			<span class="text">
				<span class="name">
					{#if pick?.can}<Button variant="link" onclick={pick.run}>{row.name}</Button>{:else}{row.name}{/if}
				</span>
				<small><StatusDot variant={row.dot} size="sm" /> {row.state}</small>
				{#if row.why}<small class="why">{row.why}</small>{/if}
				{#if row.whyMore}<small>{row.whyMore}</small>{/if}
			</span>
		</div>
	</td>
	<td class="num ms"><Latency ms={row.ms} /></td>
	{#if speed}<td class="num speed"><Speed mbps={row.mbps} max={fastest} /></td>{/if}
	{#if place}
		<td class="shut order">
			{#if place.movable && !readonly}
				<MoveButtons
					up={m.m_proxy_up({ name: row.name })}
					down={m.m_proxy_down({ name: row.name })}
					first={place.locked || place.n === 1}
					last={place.locked || place.n === place.total}
					onmove={place.onstep}
				/>
			{/if}
		</td>
	{/if}
	<td class="shut switch">
		<Toggle
			size="sm"
			spinner="overlay"
			controlled
			checked={row.on}
			{loading}
			disabled={readonly || writing}
			ariaLabel={m.m_proxy_node_toggle({ name: row.name })}
			onchange={ontoggle}
		/>
	</td>
	<td class="shut more">
		{#if !readonly}
			<RowMenu ariaLabel={m.m_proxy_menu({ name: row.name })}>
				{#snippet menu(close: () => void)}
					{#if place}
						<RowMenuItem {close} disabled={place.locked || (pinned && place.n === 1)} onclick={() => place.onfirst(row.key)}>
							{m.m_proxy_put_first()}
						</RowMenuItem>
						{#if pinned}
							<RowMenuItem {close} disabled={place.locked} onclick={() => place.onreturn(row.key)}>{m.m_proxy_put_back()}</RowMenuItem>
						{/if}
					{/if}
					{#if pick}
						<RowMenuItem {close} disabled={!pick.can} onclick={pick.run}>{m.m_proxy_pick()}</RowMenuItem>
					{/if}
					<RowMenuItem {close} disabled={off || probing || !row.on || row.skipped} onclick={onprobe}>{m.m_proxy_probe()}</RowMenuItem>
					{#if onmeasure}
						<RowMenuItem {close} disabled={off || !row.on || row.skipped} onclick={onmeasure}>{m.m_proxy_measure()}</RowMenuItem>
					{/if}
				{/snippet}
			</RowMenu>
		{/if}
	</td>
</tr>

<style>
	/* `.kv-table` — чтобы перевесить app.css: иначе решает порядок загрузки стилей. */
	:global(.kv-table) td {
		padding-left: 0;
		padding-right: 12px;
	}

	.n {
		width: 1%;
		white-space: nowrap;
		color: var(--color-text-muted);
	}

	/* Под пальцем — не одни точки; отступ съеден полем, раскладка прежняя. */
	.n :global(.handle) {
		margin: -12px -6px;
		padding: 12px 6px;
		vertical-align: middle;
	}

	.n > span:last-child {
		display: inline-block;
		min-width: 2ch;
		text-align: right;
		vertical-align: middle;
	}

	.cell {
		display: flex;
		align-items: center;
		gap: 12px;
	}

	.text {
		min-width: 0;
		overflow-wrap: anywhere;
	}

	.name {
		display: block;
	}

	/* Имя-кнопка переносится, как обычное: слева. */
	.name :global(.kv-link) {
		text-align: left;
	}

	small {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	small.why {
		color: var(--color-error);
	}

	tr.off .cell,
	tr.off td.num {
		opacity: 0.55;
	}

	.num {
		text-align: right;
		white-space: nowrap;
	}

	.shut {
		width: 1%;
		white-space: nowrap;
	}

	/* Телефон: задержка и скорость — под узлом, выключатель и меню справа. */
	@media (max-width: 760px) {
		:global(.kv-table tbody) tr {
			display: grid;
			grid-template-columns: minmax(0, 1fr) auto auto;
			grid-template-areas:
				'node toggle menu'
				'ms toggle menu'
				'speed toggle menu';
			align-items: center;
			column-gap: 12px;
		}

		:global(.kv-table) td {
			padding: 2px 0;
			border: 0;
		}

		:global(.kv-table tbody) tr {
			padding: 8px 0;
			border-top: 1px solid var(--color-border);
		}

		td.node {
			grid-area: node;
		}

		td.ms,
		td.speed {
			/* Под именем, а не под флагом. */
			padding-left: 40px;
			text-align: left;
		}

		td.ms {
			grid-area: ms;
		}

		td.speed {
			grid-area: speed;
		}

		/* Не измерено — строку не занимать. */
		td.num:has(> :global(.none)) {
			display: none;
		}

		td.switch {
			grid-area: toggle;
		}

		td.more {
			grid-area: menu;
		}

		/* Порядок: стрелки — в строке задержки справа, место — под флагом: имя не сжимается. */
		:global(.kv-table tbody) tr.ordered {
			grid-template-areas:
				'node toggle menu'
				'ms order order'
				'speed . .';
		}

		:global(.kv-table) td.n {
			grid-area: ms;
			justify-self: start;
			width: 40px;
			padding: 0;
			font-size: 13px;
		}

		td.order {
			grid-area: order;
			justify-self: end;
			width: auto;
		}
	}
</style>
