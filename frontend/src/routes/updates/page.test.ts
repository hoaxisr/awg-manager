import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { both, catalog, entry, row } from '$lib/components/updates/fixtures.test-helper';

const api = vi.hoisted(() => ({ listModules: vi.fn(), getCatalog: vi.fn() }));
vi.mock('$lib/api/coreModules', async (real) => ({ ...(await real()), ...api }));
// Раздел «AWG Manager» свой и от каталога не зависит.
vi.mock('$lib/api/coreUpdate', () => ({ getUpdate: async () => ({ current: '3.0.0', channel: 'stable', via: null, checking: false }) }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://router:2222/updates') }) };
});
vi.mock('$app/navigation', () => ({ beforeNavigate: vi.fn(), goto: vi.fn() }));

import { handOver } from '$lib/components/updates/thirdPartyUpload.svelte';
import Page from './+page.svelte';

const terminal = { title: both('Терминал'), description: both('Командная строка') };

beforeEach(() => {
	vi.resetAllMocks();
	api.listModules.mockResolvedValue([row('terminal', terminal)]);
	api.getCatalog.mockResolvedValue(catalog({ modules: [entry('terminal', terminal)] }));
});

describe('страница «Обновления и компоненты»', () => {
	it('shows load error when the core does not answer, and retries', async () => {
		api.getCatalog.mockRejectedValueOnce(new Error('ядро не отвечает'));
		render(Page);
		expect((await screen.findByRole('alert')).textContent).toContain('ядро не отвечает');
		expect(screen.queryByRole('button', { name: 'Изменить набор компонентов' })).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Повторить' }));
		expect(await screen.findByRole('table')).toBeTruthy();
		expect(screen.queryByRole('alert')).toBeNull();
		expect(api.getCatalog).toHaveBeenCalledTimes(2);
	});

	it('renders components section after load', async () => {
		render(Page);
		expect(screen.queryByRole('table')).toBeNull();
		expect((await screen.findByRole('table')).textContent).toContain('Терминал');
	});

	it('раздел «AWG Manager» виден, когда каталог не загрузился', async () => {
		api.getCatalog.mockRejectedValue(new Error('ядро не отвечает'));
		render(Page);
		expect(await screen.findByRole('heading', { name: 'AWG Manager' })).toBeTruthy();
		expect(await screen.findByText('3.0.0')).toBeTruthy();
	});

	it('список не получен — кнопка «Проверить ещё раз» одна, «Повторить» нет', async () => {
		api.getCatalog.mockResolvedValue(catalog({ catalogError: { code: 'download_failed', message: 'нет связи' } }));
		render(Page);
		expect(await screen.findByText('Список компонентов ещё не получен')).toBeTruthy();
		expect(await screen.findAllByRole('button', { name: 'Проверить ещё раз' })).toHaveLength(1);
		expect(screen.queryByRole('button', { name: 'Повторить' })).toBeNull();
	});

	it('opens and closes the set window', async () => {
		render(Page);
		await fireEvent.click(await screen.findByRole('button', { name: 'Изменить набор компонентов' }));
		expect(await screen.findByRole('dialog', { name: 'Набор компонентов' })).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: 'Закрыть' }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	});

	it('opens the set window for a file picked on a component page', async () => {
		Element.prototype.scrollIntoView = vi.fn();
		handOver(new File([], 'x-foo.tar.zst'));
		render(Page);
		// Пустой файл ядру не уходит: окно показывает отказ.
		expect((await screen.findByRole('dialog', { name: 'Набор компонентов' })).textContent).toContain('файл пустой');
	});
});
