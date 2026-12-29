<!-- Карточка страницы группы: заголовок с кнопкой и, если дело в ней, — чего не принял fircd. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { CardId } from './groupProblems';

	interface Props {
		id: CardId;
		title: string;
		/** Пояснение под заголовком. */
		desc?: string;
		/** Что не так; карточка выделена. */
		problem?: string;
		/** Справа от заголовка. */
		actions?: Snippet;
		children: Snippet;
	}

	let { id, title, desc, problem, actions, children }: Props = $props();
</script>

<section class:bad={problem} data-card={id} aria-labelledby="card-{id}">
	<div class="head">
		<h2 class="kv-title" id="card-{id}">{title}</h2>
		{@render actions?.()}
	</div>
	{#if desc}<p class="kv-desc">{desc}</p>{/if}
	{#if problem}<p class="problem">{problem}</p>{/if}
	{@render children()}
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

	.problem {
		margin: 0 0 8px;
		color: var(--color-error);
		overflow-wrap: anywhere;
	}
</style>
