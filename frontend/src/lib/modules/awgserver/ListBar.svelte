<!-- Строка над таблицей: итог словами и, справа, «Добавить …». -->
<script lang="ts">
	import { Button } from '$lib/components/ui';

	interface Props {
		summary: string;
		add: string;
		/** Без него кнопка недоступна: окна добавления ещё нет. */
		onadd?: () => void;
	}

	let { summary, add, onadd }: Props = $props();
</script>

<div class="list-bar">
	<span>{summary}</span>
	<Button variant="primary" size="md" disabled={!onadd} onclick={onadd}>{add}</Button>
</div>

<style>
	.list-bar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		flex-wrap: wrap;
		gap: 8px 12px;
		margin-bottom: 12px;
		font-size: 12px;
		color: var(--color-text-secondary);
	}
</style>
