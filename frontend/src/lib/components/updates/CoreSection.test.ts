import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '$lib/api/core';
import type { CoreResult, CoreUpdate } from '$lib/api/coreUpdate';
import type { Tunnel } from '$lib/api/tunnels';

const api = vi.hoisted(() => ({ getUpdate: vi.fn(), checkUpdate: vi.fn(), putUpdateSettings: vi.fn(), installUpdate: vi.fn() }));
vi.mock('$lib/api/coreUpdate', () => api);
const tunnelApi = vi.hoisted(() => ({ list: vi.fn() }));
vi.mock('$lib/api/tunnels', () => tunnelApi);
const streams = vi.hoisted(() => new Map<string, (data: unknown) => void>());
vi.mock('$lib/api/events', () => ({
	onStream: (name: string, fn: (data: unknown) => void) => {
		streams.set(name, fn);
		return () => streams.delete(name);
	},
}));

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

async function open(data: CoreUpdate, props: { operation?: 'install' | 'core'; unlisted?: boolean } = {}) {
	api.getUpdate.mockResolvedValue(data);
	coreUpdate.applyMutationResponse(data);
	const view = render(CoreSection, { props });
	await screen.findByText(data.current);
	return view;
}
async function show(data: CoreUpdate) {
	await open(data);
	return screen.findByRole('button', { name: 'Проверить ещё раз' });
}
const latest = { version: '3.0.1', size: 10276044 };
const updateButton = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Обновить до 3.0.1' });
const settled = () => new Promise((r) => setTimeout(r));
const failure = (patch: Partial<CoreResult> = {}): CoreResult => ({
	version: '3.0.1',
	ok: false,
	at: 1,
	stage: 'download',
	code: 'download_failed',
	message: 'repo: таймаут',
	...patch,
});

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

	it('«Обновить» шлёт версию из `latest`, а пока ядро отвечает, кнопка занята', async () => {
		let answer = () => {};
		api.installUpdate.mockReturnValue(new Promise<void>((resolve) => (answer = resolve)));
		await open(view({ latest }));
		await fireEvent.click(updateButton());
		expect(api.installUpdate).toHaveBeenCalledExactlyOnceWith('3.0.1');
		expect(updateButton().disabled).toBe(true);
		api.getUpdate.mockResolvedValue(view({ operation: { version: '3.0.1', step: 'download', done: 0, total: 0 } }));
		answer();
		expect(await screen.findByText('Скачивается 3.0.1')).toBeTruthy();
		expect(screen.queryByRole('button', { name: /Обновить|Проверить/ })).toBeNull();
	});

	it('`stale` перечитывает и показывает новую версию без отказа', async () => {
		await open(view({ latest }));
		api.installUpdate.mockRejectedValue(new ApiError('stale', 'другая версия', 409, { latest: '3.0.2' }));
		api.getUpdate.mockResolvedValue(view({ latest: { version: '3.0.2', size: 1 }, checkedAt: 1 }));
		await fireEvent.click(updateButton());
		expect(await screen.findByRole('button', { name: 'Обновить до 3.0.2' })).toBeTruthy();
		expect(screen.queryByRole('alert')).toBeNull();
		expect(screen.queryByText('Не установлено')).toBeNull();
	});

	it('`stale` без новой версии: «Обновлений нет», кнопки обновления нет', async () => {
		await open(view({ latest, lastResult: failure() }));
		api.installUpdate.mockRejectedValue(new ApiError('stale', 'другая версия', 409, { latest: null }));
		api.getUpdate.mockResolvedValue(view({ checkedAt: 1, lastResult: failure() }));
		await fireEvent.click(screen.getByRole('button', { name: 'Повторить' }));
		expect(await screen.findByText('Обновлений нет')).toBeTruthy();
		expect(screen.queryByText('Не установлено')).toBeNull();
		await waitFor(() => expect(screen.queryByRole('button', { name: /Повторить|Обновить до/ })).toBeNull());
	});

	it('отказ по месту до загрузки: числа, кнопка «Повторить» не занята', async () => {
		await open(view({ latest }));
		api.installUpdate.mockRejectedValue(new ApiError('no_space', 'мало', 409, { need: 25165824, have: 11534336 }));
		await fireEvent.click(updateButton());
		expect(await screen.findByText(/Нужно 24 МБ, свободно 11 МБ\. Осталась прежняя версия/)).toBeTruthy();
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Повторить' }).disabled).toBe(false);
		await fireEvent.click(screen.getByRole('button', { name: 'Повторить' }));
		expect(api.installUpdate).toHaveBeenLastCalledWith('3.0.1');
	});

	it('`conflict` говорит о компонентах, а не «не установлено»; конец их операции снимает', async () => {
		const shown = await open(view({ latest }));
		api.installUpdate.mockRejectedValue(new ApiError('conflict', 'занято', 409));
		await fireEvent.click(updateButton());
		expect(await screen.findByText('Идёт операция с компонентами')).toBeTruthy();
		expect(screen.queryByText('Не установлено')).toBeNull();
		await shown.rerender({ operation: 'install' });
		await shown.rerender({ operation: undefined });
		expect(screen.queryByText('Идёт операция с компонентами')).toBeNull();
	});

	it('обрыв связи на нажатии не оставляет кнопку занятой', async () => {
		await open(view({ latest }));
		api.installUpdate.mockRejectedValue(new TypeError('Failed to fetch'));
		await fireEvent.click(updateButton());
		await settled();
		expect(screen.getByRole('alert').textContent).toContain('Не выполнено');
		expect(updateButton().disabled).toBe(false);
	});

	it('операция с компонентами гасит кнопку и говорит почему; своя `core` — молча', async () => {
		const shown = await open(view({ latest }), { operation: 'install' });
		expect(updateButton().disabled).toBe(true);
		expect(screen.getByText('Идёт операция с компонентами')).toBeTruthy();
		await shown.rerender({ operation: 'core' });
		expect(updateButton().disabled).toBe(true);
		expect(screen.queryByText('Идёт операция с компонентами')).toBeNull();
	});

	it('вкладка, открытая посреди обновления, показывает ход из `GET`; поток двигает полосу', async () => {
		const operation = { version: '3.0.1', step: 'download' as const, done: 2 * 1048576, total: 8 * 1048576 };
		const { container } = await open(view({ latest, operation }));
		const bar = () => container.querySelector<HTMLElement>('.meter i')?.style.width;
		expect(screen.getByText('Скачивается 3.0.1 · 2 из 8 МБ')).toBeTruthy();
		expect(bar()).toBe('25%');
		expect(screen.queryByRole('button', { name: /Обновить|Проверить/ })).toBeNull();
		streams.get('update:progress')!({ ...operation, done: 6 * 1048576 });
		await settled();
		expect(screen.getByText('Скачивается 3.0.1 · 6 из 8 МБ')).toBeTruthy();
		expect(bar()).toBe('75%');
		streams.get('update:progress')!({ version: '3.0.1', step: 'install', done: 0, total: 0 });
		await settled();
		expect(screen.getByText('Устанавливается 3.0.1. Панель перезапустится сама.')).toBeTruthy();
		expect(bar()).toBeUndefined();
	});

	it('пока идёт установка, отказ перечитать не заслоняет ход', async () => {
		await open(view({ operation: { version: '3.0.1', step: 'install', done: 0, total: 0 } }));
		api.getUpdate.mockRejectedValue(new TypeError('Failed to fetch'));
		await coreUpdate.refetch();
		await settled();
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('итог с отказом: значок, версия, причина и «Повторить»; длинные строки — под раскрытием', async () => {
		const errors = ['opkg_install_pkg: ' + 'x'.repeat(400)];
		await open(view({ latest, lastResult: failure({ stage: 'install', code: 'internal', opkgCode: 255, errors }) }));
		expect(screen.getByText('Не установлено')).toBeTruthy();
		expect(screen.getByRole('alert').querySelector('details')!.textContent).toContain(errors[0]);
		expect(screen.getByRole('alert').querySelector('details')!.textContent).toContain('opkg: код 255');
		expect(screen.getByRole('button', { name: 'Повторить' })).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Проверить ещё раз' })).toBeNull();
	});

	it('список компонентов не получен — проверить ещё раз можно и после отказа', async () => {
		await open(view({ latest, lastResult: failure() }), { unlisted: true });
		await fireEvent.click(screen.getByRole('button', { name: 'Проверить ещё раз' }));
		expect(api.checkUpdate).toHaveBeenCalledOnce();
		expect(screen.getByRole('button', { name: 'Повторить' })).toBeTruthy();
	});

	it('итог о другой версии не показывается: предлагается новая', async () => {
		await open(view({ latest, lastResult: failure({ version: '3.0.0+r1' }) }));
		expect(screen.queryByText('Не установлено')).toBeNull();
		expect(updateButton()).toBeTruthy();
	});

	it('удачный итог не показывается', async () => {
		await open(view({ latest, lastResult: { version: '3.0.0', ok: true, at: 1, stage: 'install' } }));
		expect(screen.queryByRole('alert')).toBeNull();
		expect(updateButton()).toBeTruthy();
	});

	it('прерванная установка при `latest`: чинит кнопка, команды нет', async () => {
		await open(view({ latest, incomplete: true }));
		expect(screen.getByText('Установка прервана')).toBeTruthy();
		expect(updateButton()).toBeTruthy();
		expect(screen.queryByText(/force-reinstall/)).toBeNull();
	});

	it('прерванная установка без `latest`: команда и предупреждение', async () => {
		await open(view({ checkedAt: 1, incomplete: true }));
		expect(screen.getByText('opkg install --force-reinstall awgm')).toBeTruthy();
		expect(screen.getByText(/настройки сохранятся/)).toBeTruthy();
	});
});
