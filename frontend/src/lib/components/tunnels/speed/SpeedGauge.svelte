<!-- Шкала скорости, дуга 270°. Деления неравномерные: и 3, и 300 Мбит/с видны. -->
<script lang="ts" module>
	const MARKS = [0, 1, 5, 10, 50, 100, 500, 1000];
	const R = 120;
	const SPAN = 270;
	const LEN = 2 * Math.PI * R;
	const ARC = (LEN * SPAN) / 360;

	/** Доля дуги для скорости, 0…1. */
	export function share(mbps: number): number {
		const i = MARKS.findIndex((v) => mbps <= v);
		if (i === 0) return 0;
		if (i < 0) return 1;
		return (i - 1 + (mbps - MARKS[i - 1]) / (MARKS[i] - MARKS[i - 1])) / (MARKS.length - 1);
	}

	const marks = MARKS.map((value, i) => {
		const angle = ((135 + (SPAN * i) / (MARKS.length - 1)) * Math.PI) / 180;
		return { value, x: 150 + 96 * Math.cos(angle), y: 135 + 96 * Math.sin(angle) };
	});
</script>

<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		/** `null` — замер не идёт: шкала пустая, без делений. */
		value: number | null;
		color: string;
		children: Snippet;
	}

	let { value, color, children }: Props = $props();

	const filled = $derived(value === null ? 0 : share(value));
</script>

<div class="gauge">
	<svg viewBox="0 0 300 235" aria-hidden="true">
		<g transform="rotate(135 150 135)">
			<circle class="track" cx="150" cy="135" r={R} stroke-dasharray="{ARC} {LEN}" />
			<circle class="fill" cx="150" cy="135" r={R} stroke={filled > 0 ? color : 'none'} stroke-dasharray="{ARC * filled} {LEN}" />
		</g>
		{#if value !== null}
			{#each marks as mark (mark.value)}
				<text x={mark.x} y={mark.y} class:on={value >= mark.value}>{mark.value}</text>
			{/each}
		{/if}
	</svg>
	<div class="mid">{@render children()}</div>
</div>

<style>
	.gauge {
		position: relative;
		width: min(100%, 340px);
		margin: 0 auto;
	}

	svg {
		display: block;
		width: 100%;
	}

	circle {
		fill: none;
		stroke-width: 14;
	}

	.track {
		stroke: var(--color-bg-hover);
	}

	.fill {
		transition: stroke-dasharray 0.4s ease;
	}

	text {
		font-size: 11px;
		fill: var(--color-text-muted);
		text-anchor: middle;
		dominant-baseline: middle;
	}

	text.on {
		fill: var(--color-text-primary);
		font-weight: 500;
	}

	/* Центр — центр дуги, а он ниже середины рисунка. */
	.mid {
		position: absolute;
		inset: 0 0 -14% 0;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
	}

	@media (prefers-reduced-motion: reduce) {
		.fill {
			transition: none;
		}
	}
</style>
