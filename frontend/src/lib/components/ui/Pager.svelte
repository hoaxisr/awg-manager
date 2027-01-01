<!-- Листание списка, который приходит страницами; одной страницы не видно. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import Button from './Button.svelte';

	interface Props {
		offset: number;
		limit: number;
		total: number;
		onchange: (offset: number) => void;
	}

	let { offset, limit, total, onchange }: Props = $props();

	const page = $derived(Math.floor(offset / limit) + 1);
	const pages = $derived(Math.ceil(total / limit));
</script>

{#if pages > 1}
	<nav class="pager" aria-label={m.ui_pager_label()}>
		<span>{m.ui_pager_page({ page, pages })}</span>
		<span class="steps">
			<Button size="md" disabled={page <= 1} onclick={() => onchange(offset - limit)}>{m.common_back()}</Button>
			<Button size="md" disabled={page >= pages} onclick={() => onchange(offset + limit)}>{m.ui_pager_next()}</Button>
		</span>
	</nav>
{/if}

<style>
	.pager {
		display: flex;
		align-items: center;
		justify-content: space-between;
		flex-wrap: wrap;
		gap: 12px;
		margin-top: 12px;
		font-size: 14px;
		color: var(--color-text-muted);
	}

	.steps {
		display: flex;
		gap: 8px;
	}
</style>
