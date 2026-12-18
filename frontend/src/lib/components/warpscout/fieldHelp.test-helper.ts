import { expect } from 'vitest';
import { fireEvent, screen, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';

/**
 * Пояснение к полю спрятано за «?» у подписи, как в интерфейсе роутера:
 * под полем текста нет, щелчок по значку показывает его во всплывающей
 * подсказке. Подсказка закрывается Esc, чтобы не мешать следующей проверке.
 */
export async function expectFieldHelp(label: string, text: string): Promise<void> {
	expect(screen.queryByText(text)).toBeNull();
	await fireEvent.click(screen.getByRole('button', { name: m.ui_field_help_aria({ label }) }));
	expect(screen.getByRole('tooltip').textContent?.trim()).toBe(text);
	await fireEvent.keyDown(window, { key: 'Escape' });
	expect(screen.queryByRole('tooltip')).toBeNull();
}

/** Описание окна стоит под его заголовком. */
export function expectEditorDescription(title: string, text: string): void {
	const heading = within(screen.getByRole('dialog', { name: title })).getByRole('heading', { name: title });
	expect(heading.nextElementSibling?.textContent).toBe(text);
}
