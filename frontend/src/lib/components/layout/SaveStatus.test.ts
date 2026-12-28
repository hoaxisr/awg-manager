import '$lib/test-utils/dom';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const api = vi.hoisted(() => ({ getRouterSave: vi.fn(), saveRouter: vi.fn() }));
vi.mock('$lib/api/events', async () => (await import('$lib/stores/fakeStream')).eventsMock);
vi.mock('$lib/api/routerSave', () => api);
const told = vi.hoisted(() => ({ error: vi.fn() }));
vi.mock('$lib/stores/notifications', () => ({ notifications: told }));

import { fakeStream } from '$lib/stores/fakeStream';
import { routerSave } from '$lib/stores/routerSave.svelte';
import SaveStatus from './SaveStatus.svelte';

const button = (name: string) => screen.findByRole('button', { name });
const emit = (state: string, error?: string) => fakeStream.emit('router.save', { state, error });

beforeEach(() => {
	vi.resetAllMocks();
	routerSave.data = null;
	api.getRouterSave.mockResolvedValue({ state: 'idle' });
	api.saveRouter.mockResolvedValue(undefined);
});
afterEach(cleanup);

describe('SaveStatus', () => {
	// Мутация: точка и у сохранённого.
	it('сохранено — пусто, идёт запись — точка', async () => {
		render(SaveStatus);
		await waitFor(() => expect(routerSave.data).toEqual({ state: 'idle' }));
		expect([screen.queryByRole('img'), screen.queryByRole('button')]).toEqual([null, null]);
		for (const state of ['pending', 'saving']) {
			emit(state);
			await screen.findByRole('img', { name: 'Настройки роутера сохраняются' });
		}
		emit('idle');
		await waitFor(() => expect(screen.queryByRole('img')).toBeNull());
	});

	it('отказ — причина и повтор одним запросом', async () => {
		api.getRouterSave.mockResolvedValue({ state: 'failed', error: 'нет места' });
		render(SaveStatus);
		await fireEvent.click(await button('Настройки роутера не сохранены'));
		screen.getByText('Причина: нет места');
		await fireEvent.click(await button('Сохранить ещё раз'));
		expect(api.saveRouter).toHaveBeenCalledOnce();
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		// Новый отказ сам окна не открывает.
		emit('pending');
		emit('failed', 'снова');
		await button('Настройки роутера не сохранены');
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('повтор не принят — сказано', async () => {
		api.getRouterSave.mockResolvedValue({ state: 'failed', error: 'x' });
		api.saveRouter.mockRejectedValue(new Error('y'));
		render(SaveStatus);
		await fireEvent.click(await button('Настройки роутера не сохранены'));
		await fireEvent.click(await button('Сохранить ещё раз'));
		await waitFor(() => expect(told.error).toHaveBeenCalledOnce());
	});
});
