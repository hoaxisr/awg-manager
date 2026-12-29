<!-- Окно замера скорости: три числа, шкала и кнопки. Что мерить и чем — у вызывающего. -->
<script lang="ts" module>
	export interface SpeedMetric {
		name: string;
		value: string | undefined;
		unit: string;
		color: string | null;
		/** Идёт прямо сейчас. */
		now: boolean;
	}
</script>

<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Button, Modal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import SpeedGauge from './SpeedGauge.svelte';

	interface Props {
		title: string;
		onclose: () => void;
		/** Чем занято окно вместо замера: не загрузилось, нечем мерить. */
		blocked?: Snippet;
		metrics?: SpeedMetric[];
		/** Значение шкалы и цвет дуги; `null` — пустая. */
		gauge?: number | null;
		color?: string;
		/** Крупное число в центре шкалы. */
		big?: string;
		/** Что идёт: этап словами. */
		phase?: string;
		running: boolean;
		startLabel: string;
		/** Без него кнопки запуска нет. */
		onstart?: () => void;
		onstop: () => void;
		/** Под шкалой: отказ и выбор. */
		below?: Snippet;
		/** Перед «Закрыть». */
		extra?: Snippet;
	}

	let { title, onclose, blocked, metrics = [], gauge = null, color = '', big, phase, running, startLabel, onstart, onstop, below, extra }: Props = $props();
</script>

<Modal open {title} {onclose}>
	{#if blocked}
		{@render blocked()}
	{:else}
		<div class="metrics" style:--cols={metrics.length}>
			{#each metrics as it (it.name)}
				<div class="metric" class:now={it.now}>
					<span class="name">{#if it.color}<i style:background={it.color}></i>{/if}{it.name}</span>
					<span class="num">{it.value ?? '—'}{#if it.value}<small>{it.unit}</small>{/if}</span>
				</div>
			{/each}
		</div>
		<SpeedGauge value={gauge} {color}>
			{#if big !== undefined}
				<b class="big">{big}</b>
				<span class="kv-muted">{m.tunnel_speed_mbps()}</span>
			{/if}
			{#if phase}<span class="phase" role="status">{phase}</span>{/if}
			{#if !running && onstart}<button class="go" onclick={onstart}>{startLabel}</button>{/if}
		</SpeedGauge>
		{@render below?.()}
	{/if}
	{#snippet actions()}
		{#if running}
			<Button variant="secondary" onclick={onstop}>{m.tunnel_speed_stop()}</Button>
		{:else}
			{@render extra?.()}
			<Button variant="secondary" onclick={onclose}>{m.common_close()}</Button>
		{/if}
	{/snippet}
</Modal>

<style>
	.metrics {
		display: grid;
		grid-template-columns: repeat(var(--cols), 1fr);
		margin-bottom: 20px;
	}

	.metric {
		display: grid;
		align-content: start;
		gap: 4px;
		justify-items: center;
	}

	.metric + .metric {
		border-left: 1px solid var(--color-border);
	}

	.name {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		font-size: 12px;
		color: var(--color-text-muted);
	}

	.now .name {
		color: var(--color-text-primary);
		font-weight: 500;
	}

	i {
		width: 8px;
		height: 8px;
		border-radius: 50%;
	}

	.num {
		font-size: 24px;
		font-weight: 500;
		font-variant-numeric: tabular-nums;
		white-space: nowrap;
	}

	small {
		margin-left: 4px;
		font-size: 12px;
		font-weight: 400;
		color: var(--color-text-muted);
	}

	.big {
		font-size: 48px;
		font-weight: 500;
		line-height: 1;
		font-variant-numeric: tabular-nums;
	}

	.phase {
		margin-top: 10px;
		font-size: 14px;
		font-weight: 500;
	}

	.go {
		width: 132px;
		height: 132px;
		border: 0;
		border-radius: 50%;
		background: var(--color-accent);
		color: var(--color-accent-contrast);
		font: inherit;
		font-size: 20px;
		font-weight: 500;
		cursor: pointer;
	}

	.go:hover {
		background: var(--color-accent-hover);
	}

	@media (max-width: 480px) {
		.num {
			font-size: 20px;
		}

		small {
			display: block;
			margin: 0;
			text-align: center;
		}
	}
</style>
