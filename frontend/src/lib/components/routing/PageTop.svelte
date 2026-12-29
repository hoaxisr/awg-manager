<!-- Верх страницы модуля: ссылка назад и шапка. -->
<script lang="ts">
	import { PageHeader } from '$lib/components/layout';
	import { BackLink } from '$lib/components/ui';

	interface Props {
		/** Без него заголовок — название пункта меню. */
		title?: string;
		/** Куда ведёт ссылка над заголовком. */
		back?: { href: string; label: string };
		description?: string;
	}

	let { title, back, description }: Props = $props();
</script>

{#if back}<div class="back"><BackLink href={back.href} label={back.label} /></div>{/if}
<PageHeader {title} {description} />

<style>
	/* Отступ внутри ссылки: стрелка — по левому краю заголовка. */
	.back {
		margin: 0 0 6px -10px;
	}
</style>
