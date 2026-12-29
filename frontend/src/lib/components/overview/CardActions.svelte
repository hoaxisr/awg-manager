<!-- Низ карточки «Обзора»: «Добавить …» и ссылка на страницу всех. -->
<script lang="ts">
	import { Button } from '$lib/components/ui';

	interface Props {
		add?: string;
		addText: string;
		href: string;
		text: string;
	}

	let { add, addText, href, text }: Props = $props();
</script>

<div class="actions">
	{#if add}<Button variant="secondary" size="sm" href={add}>{addText}</Button>{/if}
	<a {href}>{text}</a>
</div>

<style>
	.actions {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 0.75rem;
		margin-top: 1rem;
	}
	a {
		color: var(--color-accent);
	}
</style>
