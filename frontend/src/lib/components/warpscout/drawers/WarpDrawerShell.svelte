<script lang="ts">
	import type { Snippet } from 'svelte';
	import { m } from '$lib/i18n';
	import { ConfirmModal, SideDrawer } from '$lib/components/ui';

	interface Props {
		title: string;
		/** Есть несохранённые правки: закрытие спросит «Отменить изменения?». */
		dirty: boolean;
		/** Идёт запрос или открыто подтверждение поверх окна: закрыть окно нельзя. */
		locked?: boolean;
		onclose: () => void;
		children: Snippet;
		/** Кнопки внизу; `cancel` — «Отмена» с тем же вопросом, что и Esc. */
		actions: Snippet<[cancel: () => void]>;
	}

	let { title, dirty, locked = false, onclose, children, actions }: Props = $props();

	let askDiscard = $state(false);

	// Esc, крестик, фон и «Отмена» идут сюда. Пока открыто подтверждение,
	// Esc принадлежит ему, а не окну под ним.
	function requestClose(): void {
		if (locked || askDiscard) return;
		if (dirty) askDiscard = true;
		else onclose();
	}
</script>

<SideDrawer open {title} onClose={requestClose}>
	{@render children()}
	{#snippet footer()}
		{@render actions(requestClose)}
	{/snippet}
</SideDrawer>

<ConfirmModal
	open={askDiscard}
	title={m.freevpn_discard_title()}
	message={m.freevpn_discard_message()}
	confirmLabel={m.freevpn_discard_confirm()}
	cancelLabel={m.routing_page_stay()}
	onConfirm={() => {
		askDiscard = false;
		onclose();
	}}
	onClose={() => (askDiscard = false)}
/>
