import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { ScanRoute } from './api';
import ScanViaEditor from './ScanViaEditor.svelte';

const route = (over: Partial<ScanRoute>): ScanRoute => ({ name: 'ppp0', label: 'Ростелеком', kind: 'wan', up: true, ...over });
const ROUTES = [route({}), route({ name: 'eth3', label: 'Запасной', up: false }), route({ name: 'opkgtun3', label: 'WARP HEL', kind: 'warp' })];

function show(over = {}) {
	const on = { onsave: vi.fn(), onclose: vi.fn() };
	return { ...on, ...render(ScanViaEditor, { props: { open: true, value: '', routes: ROUTES, saving: false, ...on, ...over } }) };
}
const press = (name: string | RegExp) => fireEvent.click(screen.getByRole('button', { name }));
const open = () => fireEvent.click(document.querySelector('[aria-haspopup]')!);
const options = () => screen.getAllByRole('option').map((o) => o.textContent?.trim());
const pick = async (label: string) => {
	await open();
	await fireEvent.click(screen.getByRole('option', { name: label }));
};

// Открытый список следит за своим размером; в jsdom ResizeObserver нет.
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
afterEach(cleanup);

describe('ScanViaEditor', () => {
	it('lists the router names, never the kernel ones, and saves the chosen one', async () => {
		const { onsave } = show();
		await open();
		expect(options()).toEqual(['Основное подключение', 'Ростелеком', 'Запасной — не работает', 'WARP HEL']);
		await fireEvent.click(screen.getByRole('option', { name: 'Ростелеком' }));
		await press(m.common_save());
		expect(onsave.mock.calls).toEqual([['ppp0']]);
	});

	it('returns to the main connection and keeps a lost one visible', async () => {
		const { onsave } = show({ value: 'ppp7' });
		expect(screen.getByRole('dialog').textContent).toContain('Выбранного подключения больше нет');
		expect(screen.getByRole('dialog').textContent).not.toContain('ppp7');
		await pick('Основное подключение');
		await press(m.common_save());
		expect(onsave.mock.calls).toEqual([['']]);
	});

	it('warns about searching through a WARP connection', async () => {
		show();
		expect(screen.queryByText(m.m_freevpn_via_warp())).toBeNull();
		await pick('WARP HEL');
		expect(screen.getByText(m.m_freevpn_via_warp())).toBeTruthy();
	});

	it('asks before throwing the change away and takes the value anew on opening', async () => {
		const { onclose, rerender } = show();
		await pick('Ростелеком');
		await press(m.common_cancel());
		expect(onclose).not.toHaveBeenCalled();
		await press(m.editor_discard_confirm());
		expect(onclose).toHaveBeenCalledTimes(1);
		await rerender({ open: false });
		await rerender({ open: true, value: 'opkgtun3' });
		await press(m.common_cancel());
		expect(onclose).toHaveBeenCalledTimes(2);
	});
});
