<!-- Шторка правки настроек: «Сохранить», «Отмена» и вопрос перед потерей несохранённого. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button, ConfirmModal, SideDrawer } from '$lib/components/ui';

	interface Props {
		open: boolean;
		title: string;
		/** Есть несохранённое. */
		dirty: boolean;
		/** Нет — «Сохранить». */
		saveLabel?: string;
		/** Сохранять пока нечего. */
		saveDisabled?: boolean;
		saving: boolean;
		onsave: () => void;
		onclose: () => void;
		children: Snippet;
	}

	let { open, title, dirty, saveLabel, saveDisabled = false, saving, onsave, onclose, children }: Props = $props();

	let asking = $state(false);

	// Вопрос прошлого открытия не переживает.
	const shown = $derived(open);
	$effect.pre(() => {
		if (shown) untrack(() => (asking = false));
	});

	function requestClose(): void {
		if (saving || asking) return;
		if (dirty) asking = true;
		else onclose();
	}
</script>

<SideDrawer {open} {title} onClose={requestClose}>
	<div class="editor">
		{@render children()}
	</div>
	{#snippet footer()}
		<div class="kv-actions footer">
			<Button variant="primary" size="md" loading={saving} disabled={saveDisabled} onclick={onsave}>{saveLabel ?? m.common_save()}</Button>
			<Button size="md" disabled={saving} onclick={requestClose}>{m.common_cancel()}</Button>
		</div>
	{/snippet}
</SideDrawer>

<ConfirmModal
	open={open && asking}
	title={m.editor_discard_title()}
	message={m.editor_discard_message()}
	confirmLabel={m.editor_discard_confirm()}
	cancelLabel={m.routing_page_stay()}
	onConfirm={onclose}
	onClose={() => (asking = false)}
/>

<style>
	.editor {
		display: flex;
		flex-direction: column;
		gap: 14px;
		font-size: 14px;
	}
	.editor > :global(p) {
		margin: 0;
	}
	/* Подвал шторки прижимает кнопки вправо, а здесь они слева. */
	.footer {
		flex: 1;
		margin-top: 0;
	}
</style>
