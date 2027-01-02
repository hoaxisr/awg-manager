<!-- Иконка из файла svg (`?raw`), цвет — currentColor. -->
<script lang="ts" module>
	let instance = 0;
</script>

<script lang="ts">
	interface Props {
		svg: string;
		size: number;
		ariaHidden?: boolean;
	}

	let { svg, size, ariaHidden = true }: Props = $props();

	// id внутри svg (clipPath, <use href="#…">) уникальны на экземпляр: две одинаковые иконки на странице не делят ссылки.
	const suffix = `-ndw${++instance}`;
	const own = $derived(
		svg.replace(/\bid="([^"]+)"/g, `id="$1${suffix}"`).replace(/(url\(#|href="#)([^")]+)/g, `$1$2${suffix}`),
	);
</script>

<span class="ndw-icon" style:--ndw-icon-size="{size}px" aria-hidden={ariaHidden}>{@html own}</span>

<style>
	.ndw-icon {
		display: inline-flex;
		flex-shrink: 0;
		width: var(--ndw-icon-size);
		height: var(--ndw-icon-size);
	}

	.ndw-icon :global(svg) {
		width: 100%;
		height: 100%;
	}
</style>
