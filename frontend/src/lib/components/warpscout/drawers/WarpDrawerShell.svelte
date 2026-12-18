<script lang="ts">
	import { onDestroy, onMount, tick, type Snippet } from 'svelte';
	import { m } from '$lib/i18n';
	import { ConfirmModal, SideDrawer } from '$lib/components/ui';

	interface Props {
		title: string;
		/** Короткое пояснение под заголовком окна. */
		description: string;
		/** Есть несохранённые правки: закрытие спросит «Отменить изменения?». */
		dirty: boolean;
		/** Идёт запрос или открыто подтверждение поверх окна: закрыть окно нельзя. */
		locked?: boolean;
		onclose: () => void;
		children: Snippet;
		/** Кнопки внизу; `cancel` — «Отмена» с тем же вопросом, что и Esc. */
		actions: Snippet<[cancel: () => void]>;
	}

	let { title, description, dirty, locked = false, onclose, children, actions }: Props = $props();

	let askDiscard = $state(false);
	let marker = $state<HTMLElement | null>(null);

	// Окно монтируется при открытии: в фокусе сейчас то, что его открыло.
	// Фокус уходит в окно, а при закрытии возвращается открывшему, если тот
	// ещё на странице (пункт меню строки, например, уже исчез).
	const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
	const FOCUSABLE =
		'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

	onMount(async () => {
		await tick();
		marker?.closest('[role="dialog"]')?.querySelector<HTMLElement>(FOCUSABLE)?.focus();
	});
	onDestroy(() => {
		if (opener?.isConnected) opener.focus();
	});

	// Esc, крестик, фон и «Отмена» идут сюда. Пока открыто подтверждение,
	// Esc принадлежит ему, а не окну под ним.
	function requestClose(): void {
		if (locked || askDiscard) return;
		if (dirty) askDiscard = true;
		else onclose();
	}
</script>

<SideDrawer open {title} {description} onClose={requestClose}>
	<span hidden bind:this={marker}></span>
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
