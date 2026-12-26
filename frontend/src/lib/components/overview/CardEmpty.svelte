<!-- Пустая карточка «Обзора»: одна фраза на плашке. -->
<script lang="ts">
	interface Props {
		text: string;
	}

	let { text }: Props = $props();
</script>

<p>{text}</p>

<style>
	p {
		padding: 1.5rem;
		border-radius: var(--radius);
		background: var(--color-bg-tertiary);
		color: var(--color-text-muted);
		text-align: center;
	}
</style>
