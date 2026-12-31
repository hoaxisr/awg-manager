import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { CoreUpdate } from '$lib/api/coreUpdate';

const api = vi.hoisted(() => ({ getUpdate: vi.fn(), checkUpdate: vi.fn(), putUpdateSettings: vi.fn() }));
vi.mock('$lib/api/coreUpdate', () => api);

import { coreUpdate } from '$lib/stores/coreUpdate';
import CoreSection from './CoreSection.svelte';

const view = (patch: Partial<CoreUpdate> = {}): CoreUpdate => ({
	current: '3.0.0',
	channel: 'stable',
	checking: false,
	...patch,
});

async function show(data: CoreUpdate) {
	api.getUpdate.mockResolvedValue(data);
	coreUpdate.applyMutationResponse(data);
	render(CoreSection);
	return screen.findByRole('button', { name: 'Проверить ещё раз' });
}

beforeEach(() => {
	vi.resetAllMocks();
});

describe('CoreSection', () => {
	it('«Проверить ещё раз» шлёт запрос', async () => {
		await fireEvent.click(await show(view()));
		expect(api.checkUpdate).toHaveBeenCalledTimes(1);
	});

	it('пока проверяется, кнопка погашена', async () => {
		expect(await show(view({ checking: true }))).toHaveProperty('disabled', true);
	});

	it('выбор канала уходит ядру, и состояние перечитывается', async () => {
		await show(view());
		api.getUpdate.mockResolvedValue(view({ channel: 'beta' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Канал обновлений' }));
		await fireEvent.click(screen.getByRole('option', { name: 'Пробный' }));
		expect(api.putUpdateSettings).toHaveBeenCalledWith({ channel: 'beta' });
		await waitFor(() => expect(screen.getByRole('button', { name: 'Канал обновлений' }).textContent).toContain('Пробный'));
	});

	it('свой адрес: поле говорит об этом', async () => {
		await show(view({ channel: null }));
		expect(screen.getByText('Свой адрес репозитория')).toBeTruthy();
		expect(screen.getByText(/заменит адрес в/)).toBeTruthy();
	});
});
