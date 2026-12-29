<!-- Галочка с подписью: нажимается вся строка. С `hideLabel` подпись слышит только диктор. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { m } from '$lib/i18n';
	import FieldHint from './FieldHint.svelte';

	interface Props {
		checked: boolean;
		label: string;
		hideLabel?: boolean;
		disabled?: boolean;
		/** Пояснение за «?» после подписи. */
		help?: string;
		/** Мелко под подписью; диктор читает его вместе с галочкой. */
		note?: Snippet;
		onchange: (checked: boolean) => void;
	}

	let { checked, label, hideLabel = false, disabled = false, help, note, onchange }: Props = $props();
	const id = $props.id();
</script>

{#snippet box()}
<label class="check-row" class:bare={hideLabel} class:is-disabled={disabled}>
	<input
		type="checkbox"
		{checked}
		{disabled}
		aria-labelledby="{id}-label"
		aria-describedby={note ? `${id}-note` : undefined}
		onchange={(e) => onchange(e.currentTarget.checked)}
	/>
	<span class="text" class:sr-only={hideLabel}>
		<span id="{id}-label">{label}</span>
		{#if note}<small id="{id}-note">{@render note()}</small>{/if}
	</span>
</label>
{/snippet}

<!-- «?» — рядом с <label>, не внутри: в подписи галочки другой кнопке не место. -->
{#if help}
	<div class="with-help">{@render box()}<FieldHint text={help} ariaLabel={m.ui_field_help_aria({ label })} /></div>
{:else}
	{@render box()}
{/if}

<style>
	.check-row {
		display: flex;
		align-items: flex-start;
		gap: 10px;
		margin: 0;
		padding: 7px 0;
		font-size: 14px;
		line-height: 1.45;
		color: var(--color-text-primary);
		cursor: pointer;
	}

	.with-help {
		display: flex;
		align-items: flex-start;
	}

	/* По первой строке подписи. */
	.with-help :global(.param-help) {
		align-self: flex-start;
		margin-top: 9px;
	}

	input {
		flex: none;
		width: 18px;
		height: 18px;
		margin: 1px 0 0;
		accent-color: var(--color-accent);
		cursor: inherit;
	}

	.text {
		min-width: 0;
		overflow-wrap: anywhere;
	}

	small {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.bare {
		padding: 0;
	}

	.bare input {
		margin: 0;
	}

	.is-disabled {
		color: var(--color-text-muted);
		cursor: not-allowed;
	}
</style>
