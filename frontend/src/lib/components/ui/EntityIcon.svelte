<!-- Плитка-значок: знак, сервис, флаг или картинка каталога; незнакомое имя — общий знак. Диктор её не слышит: имя стоит рядом или на
     кнопке. Подключать напрямую, а не из index.ts: с ней едут контуры всех сервисов. -->
<script lang="ts">
	import { COMMON_ICON, FLAG_SIZE, iconView } from './entityIcons';

	interface Props {
		name: string | undefined;
		/** Сторона плитки, px. */
		size?: number;
	}

	let { name, size = 32 }: Props = $props();

	/** Имя, чья картинка не загрузилась. */
	let failed = $state<string>();
	const view = $derived(iconView(name === failed ? COMMON_ICON : name));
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
	{:else if view.kind === 'image'}
		<img
			class:dim={view.dim}
			src={view.url}
			alt=""
			style:width="{inner}px"
			style:height="{inner}px"
			loading="lazy"
			decoding="async"
			referrerpolicy="no-referrer"
			draggable="false"
			onerror={() => (failed = name)}
		/>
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
	.image,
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

	/* В каталоге есть и белые картинки, и чёрные, по имени их не узнать: контур виден на плитке любого цвета. */
	img {
		object-fit: contain;
		filter: drop-shadow(0 0 0.5px rgb(0 0 0 / 0.7)) drop-shadow(0 0 0.5px rgb(0 0 0 / 0.5));
	}

	:global([data-theme='dark']) img {
		filter: drop-shadow(0 0 0.5px rgb(255 255 255 / 0.6));
	}

	:global([data-theme='dark']) img.dim {
		filter: invert(1);
	}

	svg.flag {
		border-radius: 50%;
		box-shadow: 0 0 0 1px var(--color-border);
	}
</style>
