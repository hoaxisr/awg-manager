import { tick } from 'svelte';

/** Фокус — в открытое окно: иначе клавиши уходят в оболочку под ним. */
export function focusInside(node: HTMLElement): void {
	// Modal при открытии переносит себя в `body`, перенос снимает фокус.
	void tick().then(() => node.querySelector<HTMLElement>('input, button')?.focus());
}
