<!-- Полоса карточки туннеля: имя, «не применено», замена конфигурации, сохранение и отказ ядра. -->
<script lang="ts">
	import { RefreshCw, Save } from 'lucide-svelte';
	import { Badge, Button, BackLink } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	interface Props {
		tunnelName: string;
		/** Правка записи ядром ещё не применена. */
		stale: boolean;
		dirty: boolean;
		saving: boolean;
		/** Отказ ядра на последнее сохранение. */
		error: string;
		onReplace: () => void;
		onSave: () => void;
	}

	let { tunnelName, stale, dirty, saving, error, onReplace, onSave }: Props = $props();
</script>

<div class="sticky-header">
	<div class="header-left flex items-center gap-4">
		<BackLink href="/tunnels" />
		<div class="flex items-center gap-2.5 flex-wrap">
			<h1 class="page-title text-lg font-semibold">{tunnelName}</h1>
			{#if stale}<Badge state="warn">{m.tunnel_state_not_applied()}</Badge>{/if}
		</div>
	</div>

	<div class="header-actions flex items-center gap-2">
		<Button variant="secondary" onclick={onReplace}>
			{#snippet iconBefore()}<RefreshCw size={16} strokeWidth={2} aria-hidden="true" />{/snippet}
			{m.tunnels_replace()}
		</Button>
		<Button variant="primary" disabled={!dirty || saving} loading={saving} onclick={onSave}>
			{#snippet iconBefore()}<Save size={16} strokeWidth={2} aria-hidden="true" />{/snippet}
			{m.common_save()}
		</Button>
	</div>
	{#if error}<p class="save-error" role="alert">{error}</p>{/if}
</div>

<style>
	/* Sticky header */
	.sticky-header {
		position: sticky;
		top: var(--app-header-height);
		z-index: var(--z-sticky-secondary);
		display: flex;
		justify-content: space-between;
		align-items: center;
		gap: 16px;
		padding: 12px 16px;
		margin: -16px -16px 20px -16px;
		background: var(--bg-primary);
		border-bottom: 1px solid var(--border);
		flex-wrap: wrap;
	}

	.page-title {
		overflow-wrap: anywhere;
	}

	.save-error {
		flex-basis: 100%;
		margin: 0;
		font-size: 13px;
		color: var(--color-error);
		overflow-wrap: anywhere;
	}

	@media (max-width: 600px) {
		.sticky-header {
			gap: 8px;
			padding: 10px;
			margin: -10px -10px 16px;
		}

		.header-left {
			flex-wrap: wrap;
			gap: 8px;
		}

		.page-title {
			font-size: 16px;
		}

		.header-actions {
			width: 100%;
			flex-wrap: wrap;
		}
	}
</style>
