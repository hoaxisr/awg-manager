<!-- Полоса карточки туннеля: имя, замена конфигурации, сохранение и отказ ядра. -->
<script lang="ts">
	import { PageHeader } from '$lib/components/layout';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	interface Props {
		tunnelName: string;
		/** Вид туннеля и его интерфейс на роутере. */
		description: string;
		dirty: boolean;
		saving: boolean;
		/** Отказ ядра на последнее сохранение. */
		error: string;
		/** Нет — конфигурацию такого туннеля заменить нечем. */
		onReplace?: () => void;
		onSave: () => void;
	}

	let { tunnelName, description, dirty, saving, error, onReplace, onSave }: Props = $props();
</script>

<div class="sticky-header">
	<PageHeader title={tunnelName} {description} backTo="/tunnels">
		{#snippet actions()}
			{#if onReplace}<Button variant="secondary" size="md" onclick={onReplace}>{m.tunnels_replace()}</Button>{/if}
			<Button variant="primary" size="md" disabled={!dirty || saving} loading={saving} onclick={onSave}>{m.common_save()}</Button>
		{/snippet}
	</PageHeader>
	{#if error}<p class="save-error" role="alert">{error}</p>{/if}
</div>

<style>
	.sticky-header {
		position: sticky;
		top: var(--app-header-height);
		z-index: var(--z-sticky-secondary);
		padding: 12px 0;
		margin-bottom: 12px;
		background: var(--bg-primary);
		border-bottom: 1px solid var(--border);
	}

	.sticky-header :global(.page-header) {
		margin: 0;
	}

	.sticky-header :global(h1) {
		overflow-wrap: anywhere;
	}

	.save-error {
		margin: 8px 0 0;
		font-size: 13px;
		color: var(--color-error);
		overflow-wrap: anywhere;
	}
</style>
