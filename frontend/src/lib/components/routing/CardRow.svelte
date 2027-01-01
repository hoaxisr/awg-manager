<!-- Строка карточки: что это, подпись и, справа, действия. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Button } from '$lib/components/ui';

	interface Props {
		title: string;
		note?: string;
		/** Не действует, хотя и включено. */
		warn?: string;
		bad?: string;
		off?: boolean;
		/** На узком месте действия уходят под текст. */
		wrap?: boolean;
		/** Без него название — не ссылка. */
		onopen?: () => void;
		lead?: Snippet;
		/** На месте названия: выбор другого. */
		name?: Snippet;
		/** Под подписями: полоса расхода и подобное. */
		below?: Snippet;
		children?: Snippet;
	}

	let { title, note, warn, bad, off = false, wrap = false, onopen, lead, name, below, children }: Props = $props();
</script>

<div class="row" class:wrap>
	{@render lead?.()}
	<div class="text" class:off>
		{#if name}{@render name()}{:else if onopen}<Button variant="link" onclick={onopen}>{title}</Button>{:else}<span>{title}</span>{/if}
		{#if note}<small>{note}</small>{/if}
		{#if warn}<small class="warn">{warn}</small>{/if}
		{#if bad}<small class="bad">{bad}</small>{/if}
		{@render below?.()}
	</div>
	{@render children?.()}
</div>

<style>
	.row {
		display: flex;
		align-items: center;
		gap: 12px;
		padding: 9px 0;
		border-top: 1px solid var(--color-border);
	}

	.wrap {
		flex-wrap: wrap;
		gap: 6px 12px;
	}

	.wrap .text {
		flex: 1 1 140px;
	}

	.wrap > :global(:last-child) {
		margin-left: auto;
	}

	.text {
		flex: 1;
		min-width: 0;
		overflow-wrap: anywhere;
	}

	.text :global(.kv-link) {
		text-align: left;
	}

	.off {
		opacity: 0.55;
	}

	.text :global(small) {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.text :global(small.warn) {
		color: var(--color-warning);
	}

	.text :global(small.bad) {
		color: var(--color-error);
	}
</style>
