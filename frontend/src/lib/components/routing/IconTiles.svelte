<!-- Раздел выбора значка: подпись и плитки, выбранная отмечена. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import type { IconChoice } from './iconChoices';

	interface Props {
		title: string;
		icons: IconChoice[];
		value: string | undefined;
		onchange: (name: string) => void;
		/** Под плитками. */
		children?: Snippet;
	}

	let { title, icons, value, onchange, children }: Props = $props();
</script>

<fieldset>
	<legend>{title}</legend>
	<div class="icons">
		{#each icons as icon (icon.id)}
			<button
				type="button"
				aria-label={icon.name}
				title={icon.name}
				aria-pressed={icon.id === value}
				onclick={() => onchange(icon.id)}
			>
				<EntityIcon name={icon.id} size={36} />
			</button>
		{/each}
	</div>
	{@render children?.()}
</fieldset>

<style>
	fieldset {
		min-width: 0;
		margin: 12px 0 0;
		padding: 0;
		border: 0;
	}

	legend {
		margin-bottom: 6px;
		padding: 0;
		font-size: 13px;
		font-weight: 500;
		color: var(--color-text-secondary);
	}

	.icons {
		display: flex;
		flex-wrap: wrap;
		gap: 6px;
	}

	button {
		display: inline-flex;
		padding: 1px;
		border: 1px solid transparent;
		border-radius: var(--radius);
		background: none;
		cursor: pointer;
	}

	button:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	button:hover {
		border-color: var(--color-border);
	}

	button[aria-pressed='true'] {
		border-color: var(--color-accent);
	}
</style>
