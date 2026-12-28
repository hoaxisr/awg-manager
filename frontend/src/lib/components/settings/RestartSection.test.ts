import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/core';
import { restarting } from '$lib/stores/link';

const api = vi.hoisted(() => ({ restartPanel: vi.fn() }));
vi.mock('$lib/api/system', () => api);
const told = vi.hoisted(() => ({ error: vi.fn() }));
vi.mock('$lib/stores/notifications', () => ({ notifications: told }));

import RestartSection from './RestartSection.svelte';

const link = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const action = () => link('Перезапустить AWG Manager');

async function confirm() {
	await fireEvent.click(action());
	screen.getByText('На время перезапуска остановятся компоненты, в том числе маршрутизация.');
	await fireEvent.click(link('Перезапустить'));
}

beforeEach(() => {
	vi.resetAllMocks();
	api.restartPanel.mockResolvedValue(undefined);
});
afterEach(() => {
	restarting.set(false);
	vi.useRealTimers();
});

describe('RestartSection', () => {
	// Мутации: состояние не выставлено; опрос по таймеру; состояние живёт в компоненте.
	it('один запрос и состояние до нового открытия потока', async () => {
		vi.useFakeTimers({ shouldAdvanceTime: true });
		const asked = vi.fn();
		vi.stubGlobal('fetch', asked);
		const { unmount } = render(RestartSection);
		await fireEvent.click(action());
		expect(api.restartPanel).not.toHaveBeenCalled();
		await fireEvent.click(link('Отмена'));
		await confirm();
		await waitFor(() => expect(link('Перезапускается…').disabled).toBe(true));
		expect(api.restartPanel).toHaveBeenCalledOnce();
		await vi.advanceTimersByTimeAsync(60_000);
		expect([api.restartPanel.mock.calls.length, asked.mock.calls.length]).toEqual([1, 0]);
		// Уход со страницы и возврат не возвращают действие.
		unmount();
		render(RestartSection);
		expect(link('Перезапускается…').disabled).toBe(true);
		restarting.set(false);
		await waitFor(() => expect(action().disabled).toBe(false));
		vi.unstubAllGlobals();
	});

	// Мутации: отказ не различается по `reason`; после отказа действие остаётся погашенным.
	it('отказ — понятный текст, действие доступно', async () => {
		api.restartPanel.mockRejectedValueOnce(
			new ApiError('conflict', 'ядро запущено без надзора', 409, { reason: 'unsupervised' }),
		);
		render(RestartSection);
		await confirm();
		await waitFor(() => expect(told.error).toHaveBeenCalledOnce());
		expect(told.error.mock.calls[0]).toEqual(['AWG Manager запущен вручную: перезапустить его из панели нельзя.']);
		expect(action().disabled).toBe(false);
	});

	// Мутация: после отказа действие остаётся погашенным.
	it('нет ответа — называет действие и причину', async () => {
		api.restartPanel.mockRejectedValueOnce(new TypeError('Failed to fetch'));
		render(RestartSection);
		await confirm();
		await waitFor(() => expect(told.error).toHaveBeenCalledOnce());
		expect(told.error.mock.calls[0][0]).toMatch(/^Не удалось перезапустить AWG Manager: /);
		expect(action().disabled).toBe(false);
	});
});
