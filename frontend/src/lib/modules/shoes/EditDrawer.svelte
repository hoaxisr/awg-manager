<!-- Окно правки: «Готово» — в черновик, «Отмена» — без следа; случайное закрытие с введённым — через вопрос. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Button, ConfirmModal, SideDrawer } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	interface Props {
		title: string;
		/** Всё нужное заполнено. */
		ready: boolean;
		/** Введено то, чего ещё нет в черновике. */
		touched: boolean;
		doneLabel?: string;
		ondone: () => void;
		onclose: () => void;
		ondelete?: () => void;
		children: Snippet;
		/** Над кнопками. */
		note?: Snippet;
	}

	let { title, ready, touched, doneLabel, ondone, onclose, ondelete, children, note }: Props = $props();

	let asking = $state(false);
</script>

<SideDrawer open {title} onClose={() => (touched ? (asking = true) : onclose())}>
	<div class="fields">{@render children()}</div>
	{#snippet footer()}
		<div class="foot">
			{@render note?.()}
			<div class="kv-actions">
				<Button size="md" variant="primary" disabled={!ready} onclick={ondone}>{doneLabel ?? m.common_done()}</Button>
				<Button size="md" onclick={onclose}>{m.common_cancel()}</Button>
				{#if ondelete}
					<span class="delete"><Button size="md" variant="outline-danger" onclick={ondelete}>{m.common_delete()}</Button></span>
				{/if}
			</div>
		</div>
	{/snippet}
</SideDrawer>

<ConfirmModal
	open={asking}
	title={m.ui_modal_discard_title()}
	message={m.ui_modal_discard_message()}
	confirmLabel={m.common_close()}
	cancelLabel={m.routing_page_stay()}
	onConfirm={onclose}
	onClose={() => (asking = false)}
/>

<style>
	.fields {
		display: flex;
		flex-direction: column;
		gap: 14px;
	}

	.foot {
		flex: 1;
		min-width: 0;
	}

	.delete {
		margin-left: auto;
	}
</style>
