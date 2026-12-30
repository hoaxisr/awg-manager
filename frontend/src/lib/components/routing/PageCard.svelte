<!-- Карточка страницы движка: заголовок с кнопкой и, если дело в ней, — чего не принял движок. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { ChevronDown } from 'lucide-svelte';
	import HelpTitle from '$lib/components/ui/HelpTitle.svelte';

	interface Props {
		id: string;
		title: string;
		/** Пояснение под заголовком. */
		desc?: string;
		/** Пояснение за «?» у заголовка. */
		help?: string;
		/** Что не так; карточка выделена. */
		problem?: string;
		/** Справа от заголовка. */
		actions?: Snippet;
		children: Snippet;
		/** Сворачивается нажатием на заголовок; `brief` — что внутри, пока свёрнута. */
		fold?: { open: boolean; brief: string; ontoggle: () => void };
	}

	let { id, title, desc, help, problem, actions, children, fold }: Props = $props();
</script>

<section class:bad={problem} data-card={id} aria-labelledby="card-{id}">
	<div class="head">
		{#if fold}
			<h2 class="kv-title">
				<button type="button" class="fold" aria-expanded={fold.open} onclick={fold.ontoggle}>
					<span id="card-{id}">{title}</span><span class="chevron" class:open={fold.open} aria-hidden="true"><ChevronDown size={18} /></span>
				</button>
			</h2>
		{:else}
			<HelpTitle {title} {help} id="card-{id}" />
		{/if}
		{@render actions?.()}
	</div>
	{#if desc}<p class="kv-desc">{desc}</p>{/if}
	{#if problem}<p class="problem">{problem}</p>{/if}
	{#if fold && !fold.open}<p class="kv-muted brief">{fold.brief}</p>{:else}{@render children()}{/if}
</section>

<style>
	section {
		min-width: 0;
		padding: 16px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		background: var(--color-bg-secondary);
		font-size: 14px;
	}

	section.bad {
		border-color: var(--color-error);
	}

	.head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		margin-bottom: 8px;
	}

	.head:has(+ .kv-desc) {
		margin-bottom: 0;
	}

	.fold {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		padding: 0;
		border: 0;
		background: none;
		color: inherit;
		font: inherit;
		text-align: left;
		cursor: pointer;
	}

	.fold:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	.chevron {
		display: inline-flex;
		flex-shrink: 0;
		color: var(--color-text-muted);
		transition: transform var(--t-fast) ease;
	}

	.chevron.open {
		transform: rotate(180deg);
	}

	.brief {
		margin: 0;
	}

	.problem {
		margin: 0 0 8px;
		color: var(--color-error);
		overflow-wrap: anywhere;
	}
</style>
