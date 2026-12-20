import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { FircStatus } from '$lib/types/firc';

const { api, fircUiRoot, pageUrl } = vi.hoisted(() => ({
	pageUrl: { value: new URL('http://localhost/routing?tab=firc') },
	api: {
		fircControl: vi.fn(),
		singboxControl: vi.fn(),
		fircPackageOp: vi.fn(),
		fircSetWebUi: vi.fn(),
		routesMigrationGet: vi.fn(),
	},
	// Маркер на месте копии mt-c: виден в DOM и порядке узлов.
	fircUiRoot: vi.fn((anchor: Comment, _props?: { tab?: string }) => {
		const el = document.createElement('div');
		el.dataset.testid = 'firc-ui-root';
		anchor.before(el);
	}),
}));
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: { subscribe: (fn: (v: unknown) => void) => readable({ url: pageUrl.value }).subscribe(fn) } };
});
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: vi.fn(), error: vi.fn() } }));
// settings — для стора доступности подписок (меню тянется через импорты панели).
vi.mock('$lib/stores/singboxRouter', async () => {
	const { writable } = await import('svelte/store');
	return { singboxRouter: { reloadSettings: vi.fn(), settings: writable(null) } };
});
vi.mock('$lib/stores/firc', async () => {
	const { writable } = await import('svelte/store');
	return { fircStatus: writable(null), fircStatusError: writable(null), watchFircStatus: () => () => {}, refreshFircStatus: vi.fn().mockResolvedValue(undefined) };
});
vi.mock('$lib/firc-ui/FircUiRoot.svelte', () => ({ default: fircUiRoot }));

import FircRouterPanel from './FircRouterPanel.svelte';
import { fircStatus, fircStatusError, refreshFircStatus } from '$lib/stores/firc';
import { m } from '$lib/i18n';
import { invalidateResource } from '$lib/stores/storeRegistry';

const setStatus = (v: FircStatus | null) => (fircStatus as never as { set(v: unknown): void }).set(v);

const base = (over: Partial<FircStatus>): FircStatus => ({
	state: 'ready',
	version: '1.4.0',
	minVersion: '1.4.0',
	selected: false,
	running: false,
	webUi: { enabled: false },
	op: { busy: false, busyAction: '', progress: 0 },
	...over,
});

const v1Calls = () =>
	(globalThis.fetch as unknown as ReturnType<typeof vi.fn>).mock.calls.filter(([url]) => String(url).includes('/api/firc/v1'));

beforeEach(() => {
	vi.clearAllMocks();
	vi.stubGlobal('fetch', vi.fn(async () => new Response('{}')));
	for (const fn of Object.values(api)) fn.mockResolvedValue(undefined);
});
afterEach(() => {
	cleanup();
	pageUrl.value = new URL('http://localhost/routing?tab=firc');
	setStatus(null);
	(fircStatusError as never as { set(v: unknown): void }).set(null);
	vi.unstubAllGlobals();
});

describe('отчёт о переносе маршрутов NDMS', () => {
	it('ссылка есть только когда отчёт существует', async () => {
		setStatus(base({}));
		api.routesMigrationGet.mockResolvedValue({
			pending: false,
			fircBlocked: false,
			rules: [],
			report: { outcome: 'moved', at: '2026-12-15T10:00:00Z', rules: [] },
		});
		render(FircRouterPanel);
		expect(await screen.findByText(m.routes_migration_report_link())).toBeInTheDocument();
	});

	it('ссылка появляется после подсказки routesMigration', async () => {
		setStatus(base({}));
		api.routesMigrationGet.mockResolvedValue({ pending: true, fircBlocked: false, rules: [], report: null });
		render(FircRouterPanel);
		await screen.findByText(m.firc_router_title());
		expect(screen.queryByText(m.routes_migration_report_link())).toBeNull();
		api.routesMigrationGet.mockResolvedValue({
			pending: false,
			fircBlocked: false,
			rules: [],
			report: { outcome: 'moved', at: '2026-12-15T10:00:00Z', rules: [] },
		});
		invalidateResource('routesMigration');
		expect(await screen.findByText(m.routes_migration_report_link())).toBeInTheDocument();
	});

	it('без отчёта ссылки нет', async () => {
		setStatus(base({}));
		api.routesMigrationGet.mockResolvedValue({ pending: false, fircBlocked: false, rules: [], report: null });
		render(FircRouterPanel);
		await screen.findByText(m.firc_router_title());
		expect(screen.queryByText(m.routes_migration_report_link())).toBeNull();
	});
});

