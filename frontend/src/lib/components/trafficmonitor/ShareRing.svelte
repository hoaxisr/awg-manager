<!-- Кольцо долей, в середине — сумма. -->
<script lang="ts">
	interface Props {
		parts: { color: string; value: number }[];
		/** Сумма с единицей измерения. */
		text: string;
	}

	let { parts, text }: Props = $props();

	const R = 68;
	const LENGTH = 2 * Math.PI * R;

	const arcs = $derived.by(() => {
		const some = parts.filter((p) => p.value > 0);
		const total = some.reduce((s, p) => s + p.value, 0);
		const gap = some.length > 1 ? 2 : 0;
		let offset = 0;
		return some.map(({ color, value }) => {
			const length = (value / total) * LENGTH;
			const arc = { color, length: Math.max(1, length - gap), offset };
			offset += length;
			return arc;
		});
	});
	/** «45,8 ГБ» — число крупно, единица под ним. */
	const cut = $derived(text.lastIndexOf(' '));
</script>

<div class="share">
	<svg viewBox="0 0 168 168" aria-hidden="true">
		<circle class="track" cx="84" cy="84" r={R} />
		{#each arcs as a (a.color)}
			<circle cx="84" cy="84" r={R} style:stroke={a.color} stroke-dasharray="{a.length} {LENGTH}" stroke-dashoffset={-a.offset} />
		{/each}
	</svg>
	<p>{text.slice(0, cut)} <small>{text.slice(cut + 1)}</small></p>
</div>

<style>
	.share {
		position: relative;
		width: 168px;
		height: 168px;
		margin: 12px auto 0;
	}
	svg {
		display: block;
		transform: rotate(-90deg);
	}
	circle {
		fill: none;
		stroke-width: 20;
	}
	.track {
		stroke: var(--color-bg-hover);
	}
	p {
		position: absolute;
		inset: 0;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		margin: 0;
		font-size: 18px;
		font-weight: 500;
		line-height: 1.15;
	}
	small {
		font-size: 12px;
		font-weight: 400;
		color: var(--color-text-muted);
	}
</style>
