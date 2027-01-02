<!-- Значок «?» с подсказкой. Вид и поведение — как у роутера (ndw-ui-kit, core/components/tooltip):
     открывается наведением, на телефоне касанием; щелчок закрепляет. -->
<script lang="ts">
	import { onDestroy, tick } from 'svelte';
	import question from './icons/ndw/question_S.svg?raw';
	import SvgIcon from './SvgIcon.svelte';
	import { portal } from './portal';

	interface Props {
		text: string;
		ariaLabel?: string;
	}

	let { text, ariaLabel }: Props = $props();

	let open = $state(false);
	let rootEl = $state<HTMLElement | null>(null);
	let triggerEl = $state<HTMLButtonElement | null>(null);
	let popupEl = $state<HTMLDivElement | null>(null);

	let popupTop = $state(0);
	let popupLeft = $state(0);

	const VIEWPORT_PADDING = 12;
	const POPUP_GAP = 6;
	const SHOW_DELAY = 300;
	const HIDE_DELAY = 200;

	const popupId = $props.id();
	let pinned = false;
	let timer: ReturnType<typeof setTimeout> | undefined;

	function close() {
		clearTimeout(timer);
		open = false;
		pinned = false;
	}

	// Щелчок по подсказке, открытой наведением, оставляет её; повторный — закрывает.
	function toggle() {
		if (pinned) return close();
		clearTimeout(timer);
		open = true;
		pinned = true;
	}

	// У касания наведения нет: событие enter приходит вместе с щелчком.
	function hover(e: PointerEvent, over: boolean) {
		if (e.pointerType === 'touch' || pinned) return;
		clearTimeout(timer);
		timer = setTimeout(() => (open = over), over ? SHOW_DELAY : HIDE_DELAY);
	}

	onDestroy(() => clearTimeout(timer));

	function closeOnOutside(e: MouseEvent) {
		if (!open || !rootEl) return;
		const target = e.target as Node;
		if (rootEl.contains(target) || popupEl?.contains(target)) return;
		close();
	}

	// Esc снимает только подсказку. Перехват на window раньше всех и полная
	// остановка: Modal слушает Esc на window и иначе закрылся бы тем же нажатием.
	function closeOnEscape(e: KeyboardEvent) {
		if (e.key !== 'Escape') return;
		e.preventDefault();
		e.stopImmediatePropagation();
		close();
	}

	$effect(() => {
		if (!open) return;
		window.addEventListener('keydown', closeOnEscape, true);
		return () => window.removeEventListener('keydown', closeOnEscape, true);
	});

	function reposition() {
		if (!open || !triggerEl) return;

		const rect = triggerEl.getBoundingClientRect();
		const popupWidth = popupEl?.offsetWidth ?? Math.min(300, window.innerWidth - VIEWPORT_PADDING * 2);
		const popupHeight = popupEl?.offsetHeight ?? 0;

		let left = rect.left + (rect.width - popupWidth) / 2;
		left = Math.max(
			VIEWPORT_PADDING,
			Math.min(left, window.innerWidth - popupWidth - VIEWPORT_PADDING),
		);

		let top = rect.bottom + POPUP_GAP;
		if (popupHeight > 0 && top + popupHeight > window.innerHeight - VIEWPORT_PADDING) {
			top = Math.max(VIEWPORT_PADDING, rect.top - popupHeight - POPUP_GAP);
		}

		popupLeft = left;
		popupTop = top;
	}

	$effect(() => {
		if (!open) return;

		if (triggerEl) {
			const rect = triggerEl.getBoundingClientRect();
			popupLeft = Math.max(VIEWPORT_PADDING, rect.left);
			popupTop = rect.bottom + POPUP_GAP;
		}

		let ready = false;
		const run = async () => {
			await tick();
			reposition();
			ready = true;
		};
		void run();

		const handleChange = () => {
			if (ready) reposition();
		};

		window.addEventListener('resize', handleChange);
		window.addEventListener('scroll', handleChange, true);
		return () => {
			window.removeEventListener('resize', handleChange);
			window.removeEventListener('scroll', handleChange, true);
		};
	});
</script>

<svelte:window onclick={closeOnOutside} />

<span class="param-help" bind:this={rootEl}>
	<button
		type="button"
		class="param-help-trigger hit-area"
		aria-label={ariaLabel ?? text}
		aria-expanded={open}
		aria-describedby={open ? popupId : undefined}
		bind:this={triggerEl}
		onclick={toggle}
		onpointerenter={(e) => hover(e, true)}
		onpointerleave={(e) => hover(e, false)}
	>
		<SvgIcon svg={question} size={16} />
	</button>
</span>

{#if open}
	<div
		id={popupId}
		class="param-help-popup"
		role="tooltip"
		onpointerenter={(e) => hover(e, true)}
		onpointerleave={(e) => hover(e, false)}
		bind:this={popupEl}
		use:portal
		style:top="{popupTop}px"
		style:left="{popupLeft}px"
	>
		{text}
	</div>
{/if}

<style>
	.param-help {
		display: inline-flex;
		align-items: center;
		align-self: center;
		flex-shrink: 0;
		vertical-align: -0.12em;
		margin-left: 0.2rem;
	}

	.param-help-trigger {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 1.05rem;
		height: 1.05rem;
		padding: 0;
		border: none;
		border-radius: 50%;
		background: transparent;
		color: var(--color-text-muted);
		cursor: pointer;
		transition: color 0.12s ease;
	}

	.param-help-trigger:hover,
	.param-help-trigger[aria-expanded='true'] {
		color: var(--color-accent);
	}

	.param-help-trigger:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
		border-radius: 50%;
	}

	:global(.param-help-popup) {
		position: fixed;
		z-index: var(--z-floating);
		width: max-content;
		max-width: min(300px, calc(100vw - 24px));
		box-sizing: border-box;
		padding: 8px 12px;
		border-radius: var(--radius-sm);
		background: var(--ndwu-color-gray-70);
		color: var(--ndwu-color-gray-0);
		font-size: 12px;
		line-height: 17px;
		font-weight: 400;
		overflow-wrap: break-word;
		white-space: normal;
		text-align: left;
		cursor: default;
	}
</style>
