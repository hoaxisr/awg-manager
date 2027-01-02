import { flush, h, open, reset } from './Shoes.test-helper';
import { expect, it, vi } from 'vitest';
import { fireEvent, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { shoesState } from '$lib/modules/shoes/fixtures.test-helper';

reset();

// Мутации: выключатель зовёт `setEnabled(false)` напрямую; сравнивается не тот ответ модуля.
it('выключатель сначала спрашивает модуль, прописан ли DNS в роутере', async () => {
	const fetched = vi.fn(async (url: string) => new Response(url.endsWith('/router-dns') ? '{"listed":true}' : '[]'));
	vi.stubGlobal('fetch', fetched);
	const state = shoesState();
	await open(state);
	await fireEvent.click(screen.getByRole('checkbox', { name: m.nav_item_engine() }));
	await flush();
	expect(fetched).toHaveBeenCalledWith('/api/m/shoes/router-dns', expect.anything());
	expect(screen.getByText(m.m_shoes_off_text({ dns: state.clientDns }))).toBeTruthy();
	expect(h.disable).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: m.m_shoes_off_confirm() }));
	await flush();
	expect(h.disable).toHaveBeenCalledTimes(1);
	vi.unstubAllGlobals();
});
