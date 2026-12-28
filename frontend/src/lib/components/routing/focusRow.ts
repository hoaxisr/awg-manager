import { tick } from 'svelte';

/**
 * Строки `i` раздела `id` больше нет: фокус — на той, что теперь на её месте, а без строк — на кнопке, которая добавляет.
 * Строка — `data-row`, и первая кнопка в ней открывает; кнопки раздела — в `data-add`, главная — последняя.
 */
export async function focusRow(id: string, i: number): Promise<void> {
	await tick();
	const root = document.getElementById(id);
	const rows = root?.querySelectorAll('[data-row]') ?? [];
	const row = rows[Math.min(i, rows.length - 1)];
	const add = [...(root?.querySelectorAll<HTMLElement>('[data-add] button') ?? [])].at(-1);
	(row?.querySelector<HTMLElement>('button') ?? add)?.focus();
}
