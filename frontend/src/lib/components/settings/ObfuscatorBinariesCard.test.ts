import { describe, it, expect, vi } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import ObfuscatorBinariesCard, { type ObfuscatorBinaryRow } from './ObfuscatorBinariesCard.svelte';

const row = (key: ObfuscatorBinaryRow['key'], label: string, present = false): ObfuscatorBinaryRow => ({
	key,
	label,
	present,
	installAvailable: true,
	updateAvailable: false,
	busy: false,
	instances: 0,
	oninstall: vi.fn(),
	onuninstall: vi.fn(),
});
const phobosKernel = createRawSnippet(() => ({ render: () => '<div data-testid="kernel">Phobos в ядре</div>' }));

describe('ObfuscatorBinariesCard', () => {
	// Пол ширины держится на селекторе :only-child: вторая кнопка в ветке
	// «не установлен» молча отвязала бы его.
	it('у неустановленного обфускатора «Установить» — единственная кнопка', () => {
		render(ObfuscatorBinariesCard, {
			rows: [row('obf-phobos', 'wg-obfuscator (Phobos)')],
		});
		const groups = document.querySelectorAll('.component-actions');
		expect(groups.length).toBe(1);
		for (const g of groups) {
			expect([...g.children].map((c) => c.textContent?.trim())).toEqual(['Установить']);
		}
	});

	it('выключатель ядра — под строкой Phobos', () => {
		render(ObfuscatorBinariesCard, {
			rows: [row('obf-phobos', 'wg-obfuscator (Phobos)', true)],
			phobosKernel,
		});
		expect(screen.getByTestId('kernel').previousElementSibling?.textContent).toContain('Phobos');
	});

	it('строки Phobos нет (не наша арка) — выключатель ядра всё равно виден', () => {
		render(ObfuscatorBinariesCard, { rows: [], phobosKernel });
		expect(screen.getAllByTestId('kernel')).toHaveLength(1);
	});

	it('показывать нечего — карточки нет', () => {
		const { container } = render(ObfuscatorBinariesCard, { rows: [] });
		expect(container.querySelector('.card')).toBeNull();
	});

	it('удаление заперто, пока есть туннели с обфускатором', () => {
		render(ObfuscatorBinariesCard, {
			rows: [{ ...row('obf-phobos', 'wg-obfuscator (Phobos)', true), instances: 2 }],
		});
		const del = screen.getByRole('button', { name: 'Удалить' });
		expect((del as HTMLButtonElement).disabled).toBe(true);
	});
});

it('clears only a pending first download after confirmation', async () => {
	const item = { ...row('obf-phobos', 'Phobos'), hasDownload: true, onclear: vi.fn() };
	render(ObfuscatorBinariesCard, { rows: [item] });
	await fireEvent.click(screen.getByRole('button', { name: 'Очистить загрузку' }));
	expect(item.onclear).not.toHaveBeenCalled();
	await fireEvent.click(await screen.findByRole('button', { name: 'Удалить' }));
	expect(item.onclear).toHaveBeenCalledOnce();
	expect(item.onuninstall).not.toHaveBeenCalled();
});
