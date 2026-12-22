<!-- Данные не загрузились: что случилось — словами, «Повторить», технический ответ — под раскрытием. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { Button } from '$lib/components/ui';
	import { failure } from '$lib/utils/failure';

	interface Props {
		title: string;
		/** Ошибка запроса как есть (Error или её текст). */
		error: unknown;
		onretry: () => void;
	}

	let { title, error, onretry }: Props = $props();

	const f = $derived(failure(error));
</script>

<div class="load-error" role="alert">
	<p class="load-error-title">{title}: {f.reason}</p>
	<Button variant="secondary" size="sm" onclick={onretry}>{m.common_retry()}</Button>
	{#if f.details}
		<details class="load-error-details">
			<summary>{m.failure_details()}</summary>
			{f.details}
		</details>
	{/if}
</div>

<style>
	.load-error {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 12px;
		padding: 16px;
		border-radius: 8px;
		background: var(--color-bg-tertiary);
		overflow-wrap: anywhere;
	}

	.load-error-title {
		margin: 0;
		color: var(--color-text-primary);
	}

	.load-error-details {
		max-width: 100%;
		font-size: 12px;
		color: var(--color-text-muted);
	}

	.load-error-details summary {
		cursor: pointer;
	}
</style>
