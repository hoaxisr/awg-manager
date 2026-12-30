<!-- Две колонки страницы одной сущности: главное слева, настройки справа; на телефоне — одна. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		/** Пока пишется, правки не принимаются. */
		disabled?: boolean;
		main: Snippet;
		side: Snippet;
		/** Под колонками во всю ширину: карточки поровну. Без них боковая колонка была бы выше главной. */
		below?: Snippet;
	}

	let { disabled = false, main, side, below }: Props = $props();
</script>

<fieldset {disabled}>
	<div class="columns" class:sticky={below}>
		<div>{@render main()}</div>
		<div>{@render side()}</div>
	</div>
	{#if below}<div class="below">{@render below()}</div>{/if}
</fieldset>

<style>
	fieldset {
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		gap: 12px;
		min-width: 0;
		margin: 0;
		padding: 0;
		border: 0;
	}

	div {
		display: grid;
		gap: 12px;
		min-width: 0;
	}

	.columns {
		grid-template-columns: minmax(0, 1.75fr) minmax(280px, 1fr);
		align-items: start;
	}

	/* Рядом с длинным списком короткая боковая колонка остаётся на виду. Липкая держится в пределах своей сетки, поэтому `below` — вне её. */
	.sticky > div:last-child {
		position: sticky;
		top: calc(var(--app-header-height) + 12px);
	}

	.below {
		grid-template-columns: repeat(auto-fit, minmax(300px, 1fr));
	}

	@media (max-width: 760px) {
		/* Колонки растворяются: длинный список узлов — после настроек, а не над ними. */
		div {
			display: contents;
		}

		fieldset :global([data-card='nodes']) {
			order: 1;
		}
	}
</style>
