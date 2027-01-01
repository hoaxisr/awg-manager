import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { BackupPreview, BackupView } from './api';
import { ApiError } from '$lib/api/core';
import type { CatalogView, ModuleRow } from '$lib/api/coreModules';
import { both, catalog, row, single } from '$lib/components/updates/fixtures.test-helper';
import { modules } from '$lib/stores/modules';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';

const h = vi.hoisted(() => ({ core: vi.fn(), catalog: vi.fn(), download: vi.fn() }));
vi.mock('$lib/utils/download', () => ({ downloadText: h.download }));
vi.mock('$lib/stores/moduleCatalog', async () => {
	const { writable } = await import('svelte/store');
	const state = writable<{ data: CatalogView | null }>({ data: null });
	h.catalog.mockImplementation((data: CatalogView | null) => state.set({ data }));
	return { catalog: state };
});

import Backup from './Backup.svelte';
import { BackupState } from './backupState.svelte';

const preview = (over: Partial<BackupPreview> = {}): BackupPreview => ({
	exportedAt: 1798321200,
	coreVersion: '3.0.0',
	tunnels: 5,
	deletes: [],
	restarts: [],
	modules: [],
	...over,
});

let view: BackupView;
let check: BackupPreview;
let archive: string;
let rows: ModuleRow[];
const posts = () => h.core.mock.calls.filter(([, init]) => init?.method === 'POST').map(([path]) => path as string);
const settled = () => new Promise((r) => setTimeout(r));
const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const file = (size = 3) => new File(['x'.repeat(size)], 'a.json');

async function show() {
	const state = new BackupState();
	const stop = state.start();
	render(Backup, { props: { state } });
	await settled();
	return { state, stop };
}
async function pick(f = file()) {
	await fireEvent.change(screen.getByTestId('backup-file'), { target: { files: [f] } });
	await settled();
}

/** `h.core` отвечает значением или `ApiError`; транспорт — настоящий. */
async function wire(path: string, init: RequestInit = {}): Promise<Response> {
	try {
		const body: unknown = await h.core(path, init);
		if (body === undefined) return new Response(null, { status: 204 });
		return new Response(typeof body === 'string' ? body : JSON.stringify(body));
	} catch (e) {
		const { code, message, status, details } = e as ApiError;
		return new Response(JSON.stringify({ code, message, details }), { status });
	}
}

beforeEach(() => {
	vi.stubGlobal('fetch', wire);
	view = { operation: null, last: null };
	check = preview();
	archive = '{}';
	rows = [];
	h.catalog(catalog());
	h.core.mockImplementation(async (path: string) => {
		if (path === '/api/m/backup/state') return view;
		if (path === '/api/m/backup/check') return check;
		if (path === '/api/m/backup/export') return archive;
		if (path === '/api/modules') return rows;
	});
});
afterEach(() => {
	h.core.mockReset();
	h.download.mockReset();
});

