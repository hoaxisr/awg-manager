import { describe, it, expect, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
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
			rows: [row('obf-phobos', 'wg-obfuscator (Phobos)'), row('obf-clusterm', 'wg-obfuscator (ClusterM)')],
		});
		const groups = document.querySelectorAll('.component-actions');
		expect(groups.length).toBe(2);
		for (const g of groups) {
			expect([...g.children].map((c) => c.textContent?.trim())).toEqual(['Установить']);
		}
	});

	it('выключатель ядра — под строкой Phobos', () => {
		render(ObfuscatorBinariesCard, {
			rows: [row('obf-phobos', 'wg-obfuscator (Phobos)', true), row('obf-clusterm', 'wg-obfuscator (ClusterM)')],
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
			rows: [{ ...row('obf-clusterm', 'wg-obfuscator (ClusterM)', true), instances: 2 }],
		});
		const del = screen.getByRole('button', { name: 'Удалить' });
		expect((del as HTMLButtonElement).disabled).toBe(true);
	});
});
