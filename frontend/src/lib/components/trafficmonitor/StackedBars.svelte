<!-- Столбцы по времени, в каждом — доли туннелей стопкой (цвет — tunnelColor). -->
<script lang="ts">
	import { tunnelColor } from './monitorSeries';

	interface Props {
		bars: { t: number; parts: { id: string; value: number }[] }[];
		/** Подпись значения оси и подсказки столбца. */
		format: (v: number) => string;
		/** Подписи времени: секунды нужны только для коротких периодов. */
		withSeconds: boolean;
	}

	let { bars, format, withSeconds }: Props = $props();

	const H = 200;
	const W = 10; // ширина слота столбца в единицах viewBox
	const max = $derived(Math.max(0, ...bars.map((b) => b.parts.reduce((s, p) => s + p.value, 0))) || 1);
	const time = (t: number) =>
		new Date(t * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', ...(withSeconds ? { second: '2-digit' } : {}) });
	const ticks = $derived(bars.length ? [0, 0.25, 0.5, 0.75, 1].map((f) => bars[Math.min(bars.length - 1, Math.round(f * (bars.length - 1)))].t) : []);

	function stack(parts: { value: number }[]): { y: number; h: number; i: number }[] {
		let y = H;
		return parts.map((p, i) => {
			const h = (p.value / max) * H;
			y -= h;
			return { y, h, i };
		});
	}
</script>

<div class="chart">
	<div class="axis-y">
		<span>{format(max)}</span>
		<span>{format(max / 2)}</span>
		<span>0</span>
	</div>
	<div class="plot">
		<svg viewBox="0 0 {bars.length * W} {H}" preserveAspectRatio="none" role="img">
			<line x1="0" x2={bars.length * W} y1={H / 2} y2={H / 2} class="grid" />
			{#each bars as b, k (b.t)}
				<g>
					<title>{time(b.t)} — {format(b.parts.reduce((s, p) => s + p.value, 0))}</title>
					{#each stack(b.parts) as r (r.i)}
						{#if r.h > 0}
							<rect x={k * W + 1} y={r.y} width={W - 2} height={r.h} fill={tunnelColor(r.i)} />
						{/if}
					{/each}
				</g>
			{/each}
		</svg>
		<div class="axis-x">
			{#each ticks as t, i (i)}<span>{time(t)}</span>{/each}
		</div>
	</div>
</div>

<style>
	.chart {
		display: flex;
		gap: 0.5rem;
		min-width: 0;
	}
	.axis-y {
		display: flex;
		flex-direction: column;
		justify-content: space-between;
		height: 200px;
		color: var(--color-text-muted);
		font-size: 0.75rem;
		text-align: right;
		white-space: nowrap;
	}
	.plot {
		flex: 1;
		min-width: 0;
	}
	svg {
		display: block;
		width: 100%;
		height: 200px;
		border-bottom: 1px solid var(--color-border);
	}
	.grid {
		stroke: var(--color-border);
		stroke-width: 1;
		vector-effect: non-scaling-stroke;
	}
	.axis-x {
		display: flex;
		justify-content: space-between;
		margin-top: 0.25rem;
		color: var(--color-text-muted);
		font-size: 0.75rem;
	}
</style>
