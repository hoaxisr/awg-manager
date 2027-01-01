<!-- Список с галочками: поиск (если задан), строки с точкой «в сети» и «ничего не найдено». -->
<script lang="ts" module>
	export interface CheckRow {
		key: string;
		title: string;
		/** Мелко под названием. */
		note?: string;
		checked: boolean;
		/** Нет — точки нет. */
		online?: boolean;
		disabled?: boolean;
	}
</script>

<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Checkbox, Input, StatusDot } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	interface Props {
		rows: CheckRow[];
		onmark: (key: string, on: boolean) => void;
		/** Без `onsearch` поля поиска нет; строки отбирает владелец. */
		search?: string;
		onsearch?: (search: string) => void;
		/** Между поиском и списком. */
		filters?: Snippet;
		/** Поиск ничего не нашёл. */
		nothing?: boolean;
	}

	let { rows, onmark, search = '', onsearch, filters, nothing = false }: Props = $props();
</script>

{#if onsearch}
	<Input type="search" ariaLabel={m.audience_search()} placeholder={m.audience_search()} value={search} oninput={onsearch} fullWidth />
{/if}
{@render filters?.()}
{#if rows.length > 0}
	<ul>
		{#each rows as r (r.key)}
			<li class="row" class:off={r.disabled}>
				{#snippet about()}{r.note}{/snippet}
				<Checkbox label={r.title} hideLabel note={r.note ? about : undefined} checked={r.checked} disabled={r.disabled} onchange={(on) => onmark(r.key, on)} />
				{#if r.online !== undefined}<StatusDot variant={r.online ? 'success' : 'muted'} />{/if}
				<span class="text" aria-hidden="true">{r.title}{#if r.note}<small>{r.note}</small>{/if}</span>
			</li>
		{/each}
	</ul>
{/if}
{#if nothing}<p role="status">{m.common_nothing_found()}</p>{/if}

<style>
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}

	.row {
		position: relative;
		display: flex;
		align-items: center;
		gap: 12px;
		padding: 9px 0 9px 30px;
		border-top: 1px solid var(--color-border);
		font-size: 14px;
	}

	/* Нажимается вся строка. */
	.row > :global(label) {
		position: absolute;
		inset: 0;
		align-items: center;
	}

	.text {
		min-width: 0;
		overflow-wrap: anywhere;
	}

	.off .text {
		color: var(--color-text-muted);
	}

	small {
		display: block;
		margin-top: 1px;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	p {
		margin: 0;
		font-size: 13px;
		color: var(--color-text-secondary);
	}
</style>
