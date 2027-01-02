import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { model } from './fixtures.test-helper';
import RewriteDrawer from './RewriteDrawer.svelte';

const NAS = { pattern: 'nas.home', addresses: ['192.168.1.20'] };
const M = model({ rewrites: [NAS, { pattern: '*.Lan.home', addresses: ['::1'] }] });

function show(index: number | null, changes: Record<string, unknown> = {}) {
	const calls = { ondone: vi.fn(), onclose: vi.fn(), ondelete: vi.fn() };
	return { ...calls, ...render(RewriteDrawer, { props: { index, model: M, ...calls, ...changes } }) };
}
const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const field = (name: string) => screen.getByLabelText<HTMLInputElement>(name);
const type = (name: string, value: string) => fireEvent.input(field(name), { target: { value } });

afterEach(cleanup);

describe('shoes own DNS answer', () => {
	it('a rewrite keeps several addresses', async () => {
		const { ondone } = show(0);
		await type('Адреса', '192.168.1.20\n192.168.1.21\nfd00::20');
		await fireEvent.click(button('Готово'));
		expect(ondone.mock.calls).toEqual([[{ pattern: 'nas.home', addresses: ['192.168.1.20', '192.168.1.21', 'fd00::20'] }]]);
	});

	it('a new one needs a name and an address', async () => {
		const { ondone } = show(null);
		expect(document.activeElement).toBe(field('Домен'));
		expect(button('Готово')).toBeDisabled();
		await type('Домен', 'tv home');
		await type('Адреса', '192.168.1.0/24');
		expect(field('Домен')).not.toHaveAttribute('aria-invalid');
		await fireEvent.blur(field('Домен'));
		await fireEvent.blur(field('Адреса'));
		expect(field('Домен')).toHaveAccessibleDescription('Это не домен');
		expect(field('Адреса')).toHaveAccessibleDescription('Строка 1: «192.168.1.0/24» — не адрес');
		await type('Адреса', '192.168.1.30');
		expect(button('Готово')).toBeDisabled();
		await type('Домен', 'TV.home');
		expect(button('Готово')).toBeEnabled();
		await type('Адреса', '');
		expect(button('Готово')).toBeDisabled();
		await type('Адреса', '192.168.1.30');
		await fireEvent.click(button('Готово'));
		expect(ondone.mock.calls).toEqual([[{ pattern: 'tv.home', addresses: ['192.168.1.30'] }]]);
	});

	it('a name that is already there is refused', async () => {
		show(null);
		await type('Адреса', '::1');
		await type('Домен', '*.lan.home');
		expect(field('Домен')).toHaveAccessibleDescription('Этот домен уже есть');
		expect(button('Готово')).toBeDisabled();
		cleanup();
		// Сам себе не повтор.
		for (const index of [0, 1]) {
			show(index);
			expect(button('Готово')).toBeEnabled();
			cleanup();
		}
	});

	it('it is deleted without a question; nothing is taken while the settings are being saved', async () => {
		const { ondelete } = show(0);
		await fireEvent.click(button('Удалить'));
		expect(ondelete).toHaveBeenCalledTimes(1);
		cleanup();
		show(0, { busy: true });
		expect(button('Готово')).toBeDisabled();
		expect(screen.queryByRole('button', { name: 'Удалить' })).toBeNull();
	});
});
