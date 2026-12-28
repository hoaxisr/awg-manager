<!-- Плитка-значок: знак, сервис или флаг; незнакомое имя — общий знак. Диктор её не слышит: имя стоит рядом или на
     кнопке. Подключать напрямую, а не из index.ts: с ней едут контуры всех сервисов. -->
<script lang="ts">
	import { FLAG_SIZE, iconView } from './entityIcons';

	interface Props {
		name: string | undefined;
		/** Сторона плитки, px. */
		size?: number;
	}

	let { name, size = 32 }: Props = $props();

	const view = $derived(iconView(name));
	const inner = $derived(Math.round(size * 0.58));
</script>

<span class="tile {view.kind}" aria-hidden="true" data-icon={name} style:width="{size}px" style:height="{size}px">
	{#if view.kind === 'mark'}
		{@const Mark = view.mark}
		<Mark size={inner} strokeWidth={1.75} />
	{:else if view.kind === 'flag'}
		<svg class="flag" width={inner + 4} height={inner + 4} viewBox="0 0 {FLAG_SIZE} {FLAG_SIZE}">
			{#each view.layers as [fill, d], i (i)}<path {fill} {d} />{/each}
		</svg>
	{:else}
		<svg
			class:dim={view.dim}
			width={inner}
			height={inner}
			viewBox={view.brand.viewBox ?? '0 0 24 24'}
			style:--brand="#{view.brand.hex}"
		>
			<path d={view.brand.path} fill="currentColor" fill-rule={view.brand.fillRule} />
		</svg>
	{/if}
</span>

<style>
	.tile {
		display: inline-flex;
		flex: none;
		align-items: center;
		justify-content: center;
		border-radius: var(--radius);
		/* Плитки перекрываются: под полупрозрачной была бы видна соседняя. */
		background: linear-gradient(var(--color-accent-tint), var(--color-accent-tint)) var(--color-bg-secondary);
		color: var(--color-accent);
	}

	.brand,
	.flag:not(svg) {
		background: var(--color-bg-secondary);
		box-shadow: inset 0 0 0 1px var(--color-border);
	}

	.brand svg {
		color: var(--brand);
	}

	:global([data-theme='dark']) .brand .dim {
		color: var(--color-text-primary);
	}

	svg.flag {
		border-radius: 50%;
		box-shadow: 0 0 0 1px var(--color-border);
	}
</style>
