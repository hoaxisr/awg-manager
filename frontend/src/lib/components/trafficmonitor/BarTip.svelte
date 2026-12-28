<!-- Подсказка у столбца: время, сумма и каждый туннель. -->
<script lang="ts">
	import { sum } from '$lib/stores/traffic.svelte';
	import { format, lineName, type Line, type Mode } from './series';

	interface Props {
		from: string;
		to: string;
		values: number[];
		lines: Line[];
		mode: Mode;
		/** Середина столбца и ширина графика, px. */
		at: number;
		width: number;
	}

	let { from, to, values, lines, mode, at, width }: Props = $props();

	const GAP = 12;
	let own = $state(0);
	/** Справа от столбца; не помещается — слева. */
	const left = $derived(at + GAP + own < width ? at + GAP : Math.max(0, at - GAP - own));
</script>

<div class="tip" style:left="{left}px" bind:offsetWidth={own}>
	<div class="head">
		<span>{from}–{to}</span>
		<b>{format(mode, sum(values))}</b>
	</div>
	{#each lines as line, i (line.id)}
		<div class="row">
			<i style:background-color={line.color}></i>
			<span class="name">{lineName(line)}</span>
			<b>{format(mode, values[i])}</b>
		</div>
	{/each}
</div>

<style>
	.tip {
		position: absolute;
		z-index: 2;
		top: 8px;
		min-width: min(200px, 100%);
		max-width: min(320px, 100%);
		padding: 10px 12px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		background: var(--color-bg-secondary);
		box-shadow: 0 4px 14px rgb(0 0 0 / 16%);
		font-size: 13px;
		color: var(--color-text-secondary);
		pointer-events: none;
	}
	b {
		font-weight: 500;
		white-space: nowrap;
		color: var(--color-text-primary);
	}
	.head {
		display: flex;
		justify-content: space-between;
		gap: 16px;
		margin-bottom: 6px;
	}
	.row {
		display: grid;
		grid-template-columns: 12px minmax(0, 1fr) auto;
		align-items: center;
		gap: 0 6px;
		padding: 2px 0;
	}
	.row i {
		width: 10px;
		height: 3px;
		border-radius: var(--radius-xs);
	}
	.name {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
</style>
