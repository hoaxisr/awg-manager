import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { CoreUpdate } from '$lib/api/coreUpdate';
import type { Tunnel } from '$lib/api/tunnels';

const api = vi.hoisted(() => ({ getUpdate: vi.fn(), checkUpdate: vi.fn(), putUpdateSettings: vi.fn() }));
vi.mock('$lib/api/coreUpdate', () => api);
const tunnelApi = vi.hoisted(() => ({ list: vi.fn() }));
vi.mock('$lib/api/tunnels', () => tunnelApi);

import { coreUpdate } from '$lib/stores/coreUpdate';
import { invalidateResource } from '$lib/stores/storeRegistry';
import { tunnels } from '$lib/stores/tunnels';
import CoreSection from './CoreSection.svelte';

const view = (patch: Partial<CoreUpdate> = {}): CoreUpdate => ({
	current: '3.0.0',
	channel: 'stable',
	via: null,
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
	const list = [{ id: 't-aaaaaa', name: 'Home' }];
	tunnelApi.list.mockResolvedValue(list);
	tunnels.applyMutationResponse(list as Tunnel[]);
});

async function pick(field: string, option: string) {
	await fireEvent.click(screen.getByRole('button', { name: field }));
	await fireEvent.click(screen.getByRole('option', { name: option }));
}
const via = () => screen.getByRole('button', { name: 'Скачивать через' });

describe('CoreSection', () => {
	it('«Проверить ещё раз» шлёт запрос', async () => {
		await fireEvent.click(await show(view()));
		expect(api.checkUpdate).toHaveBeenCalledTimes(1);
	});

	it('пока проверяется, кнопка погашена', async () => {
		expect(await show(view({ checking: true }))).toHaveProperty('disabled', true);
	});

	it('выбор канала уходит ядру вместе с выбранным туннелем, и состояние перечитывается', async () => {
		await show(view({ via: 't-aaaaaa' }));
		api.getUpdate.mockResolvedValue(view({ channel: 'beta', via: 't-aaaaaa' }));
		await pick('Канал обновлений', 'Пробный');
		expect(api.putUpdateSettings).toHaveBeenCalledWith({ channel: 'beta', via: 't-aaaaaa' });
		await waitFor(() => expect(screen.getByRole('button', { name: 'Канал обновлений' }).textContent).toContain('Пробный'));
	});

	it('выбор туннеля уходит ядру с текущим каналом', async () => {
		await show(view({ channel: 'beta' }));
		await pick('Скачивать через', 'Home');
		expect(api.putUpdateSettings).toHaveBeenCalledWith({ channel: 'beta', via: 't-aaaaaa' });
	});

	it('«Напрямую» при своём адресе: туннель снят, адрес не трогаем', async () => {
		await show(view({ channel: null, via: 't-aaaaaa' }));
		await pick('Скачивать через', 'Напрямую');
		expect(api.putUpdateSettings).toHaveBeenCalledWith({ channel: null, via: null });
	});

	it('туннель не работает: вместо подсказки текст ядра', async () => {
		await show(view({ via: 't-aaaaaa', viaDown: 'туннель «Home» не работает' }));
		expect(screen.getByText('Туннель «Home» не работает')).toBeTruthy();
		expect(screen.queryByText(/Туннель поможет/)).toBeNull();
	});

	it('удалённый туннель выбран и назван удалённым', async () => {
		await show(view({ via: 't-zzzzzz' }));
		expect(via().textContent).toContain('Удалённый туннель');
	});

	it('перемена у туннелей перечитывает обновление: `viaDown` меняется без перезагрузки', async () => {
		await show(view({ via: 't-aaaaaa' }));
		api.getUpdate.mockResolvedValue(view({ via: 't-aaaaaa', viaDown: 'туннель «Home» не работает' }));
		invalidateResource('tunnels');
		expect(await screen.findByText('Туннель «Home» не работает')).toBeTruthy();
	});

	it('свой адрес: поле говорит об этом', async () => {
		await show(view({ channel: null }));
		expect(screen.getByText('Свой адрес репозитория')).toBeTruthy();
		expect(screen.getByText(/заменит адрес в/)).toBeTruthy();
	});
});
