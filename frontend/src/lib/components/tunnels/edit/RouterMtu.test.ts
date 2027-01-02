// MTU изменили в Keenetic: что сказано, что шлёт каждое из двух действий и куда попадает отказ.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';
import { tunnel } from '$lib/test-utils/tunnel';

const h = vi.hoisted(() => ({ edit: vi.fn(), restore: vi.fn(), refetch: vi.fn() }));
vi.mock('$lib/api/tunnels', () => ({ edit: h.edit, restoreMtu: h.restore }));
vi.mock('$lib/stores/tunnels', () => ({ tunnels: { refetch: h.refetch } }));

import RouterMtu from './RouterMtu.svelte';

const t = tunnel({ routerMtu: 1300 });
const click = (name: string) => fireEvent.click(screen.getByRole('button', { name }));

beforeEach(() => {
	vi.resetAllMocks();
	render(RouterMtu, { tunnel: t, mtu: 1300 });
});

describe('MTU из Keenetic', () => {
	it('названы оба значения', () => {
		expect(screen.getByText('MTU туннеля изменили в Keenetic: теперь 1300, а здесь сохранено 1280.')).toBeTruthy();
	});

	it('«Взять» — обычная правка туннеля: блок interface прежний, MTU роутера', async () => {
		await click('Взять 1300 из Keenetic');
		await waitFor(() => expect(h.refetch).toHaveBeenCalledOnce());
		expect(h.edit.mock.calls).toEqual([['t1', { interface: { ...t.interface, mtu: 1300 } }]]);
		expect(h.restore).not.toHaveBeenCalled();
	});

	it('«Вернуть» записи не правит', async () => {
		await click('Вернуть 1280');
		await waitFor(() => expect(h.refetch).toHaveBeenCalledOnce());
		expect(h.restore.mock.calls).toEqual([['t1']]);
		expect(h.edit).not.toHaveBeenCalled();
	});

	it('отказ — словами в плашке, действия остаются', async () => {
		h.edit.mockRejectedValue(new ApiError('bad_request', 'роутер занят', 400));
		await click('Взять 1300 из Keenetic');
		expect((await screen.findByRole('alert')).textContent).toBe('Не удалось изменить MTU: роутер занят');
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Вернуть 1280' }).disabled).toBe(false);
	});

	it('значение не для туннеля — причина словами, без запроса', async () => {
		cleanup();
		render(RouterMtu, { tunnel: t, mtu: 1600 });
		await click('Взять 1600 из Keenetic');
		expect((await screen.findByRole('alert')).textContent).toBe('Не удалось изменить MTU: здесь он может быть от 576 до 1500');
		expect(h.edit).not.toHaveBeenCalled();
	});
});
