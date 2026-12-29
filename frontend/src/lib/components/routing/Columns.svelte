<!-- Две колонки страницы одной сущности: главное слева, настройки справа; на телефоне — одна. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		/** Пока пишется, правки не принимаются. */
		disabled?: boolean;
		main: Snippet;
		side: Snippet;
	}

	let { disabled = false, main, side }: Props = $props();
</script>

<fieldset {disabled}>
	<div>{@render main()}</div>
	<div>{@render side()}</div>
</fieldset>

<style>
	fieldset {
		display: grid;
		grid-template-columns: minmax(0, 1.75fr) minmax(280px, 1fr);
		align-items: start;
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

	@media (max-width: 760px) {
		fieldset {
			grid-template-columns: minmax(0, 1fr);
		}

		/* Колонки растворяются: длинный список узлов — после настроек, а не над ними. */
		div {
			display: contents;
		}

		fieldset :global([data-card='nodes']) {
			order: 1;
		}
	}
</style>
