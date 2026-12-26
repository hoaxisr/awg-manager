<script lang="ts">
	// Клавиши, которых нет на экранной клавиатуре (B35).
	import { m } from '$lib/i18n';
	import type { keyBytes } from './keys';

	type Key = Parameters<typeof keyBytes>[0];

	interface Props {
		/** Ctrl нажат и ждёт следующую букву. */
		ctrl: boolean;
		onctrl: () => void;
		onkey: (key: Key) => void;
	}

	let { ctrl, onctrl, onkey }: Props = $props();
</script>

<!-- Не Button: клавише нужны aria-pressed и mousedown — без его отмены поле ввода
     теряет фокус и экранная клавиатура закрывается. -->
{#snippet button(label: string, onclick: () => void, name?: string, pressed?: boolean)}
	<button type="button" aria-label={name} aria-pressed={pressed} onmousedown={(e) => e.preventDefault()} {onclick}>
		{label}
	</button>
{/snippet}

<div class="terminal-keys" role="group" aria-label={m.m_terminal_keys()}>
	{@render button('Esc', () => onkey('Esc'))}
	{@render button('Tab', () => onkey('Tab'))}
	{@render button('Ctrl', onctrl, undefined, ctrl)}
	{@render button('/', () => onkey('/'))}
	{@render button('←', () => onkey('Left'), m.m_terminal_key_left())}
	{@render button('↓', () => onkey('Down'), m.m_terminal_key_down())}
	{@render button('↑', () => onkey('Up'), m.m_terminal_key_up())}
	{@render button('→', () => onkey('Right'), m.m_terminal_key_right())}
</div>

<style>
	/* Кнопка «!» канала develop встаёт над рядом: 40px клавиши, поля и линия. */
	:global(:root:has(.terminal-keys)) {
		--fab-lift: 53px;
	}

	.terminal-keys {
		display: grid;
		grid-template-columns: repeat(8, minmax(0, 1fr));
		gap: 4px;
		padding: 6px;
		background: var(--color-bg-tertiary);
		border-top: 1px solid var(--color-border);
	}

	button {
		height: 40px;
		padding: 0;
		border: 0;
		border-radius: var(--radius-sm);
		background: var(--color-bg-hover);
		color: var(--color-text-primary);
		font: inherit;
		font-size: 12px;
		cursor: pointer;
		/* Частые нажатия не увеличивают страницу. */
		touch-action: manipulation;
	}

	button[aria-pressed='true'] {
		background: var(--color-accent);
		color: var(--color-bg-primary);
	}

	button:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 1px;
	}
</style>
