<script lang="ts">
	interface Props {
		values: number[];
		max: number;
		label: string;
		width?: number;
	}

	const HEIGHT = 20;
	const BAR = 2;
	const STEP = 3;

	let { values, max, label, width = 160 }: Props = $props();

	const shown = $derived(values.slice(-Math.floor((width + 1) / STEP)));
	const offset = $derived(width - (shown.length - 1) * STEP - BAR);
</script>

<svg {width} height={HEIGHT} viewBox="0 0 {width} {HEIGHT}" preserveAspectRatio="none" role="img" aria-label={label}>
	{#each shown as v, i (i)}
		{@const h = max > 0 && Number.isFinite(v) ? Math.min(HEIGHT, Math.max(1, Math.round((v / max) * HEIGHT))) : 1}
		<rect x={offset + i * STEP} y={HEIGHT - h} width={BAR} height={h} style="fill: var(--spark-color, rgba(0,152,217,0.7))" />
	{/each}
</svg>
