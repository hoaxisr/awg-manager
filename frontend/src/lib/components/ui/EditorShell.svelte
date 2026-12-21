<script lang="ts">
	import { onDestroy, onMount, tick, type Snippet } from 'svelte';
	import { m } from '$lib/i18n';
	import ConfirmModal from './ConfirmModal.svelte';
	import Modal from './Modal.svelte';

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
	// Что сделать после закрытия (переход по ссылке из окна); «Остаться» снимает.
	let afterClose = $state<(() => void) | undefined>();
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
	// Снаружи (bind:this) — для ссылок из окна: `then` выполнится после закрытия.
	export function requestClose(then?: () => void): void {
		if (locked || askDiscard) return;
		afterClose = then;
		if (dirty) askDiscard = true;
		else close();
	}

	function close(): void {
		const then = afterClose;
		afterClose = undefined;
		onclose();
		then?.();
	}
</script>

<!-- requestClose обёрнут намеренно: прямая передача (`onclose={requestClose}`)
     отдала бы аргумент обработчика (событие) в `then`, и его вызвали бы как функцию. -->
{#snippet footer()}
	{@render actions(() => requestClose())}
{/snippet}

<Modal
	open
	{title}
	{description}
	variant="editor"
	width={aside ? WIDE : NORMAL}
	onclose={() => requestClose()}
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
	title={m.editor_discard_title()}
	message={m.editor_discard_message()}
	confirmLabel={m.editor_discard_confirm()}
	cancelLabel={m.routing_page_stay()}
	onConfirm={() => {
		askDiscard = false;
		close();
	}}
	onClose={() => {
		askDiscard = false;
		afterClose = undefined;
	}}
/>

<style>
	.editor-cols {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 0 40px;
		align-items: start;
	}
	/* Поля на всю ширину колонки. */
	.editor-col {
		display: flex;
		flex-direction: column;
		gap: 18px;
		min-width: 0;
	}
	@media (max-width: 760px) {
		.editor-cols {
			grid-template-columns: minmax(0, 1fr);
			gap: 18px;
		}
	}
</style>
