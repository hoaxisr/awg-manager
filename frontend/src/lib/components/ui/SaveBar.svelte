<!-- Нижняя полоса страницы с черновиком: есть несохранённое — прилипает к низу окна, нет — её нет в DOM. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { m } from '$lib/i18n';
	import Button from './Button.svelte';

	interface Props {
		dirty: boolean;
		saving?: boolean;
		/** «Сохранить» недоступно, отменить можно. */
		disabled?: boolean;
		/** Что будет при сохранении — справа от кнопок. */
		note?: string;
		onsave: () => void;
		oncancel: () => void;
		/** Отказ, спор: над кнопками, прилипает вместе с ними — иначе полоса закрыла бы ответ на «Сохранить». */
		children?: Snippet;
	}

	let { dirty, saving = false, disabled = false, note = '', onsave, oncancel, children }: Props = $props();
</script>

{#if dirty}
	<div class="save-bar">
		{@render children?.()}
		<div class="row">
			<Button size="md" variant="primary" loading={saving} {disabled} onclick={() => onsave()}>{m.common_save()}</Button>
			<Button size="md" disabled={saving} onclick={() => oncancel()}>{m.common_cancel()}</Button>
			{#if note}<span class="note">{note}</span>{/if}
		</div>
	</div>
{/if}

<style>
	.save-bar {
		position: sticky;
		bottom: 0;
		z-index: var(--z-sticky-secondary);
		/* Отступ плашки сверху — внутри полосы. */
		display: flow-root;
		margin-top: 20px;
		background: var(--color-bg-primary);
	}

	.row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 10px;
		padding: 14px 0;
		border-top: 1px solid var(--color-border);
	}

	.row:not(:first-child) {
		margin-top: 14px;
	}

	/* Рядом с кнопками, пока помещается целиком. */
	.note {
		flex: 1 1 260px;
		font-size: 13px;
		color: var(--color-text-muted);
	}
</style>