describe('восстановление', () => {
	it('выбор файла только проверяет его', async () => {
		await show();
		await pick();
		expect(posts()).toEqual(['/api/m/backup/check']);
		expect(screen.getByRole('dialog')).toBeTruthy();
		expect(screen.queryByText(/Будут удалены/)).toBeNull();
	});

	it('«Восстановить» несёт показанный список удаляемых', async () => {
		check = preview({ deletes: [{ id: 'b', name: 'WARP HEL' }, { id: 'a', name: 'Финляндия' }], restarts: [{ id: 'c', name: 'Дом' }] });
		await show();
		await pick();
		expect(screen.getByText('Будут удалены 2 туннеля, которых нет в копии:')).toBeTruthy();
		expect(screen.getByRole('dialog').textContent).toContain('WARP HEL, Финляндия.');
		check = preview();
		await fireEvent.click(button('Восстановить'));
		await settled();
		expect(posts().at(-1)).toBe('/api/m/backup/restore?deletes=a,b');
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('список изменился: окно с новым списком, повтора без нажатия нет', async () => {
		await show();
		await pick();
		h.core.mockRejectedValueOnce(new ApiError('conflict', 'изменился', 409, { deletes: [{ id: 'z', name: 'Новый' }] }));
		await fireEvent.click(button('Восстановить'));
		await settled();
		expect(posts()).toEqual(['/api/m/backup/check', '/api/m/backup/restore']);
		expect(screen.getByRole('dialog').textContent).toContain('Новый.');
		expect(screen.getByRole('alert').textContent).toContain('изменился');
		await fireEvent.click(button('Восстановить'));
		await settled();
		expect(posts().at(-1)).toBe('/api/m/backup/restore?deletes=z');
	});

	it('другой отказ остаётся в окне', async () => {
		await show();
		await pick();
		h.core.mockRejectedValueOnce(new ApiError('conflict', 'идёт другая операция', 409));
		await fireEvent.click(button('Восстановить'));
		await settled();
		expect(screen.getByRole('dialog').textContent).toContain('идёт другая операция');
	});

	it('пропускаемый компонент назван с причиной', async () => {
		const skip = { name: 'x-tg', title: both('Telegram-прокси'), verdict: 'skip' as const, reason: { code: 'not_installed', message: '' } };
		check = preview({ modules: [{ name: 'shoes', title: both('Маршрутизация'), verdict: 'restore' }, skip] });
		await show();
		await pick();
		const text = screen.getByRole('dialog').textContent!;
		expect(text).toContain('Telegram-прокси: компонент не установлен');
		expect(text).toContain('Маршрутизация');
	});

	it('отказ проверки — под областью, файл больше 4 МБ не отправляется', async () => {
		await show();
		h.core.mockRejectedValueOnce(new ApiError('invalid_body', 'строка 1: незнакомое поле', 400));
		await pick();
		expect(screen.getByRole('alert').textContent).toContain('строка 1: незнакомое поле');
		expect(screen.queryByRole('dialog')).toBeNull();
		const sent = posts().length;
		await pick(file(4 * 1024 * 1024 + 1));
		expect(screen.getByRole('alert').textContent).toContain('файл больше 4 МБ');
		expect(posts()).toHaveLength(sent);
	});
});

describe('выгрузка', () => {
	// Мутации: не смотреть на `backupStops`; не смотреть на состояние → красный.
	it('назван компонент, который на это время остановится', async () => {
		const at = (name: string, over: Partial<ModuleRow>) => row(name, { title: both(name.toUpperCase()), state: 'running', ...over });
		rows = [at('firc', { backupStops: true }), at('off', { backupStops: true, state: 'stopped' }), at('plain', {})];
		await show();
		await modules.refetch();
		expect(await screen.findByText(/прервётся работа: FIRC\.$/)).toBeTruthy();
	});

	it('полная копия сохраняется сразу', async () => {
		await show();
		await fireEvent.click(button('Сохранить на компьютер'));
		await settled();
		expect(h.download).toHaveBeenCalledWith(expect.stringMatching(/^awgm-backup-\d{4}-\d\d-\d\d\.json$/), '{}', 'application/json');
	});

	it('неполная — только после «Сохранить» в окне', async () => {
		archive = JSON.stringify({
			skipped: [{ module: 'mcp', reason: { code: 'not_ready', message: 'манифест не читается' } }],
			modules: { firc: { title: both('FIRC'), filesSkipped: { code: 'lock_busy', message: 'занят' } }, shoes: { title: both('Shoes') } },
		});
		await show();
		await fireEvent.click(button('Сохранить на компьютер'));
		await settled();
		expect(h.download).not.toHaveBeenCalled();
		const text = screen.getByRole('dialog').textContent!;
		for (const part of ['mcp', 'компонент не готов', 'FIRC', 'файлы настроек: настройки заняты']) expect(text).toContain(part);
		expect(text).not.toContain('Shoes');
		await fireEvent.click(button('Сохранить'));
		expect(h.download).toHaveBeenCalledOnce();
	});
});

describe('занятость и итог', () => {
	it('чужая операция гасит оба действия', async () => {
		h.catalog(catalog({ operation: single('firc', 'install') }));
		await show();
		expect(button('Сохранить на компьютер').disabled).toBe(true);
		expect(button('выберите его').disabled).toBe(true);
	});

	it('без восстановлений блока нет; по инвалидации появляется итог', async () => {
		const { stop } = await show();
		expect(screen.queryByText('Последнее восстановление')).toBeNull();
		view = {
			operation: null,
			last: {
				finishedAt: 1798463400,
				exportedAt: 1798321200,
				parts: [
					{ id: 'core', state: 'restored' },
					{ id: 'x-tg', title: both('Telegram-прокси'), state: 'skipped', reason: { code: 'not_installed', message: '' } },
				],
			},
		};
		invalidateResource('backup.state', 'finished');
		await new Promise((r) => setTimeout(r, LISTENER_COALESCE_MS + 20));
		const text = document.body.textContent!;
		for (const part of ['Туннели и панель', 'Восстановлено', 'Telegram-прокси', 'Пропущено', 'компонент не установлен', 'декабря']) expect(text).toContain(part);
		stop();
	});

	// Мутация: нет `unknown` в плашках → красный.
	it('прерванная связь: «Неизвестно» и фраза, без слов модуля', async () => {
		const why = { code: 'connection_lost', message: 'слова модуля' };
		view = { operation: null, last: { finishedAt: 1798463400, exportedAt: 1798321200, parts: [{ id: 'core', state: 'unknown', reason: why }] } };
		await show();
		const text = document.body.textContent!;
		for (const part of ['Неизвестно', 'связь с AWG Manager прервалась. Повторите восстановление']) expect(text).toContain(part);
		expect(text).not.toContain('слова модуля');
	});

	it('ход восстановления', async () => {
		view = { operation: { kind: 'restore', parts: [{ id: 'core', state: 'running' }] }, last: null };
		await show();
		expect(screen.getByText('Идёт восстановление')).toBeTruthy();
		expect(screen.getByText('Идёт')).toBeTruthy();
		expect(button('Сохранить на компьютер').disabled).toBe(true);
	});
});
