<!-- Поле и кнопка при нём одной высоты: форма, Enter — то же, что кнопка. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { HTMLFormAttributes } from 'svelte/elements';

	let { children, element = $bindable(), ...rest }: HTMLFormAttributes & { children: Snippet; element?: HTMLFormElement } = $props();
</script>

<form bind:this={element} {...rest}>{@render children()}</form>

<style>
	form {
		display: flex;
		/* Ошибка под полем кнопку не двигает. */
		align-items: flex-start;
		gap: 8px;
	}

	form > :global(.field) {
		flex: 1;
		min-width: 0;
	}

	form > :global(.btn.btn) {
		flex: none;
		height: 40px;
		min-height: 40px;
		max-height: 40px;
	}

	/* Против самого поля: над ним место под подпись. */
	form > :global(.field.labelled ~ .btn) {
		margin-top: 9px;
	}
</style>
