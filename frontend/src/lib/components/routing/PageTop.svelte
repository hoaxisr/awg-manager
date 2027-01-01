<!-- Верх страницы модуля: ссылка назад и шапка. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { PageHeader } from '$lib/components/layout';
	import { BackLink } from '$lib/components/ui';

	interface Props {
		/** Без него заголовок — название пункта меню. */
		title?: string;
		/** Куда ведёт ссылка над заголовком. */
		back?: { href: string; label: string };
		description?: string;
		actions?: Snippet;
	}

	let { title, back, description, actions }: Props = $props();
</script>

{#if back}<div class="back"><BackLink href={back.href} label={back.label} /></div>{/if}
<PageHeader {title} {description} {actions} />

<style>
	/* Отступ внутри ссылки: стрелка — по левому краю заголовка. */
	.back {
		margin: 0 0 6px -10px;
	}
</style>
