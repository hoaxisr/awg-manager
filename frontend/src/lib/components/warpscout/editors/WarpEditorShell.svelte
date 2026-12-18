<script lang="ts">
	import { onDestroy, onMount, tick, type Snippet } from 'svelte';
	import { m } from '$lib/i18n';
	import { ConfirmModal, Modal } from '$lib/components/ui';

	interface Props {
		title: string;
		/** Короткое пояснение под заголовком окна. */
		description: string;
		/** Есть несохранённые правки: закрытие спросит «Отменить изменения?». */
		dirty: boolean;
		/** Идёт запрос или открыто подтверждение поверх окна: закрыть окно нельзя. */
		locked?: boolean;
		onclose: () => void;
		/** Левая колонка широкого окна или единственная колонка обычного. */
		children: Snippet;
		/** Правая колонка: окно становится широким, в две колонки. */
		aside?: Snippet;
		/** Кнопки внизу; `cancel` — «Отмена» с тем же вопросом, что и Esc. */
		actions: Snippet<[cancel: () => void]>;
	}

	let { title, description, dirty, locked = false, onclose, children, aside, actions }: Props = $props();

	// Широкое — профиль, обфускация, создание туннеля; обычное — лёгкие окна.
	const WIDE = 'min(80vw, 1100px)';
	const NORMAL = '560px';

	let askDiscard = $state(false);
	let marker = $state<HTMLElement | null>(null);

	// Окно монтируется при открытии: в фокусе сейчас то, что его открыло.
	// Фокус уходит в первое поле окна, а при закрытии возвращается открывшему,
	// если тот ещё на странице (пункт меню строки, например, уже исчез).
	const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
	const FOCUSABLE =
		'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

	// Сначала поле: кнопка «?» у подписи стоит в DOM раньше своего поля.
	const FIELD =
		'input:not([disabled]):not([type="hidden"]), select:not([disabled]), textarea:not([disabled]), [aria-haspopup="listbox"]:not([disabled])';

	onMount(async () => {
		await tick();
		const body = marker?.closest('.modal-body');
		const target =
			body?.querySelector<HTMLElement>(FIELD) ??
			body?.querySelector<HTMLElement>(FOCUSABLE) ??
			marker?.closest('[role="dialog"]')?.querySelector<HTMLElement>(FOCUSABLE);
		target?.focus();
	});
	onDestroy(() => {
		if (opener?.isConnected) opener.focus();
	});

	// Esc, крестик, фон и «Отмена» идут сюда. Пока открыто подтверждение,
	// Esc принадлежит ему (оно верхнее в стеке модалок), а не окну под ним.
	function requestClose(): void {
		if (locked || askDiscard) return;
		if (dirty) askDiscard = true;
		else onclose();
	}
</script>

{#snippet footer()}
	{@render actions(requestClose)}
{/snippet}

<Modal
	open
	{title}
	{description}
	variant="editor"
	width={aside ? WIDE : NORMAL}
	onclose={requestClose}
	actions={footer}
>
	<span hidden bind:this={marker}></span>
	{#if aside}
		<div class="editor-cols">
			<div class="editor-col">{@render children()}</div>
			<div class="editor-col">{@render aside()}</div>
		</div>
	{:else}
		<div class="editor-col">{@render children()}</div>
	{/if}
</Modal>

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

<style>
	.editor-cols {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 0 40px;
		align-items: start;
	}
	/* Поля на всю ширину колонки; подпись на рамке требует места сверху. */
	.editor-col {
		display: flex;
		flex-direction: column;
		gap: 18px;
		min-width: 0;
		padding-top: 6px;
	}
	@media (max-width: 760px) {
		.editor-cols {
			grid-template-columns: minmax(0, 1fr);
			gap: 18px;
		}
	}
</style>
