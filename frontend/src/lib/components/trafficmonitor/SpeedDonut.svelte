<!-- Кольцо долей туннелей в средней скорости за период. -->
<script lang="ts">
	import { tunnelColor } from './monitorSeries';

	interface Props {
		/** Доли по месту туннеля в ответе: index — для цвета. */
		parts: { index: number; value: number }[];
	}

	let { parts }: Props = $props();

	const R = 45;
	const C = 2 * Math.PI * R;
	const total = $derived(parts.reduce((s, p) => s + p.value, 0));
	const arcs = $derived.by(() => {
		let off = 0;
		return parts
			.filter((p) => p.value > 0)
			.map((p) => {
				const len = (p.value / total) * C;
				const a = { index: p.index, len, off };
				off += len;
				return a;
			});
	});
</script>

<svg viewBox="0 0 120 120" class="donut" aria-hidden="true">
	<circle cx="60" cy="60" r={R} class="track" />
	{#each arcs as a (a.index)}
		<circle cx="60" cy="60" r={R} stroke={tunnelColor(a.index)} stroke-dasharray="{a.len} {C - a.len}" stroke-dashoffset={-a.off} />
	{/each}
</svg>

<style>
	.donut {
		display: block;
		width: 160px;
		height: 160px;
		margin: 0 auto;
		transform: rotate(-90deg);
	}
	circle {
		fill: none;
		stroke-width: 22;
	}
	.track {
		stroke: var(--color-bg-tertiary);
	}
</style>