describe('вкладка AWGM Route по состоянию пакета', () => {
	it('до статуса — спиннер, копия mt-c не смонтирована', () => {
		const { container } = render(FircRouterPanel);
		expect(container.querySelector('.animate-spin')).not.toBeNull();
		expect(fircUiRoot).not.toHaveBeenCalled();
	});

	it('absent: кнопка установки, копия mt-c не смонтирована', async () => {
		setStatus(base({ state: 'absent', version: undefined }));
		render(FircRouterPanel);
		expect(screen.getByText(m.firc_pkg_absent_title())).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: m.firc_runtime_install() }));
		expect(api.fircPackageOp).toHaveBeenCalledWith('install');
		expect(fircUiRoot).not.toHaveBeenCalled();
	});

	// N5-1, вариант A: legacy по одним файлам — переезд по «Перенести настройки».
	it('не запрашивает редактор до запуска fircd', async () => {
		setStatus(base({ running: false }));
		render(FircRouterPanel);
		expect(screen.getByText(m.firc_editor_stopped())).toBeInTheDocument();
		expect(fircUiRoot).not.toHaveBeenCalled();
		expect(v1Calls()).toHaveLength(0);
		setStatus(base({ running: true }));
		expect(await screen.findByTestId('firc-ui-root')).toBeInTheDocument();
	});

	it('предлагает остановить sing-box перед переключением только после отказа SINGBOX_ACTIVE', async () => {
		setStatus(base({}));
		api.fircControl.mockRejectedValueOnce({ body: { code: 'SINGBOX_ACTIVE' } });
		render(FircRouterPanel);
		await fireEvent.click(screen.getByRole('button', { name: m.firc_router_start() }));
		const confirm = await screen.findByRole('button', { name: m.firc_switch_action() });
		expect(api.singboxControl).not.toHaveBeenCalled();
		await fireEvent.click(confirm);
		expect(api.singboxControl).toHaveBeenCalledWith('stop');
		expect(api.fircControl).toHaveBeenCalledTimes(2);
	});

	it('ready: копия mt-c смонтирована, переключатель веб-интерфейса в полосе', async () => {
		setStatus(base({ state: 'ready', selected: true, running: true }));
		render(FircRouterPanel);
		expect(screen.getByTestId('firc-ui-root')).toBeInTheDocument();
		expect(screen.getByText(m.firc_pkg_webui_off_hint())).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('checkbox', { name: m.firc_pkg_webui() }));
		expect(api.fircSetWebUi).toHaveBeenCalledWith(true);
	});

	it('unsupported: заметка с обеими версиями, без копии mt-c и запросов к /api/firc/v1', async () => {
		setStatus(base({ state: 'unsupported', version: '1.2.0', minVersion: '1.4.0', reason: 'старая версия', running: true }));
		render(FircRouterPanel);
		expect(screen.getByText(m.firc_pkg_unsupported({ version: '1.2.0', min: '1.4.0' }))).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: m.firc_runtime_upgrade() }));
		expect(api.fircPackageOp).toHaveBeenCalledWith('upgrade');
		expect(screen.getByRole('button', { name: m.firc_router_stop() })).toBeInTheDocument();
		expect(fircUiRoot).not.toHaveBeenCalled();
		expect(v1Calls()).toHaveLength(0);
	});

	it('конфликт: две кнопки, каждая зовёт своё действие', async () => {
		setStatus(base({ state: 'ready', running: true, conflict: true }));
		render(FircRouterPanel);
		await fireEvent.click(screen.getByRole('button', { name: m.firc_pkg_keep_firc() }));
		expect(api.fircControl).toHaveBeenLastCalledWith('keep-firc');
		await fireEvent.click(screen.getByRole('button', { name: m.firc_pkg_keep_singbox() }));
		expect(api.fircControl).toHaveBeenLastCalledWith('keep-singbox');
		// Только выбор из двух: ни «Запустить», ни переключателя веб-интерфейса.
		expect(screen.queryByRole('button', { name: m.firc_router_start() })).not.toBeInTheDocument();
		expect(screen.queryByRole('checkbox', { name: m.firc_pkg_webui() })).not.toBeInTheDocument();
	});

	it('статус не загрузился — текст ошибки и «Повторить» вместо вечного спиннера', async () => {
		(fircStatusError as never as { set(v: unknown): void }).set('сеть недоступна');
		const { container } = render(FircRouterPanel);
		expect(container.querySelector('.animate-spin')).toBeNull();
		expect(screen.getByText(m.firc_router_load_failed({ error: 'сеть недоступна' }))).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));
		expect(refreshFircStatus).toHaveBeenCalled();
	});

	it('каталог сервисов: только при выбранном и работающем демоне без конфликта', () => {
		const btn = () => screen.queryByRole('button', { name: m.firc_catalog_button() });
		const cases: [Partial<FircStatus>, boolean][] = [
			[{ selected: true, running: true }, true],
			[{ selected: true, running: false }, false],
			[{ selected: false, running: true }, false],
			[{ selected: true, running: true, conflict: true }, false],
			[{ state: 'unsupported', selected: true, running: true }, false],
		];
		for (const [over, shown] of cases) {
			setStatus(base(over));
			render(FircRouterPanel);
			expect(btn() !== null, JSON.stringify(over)).toBe(shown);
			cleanup();
		}
	});

	it('ready: демон работает мимо панели, AWGM Route не выбран — и «Стоп», и «Запустить»', async () => {
		setStatus(base({ state: 'ready', selected: false, running: true }));
		render(FircRouterPanel);
		await fireEvent.click(screen.getByRole('button', { name: m.firc_router_stop() }));
		expect(api.fircControl).toHaveBeenCalledWith('stop');
		await fireEvent.click(screen.getByRole('button', { name: m.firc_router_start() }));
		expect(api.fircControl).toHaveBeenCalledWith('start');
	});

});


describe('начальная подвкладка редактора firc', () => {
	it.each([
		['?tab=firc&firc=tunnels', 'tunnels'],
		['?tab=firc', 'groups'],
		['?tab=firc&firc=bogus', 'groups'],
	])('%s -> %s', (query, expected) => {
		pageUrl.value = new URL(`http://localhost/routing${query}`);
		setStatus(base({ running: true }));
		render(FircRouterPanel);
		expect(fircUiRoot.mock.calls[0][1]).toMatchObject({ tab: expected });
	});
});
