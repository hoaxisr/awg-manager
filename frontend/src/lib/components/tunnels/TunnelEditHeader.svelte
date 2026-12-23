<script lang="ts">
	import { Download, RefreshCw, Save, SaveAll } from 'lucide-svelte';
	import { Button, BackLink } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { WarpAutopilotInfo } from '$lib/types';
	import WarpAutopilotBadge from './WarpAutopilotBadge.svelte';

	interface Props {
		tunnelName: string;
		/** Туннель включён: правки вступят в силу после перезапуска — предлагаем его сразу. */
		running: boolean;
		locked?: boolean;
		warpAutopilot?: WarpAutopilotInfo | null;
		/** Какая из кнопок сохранения сейчас работает. */
		saving: 'save' | 'restart' | null;
		onReplace: () => void;
		onExport: () => void;
		onSave: () => void;
		onSaveAndRestart: () => void;
	}

	let {
		tunnelName,
		running,
		locked = false,
		warpAutopilot,
		saving,
		onReplace,
		onExport,
		onSave,
		onSaveAndRestart
	}: Props = $props();

	const lockNote = $derived(locked ? m.tunnels_card_locked_title() : undefined);
</script>

<div class="sticky-header">
	<div class="header-left flex items-center gap-4">
		<BackLink href="/tunnels" />
		<div class="flex items-center gap-2.5">
			<h1 class="page-title text-lg font-semibold">{tunnelName}</h1>
			<WarpAutopilotBadge autopilot={warpAutopilot} size="sm" />
		</div>
	</div>

	<div class="header-actions flex items-center gap-2">
		<Button variant="secondary" disabled={locked} title={lockNote} onclick={onReplace}>
			{#snippet iconBefore()}<RefreshCw size={16} strokeWidth={2} aria-hidden="true" />{/snippet}
			{m.tunnels_replace()}
		</Button>
		<Button variant="secondary" onclick={onExport}>
			{#snippet iconBefore()}<Download size={16} strokeWidth={2} aria-hidden="true" />{/snippet}
			{m.common_download()}
		</Button>
		{#if running}
			<Button
				variant="secondary"
				disabled={saving !== null || locked}
				title={lockNote}
				loading={saving === 'restart'}
				onclick={onSaveAndRestart}
			>
				{#snippet iconBefore()}<SaveAll size={16} strokeWidth={2} aria-hidden="true" />{/snippet}
				{m.tunnel_edit_header_save_restart()}
			</Button>
		{/if}
		<Button
			variant="primary"
			disabled={saving !== null || locked}
			title={lockNote}
			loading={saving === 'save'}
			onclick={onSave}
		>
			{#snippet iconBefore()}<Save size={16} strokeWidth={2} aria-hidden="true" />{/snippet}
			{m.common_save()}
		</Button>
	</div>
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
