<!-- Столбцы по времени, в каждом — туннели стопкой. Столбец выбирают мышью, пальцем или стрелками. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { sum } from '$lib/stores/traffic.svelte';
	import { formatHourMinute, formatTime } from '$lib/utils/format';
	import BarTip from './BarTip.svelte';
	import { format, measure, scaleTop, type Bar, type Line, type Mode } from './series';

	interface Props {
		lines: Line[];
		bars: Bar[];
		mode: Mode;
		/** Столбцы короче минуты: время — с секундами. */
		seconds: boolean;
	}

	let { lines, bars, mode, seconds }: Props = $props();

	/** Высота поля столбцов, px. */
	const HEIGHT = 219;
	const GRID = [1, 0.75, 0.5, 0.25];

	const shown = $derived(bars.map((b) => b.parts.map((v) => measure(mode, v, b.to - b.from))));
	const peak = $derived(Math.max(0, ...shown.map(sum)));
	const top = $derived(scaleTop(mode, peak));

	const time = (sec: number) => (seconds ? formatTime(new Date(sec * 1000).toISOString()) : formatHourMinute(new Date(sec * 1000)));
	const ticks = $derived(
		bars.length ? [0, 0.25, 0.5, 0.75, 1].map((f) => ({ f, text: time(bars[Math.round(f * bars.length)]?.from ?? bars[bars.length - 1].to) })) : [],
	);

	let picked = $state<number | null>(null);
	// Другой период — другие столбцы.
	const pick = $derived(picked !== null && peak > 0 && picked < bars.length ? picked : null);
	const tip = $derived(pick === null ? null : { from: time(bars[pick].from), to: time(bars[pick].to), values: shown[pick] });

	let width = $state(0);

	function point(e: PointerEvent & { currentTarget: HTMLElement }): void {
		const box = e.currentTarget.getBoundingClientRect();
		const at = Math.floor(((e.clientX - box.left) / box.width) * bars.length);
		picked = Math.max(0, Math.min(bars.length - 1, at));
	}

	function key(e: KeyboardEvent): void {
		if (e.key === 'Escape') picked = null;
		const step = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
		if (!step) return;
		e.preventDefault();
		picked = Math.max(0, Math.min(bars.length - 1, (pick ?? (step > 0 ? -1 : bars.length)) + step));
	}
</script>

<div class="chart">
	<div class="axis-y">
		<!-- Ширину столбца подписей держит самая длинная. -->
		<i>{format(mode, top * 0.75, 2, top)}</i>
		{#if peak > 0}
			{#each GRID as f (f)}<span style:top="{(1 - f) * HEIGHT}px">{format(mode, top * f, 2, top)}</span>{/each}
		{/if}
		<span style:top="{HEIGHT}px">0</span>
	</div>
	<div
		class="plot"
		role="slider"
		tabindex="0"
		aria-label={m.traffic_chart()}
		aria-valuemin={1}
		aria-valuemax={Math.max(1, bars.length)}
		aria-valuenow={(pick ?? bars.length - 1) + 1}
		aria-valuetext={tip ? m.traffic_chart_value({ from: tip.from, to: tip.to, total: format(mode, sum(tip.values)) }) : m.traffic_none()}
		bind:clientWidth={width}
		onpointermove={point}
		onpointerdown={point}
		onpointerleave={(e) => {
			if (e.pointerType === 'mouse') picked = null;
		}}
		onblur={() => (picked = null)}
		onkeydown={key}
	>
		{#if peak > 0}
			{#each GRID as f (f)}<hr style:top="{(1 - f) * HEIGHT}px" />{/each}
			<div class="bars" class:dense={bars.length > 90}>
				{#each shown as parts, i (bars[i].from)}
					<div class="bar" class:on={i === pick}>
						{#each parts.map((v, k) => ({ k, h: (v / top) * HEIGHT })).reverse() as { k, h } (k)}
							<!-- Тоньше полпикселя не нарисовать, а просвет съел бы тонкую часть целиком. -->
							{#if h >= 0.6}<i class:thin={h < 3} style:height="{h}px" style:background-color={lines[k].color}></i>{/if}
						{/each}
					</div>
				{/each}
			</div>
		{:else}
			<p class="none">{m.traffic_none()}</p>
		{/if}
		{#if tip && pick !== null}
			<BarTip {...tip} {lines} {mode} at={((pick + 0.5) / bars.length) * width} {width} />
		{/if}
	</div>
	<div class="axis-x">
		{#each ticks as t (t.f)}<span style:left="{t.f * 100}%">{t.text}</span>{/each}
	</div>
</div>

<style>
	.chart {
		container-type: inline-size;
		display: grid;
		grid-template-columns: auto minmax(0, 1fr);
		gap: 0 8px;
		font-size: 12px;
		font-variant-numeric: tabular-nums;
		color: var(--color-text-muted);
	}
	.axis-y {
		position: relative;
		height: 220px;
		text-align: right;
		white-space: nowrap;
	}
	.axis-y i {
		visibility: hidden;
		font-style: normal;
	}
	.axis-y span {
		position: absolute;
		right: 0;
		transform: translateY(-50%);
	}
	.plot {
		position: relative;
		height: 220px;
		border-bottom: 1px solid var(--color-text-muted);
		/* Палец вверх-вниз прокручивает страницу. */
		touch-action: pan-y;
	}
	.plot:focus {
		outline: none;
	}
	.plot:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 3px;
	}
	hr {
		position: absolute;
		right: 0;
		left: 0;
		margin: 0;
		border: 0;
		border-top: 1px solid var(--color-border);
	}
	.bars {
		--gap: 2px;
		position: absolute;
		inset: 0;
		display: flex;
	}
	.dense {
		--gap: 1px;
	}
	.bar {
		display: flex;
		flex: 1 1 0;
		flex-direction: column;
		align-items: center;
		justify-content: flex-end;
		min-width: 0;
	}
	.bar.on {
		background: var(--color-bg-hover);
	}
	.bar i {
		flex: none;
		width: calc(100% - var(--gap));
		max-width: 24px;
		border-top: 1px solid transparent;
		background-clip: padding-box;
	}
	.bar i:first-child,
	.bar .thin {
		border-top: 0;
	}
	.bar i:first-child {
		border-radius: var(--radius-xs) var(--radius-xs) 0 0;
	}
	.none {
		position: absolute;
		inset: 0;
		display: flex;
		align-items: center;
		justify-content: center;
		margin: 0;
		padding: 0 20px;
		font-size: 14px;
		text-align: center;
		color: var(--color-text-secondary);
	}
	.axis-x {
		position: relative;
		grid-column: 2;
		height: 20px;
		margin-top: 4px;
	}
	.axis-x span {
		position: absolute;
		white-space: nowrap;
		transform: translateX(-50%);
	}
	.axis-x span:first-child {
		transform: none;
	}
	.axis-x span:last-child {
		transform: translateX(-100%);
	}
	@container (max-width: 480px) {
		.axis-x span:nth-child(even) {
			display: none;
		}
	}
</style>
