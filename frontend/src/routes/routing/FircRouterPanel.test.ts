import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { FircMigrationStatus, FircStatus } from '$lib/types/firc';

const { api, fircUiRoot } = vi.hoisted(() => ({
	api: {
		fircControl: vi.fn(),
		fircPackageOp: vi.fn(),
		fircSetWebUi: vi.fn(),
		fircMigrationAction: vi.fn(),
	},
	// Маркер на месте копии mt-c: виден в DOM и порядке узлов.
	fircUiRoot: vi.fn((anchor: Comment) => {
		const el = document.createElement('div');
		el.dataset.testid = 'firc-ui-root';
		anchor.before(el);
	}),
}));
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: vi.fn(), error: vi.fn() } }));
vi.mock('$lib/stores/singboxRouter', () => ({ singboxRouter: { reloadSettings: vi.fn() } }));
vi.mock('$lib/stores/firc', async () => {
	const { writable } = await import('svelte/store');
	return { fircStatus: writable(null), fircStatusError: writable(null), watchFircStatus: () => () => {}, refreshFircStatus: vi.fn().mockResolvedValue(undefined) };
});
vi.mock('$lib/firc-ui/FircUiRoot.svelte', () => ({ default: fircUiRoot }));

import FircRouterPanel from './FircRouterPanel.svelte';
import { fircStatus, fircStatusError, refreshFircStatus } from '$lib/stores/firc';
import { m } from '$lib/i18n';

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

const migration = (over: Partial<FircMigrationStatus>): FircMigrationStatus => ({
	phase: 'plan',
	running: false,
	attempts: 0,
	copyDeleted: false,
	dismissed: false,
	copiesDir: '/opt/etc/awg-manager/firc-migration',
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
	setStatus(null);
	(fircStatusError as never as { set(v: unknown): void }).set(null);
	vi.unstubAllGlobals();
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

	it('legacy: карточка переезда и стоп прежнего рантайма, копия mt-c не смонтирована', async () => {
		setStatus(base({ state: 'legacy', version: undefined, selected: true, running: true, migration: migration({ phase: 'fetch', error: 'нет сети' }) }));
		render(FircRouterPanel);
		expect(screen.getByText(m.firc_mig_title())).toBeInTheDocument();
		expect(screen.getByRole('button', { name: m.firc_router_restart() })).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: m.firc_router_stop() }));
		expect(api.fircControl).toHaveBeenCalledWith('stop');
		expect(screen.queryByRole('checkbox', { name: m.firc_pkg_webui() })).not.toBeInTheDocument();
		expect(fircUiRoot).not.toHaveBeenCalled();
	});

	it('legacy по файлам прежнего рантайма без пакета: карточка переезда, установки в обход нет', () => {
		setStatus(base({ state: 'legacy', version: undefined, reason: 'файлы прежнего рантайма без пакета', migration: migration({ phase: 'plan' }) }));
		render(FircRouterPanel);
		expect(screen.getByText(m.firc_mig_title())).toBeInTheDocument();
		expect(screen.queryByRole('button', { name: m.firc_runtime_install() })).not.toBeInTheDocument();
		expect(fircUiRoot).not.toHaveBeenCalled();
	});

	it('legacy без прежнего рантайма: ни «Запустить», ни «Перезапустить»', () => {
		for (const selected of [false, true]) {
			cleanup();
			setStatus(base({ state: 'legacy', version: undefined, noRuntime: true, selected, migration: migration({ phase: 'fetch', error: 'нет сети' }) }));
			render(FircRouterPanel);
			expect(screen.queryByRole('button', { name: m.firc_router_start() })).not.toBeInTheDocument();
			expect(screen.queryByRole('button', { name: m.firc_router_restart() })).not.toBeInTheDocument();
		}
	});

	// N5-1, вариант A: legacy по одним файлам — переезд по «Перенести настройки».
	it('legacy по файлам ждёт «Перенести настройки»', async () => {
		setStatus(base({ state: 'legacy', version: undefined, noRuntime: true, migration: migration({ phase: 'plan', awaitingStart: true }) }));
		render(FircRouterPanel);
		await fireEvent.click(screen.getByRole('button', { name: m.firc_mig_start() }));
		expect(api.fircMigrationAction).toHaveBeenCalledWith('start', undefined);
	});

	it('legacy после «Стоп»: «Запустить» поднимает прежний демон', async () => {
		setStatus(base({ state: 'legacy', version: undefined, selected: false, running: false, migration: migration({ phase: 'fetch', error: 'нет сети' }) }));
		render(FircRouterPanel);
		await fireEvent.click(screen.getByRole('button', { name: m.firc_router_start() }));
		expect(api.fircControl).toHaveBeenCalledWith('start');
	});

	it('незаконченный переезд после cutover (пакета ещё нет) — карточка переезда, не установка', () => {
		setStatus(base({ state: 'absent', version: undefined, migration: migration({ phase: 'install', error: 'opkg' }) }));
		render(FircRouterPanel);
		expect(screen.getByText(m.firc_mig_failed_step({ step: m.firc_mig_step_install() }))).toBeInTheDocument();
		expect(screen.queryByText(m.firc_pkg_absent_title())).not.toBeInTheDocument();
		expect(fircUiRoot).not.toHaveBeenCalled();
	});

	it('ready с журналом фазы до cutover (firc поставлен руками) — не переезд', async () => {
		setStatus(base({ state: 'ready', migration: migration({ phase: 'fetch', error: 'нет сети' }) }));
		render(FircRouterPanel);
		expect(screen.getByTestId('firc-ui-root')).toBeInTheDocument();
		expect(screen.queryByText(m.firc_mig_title())).not.toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: m.firc_router_start() }));
		expect(api.fircControl).toHaveBeenCalledWith('start');
	});

	it('ready: копия mt-c смонтирована, переключатель веб-интерфейса в полосе', async () => {
		setStatus(base({ state: 'ready', selected: true, running: true }));
		render(FircRouterPanel);
		expect(screen.getByTestId('firc-ui-root')).toBeInTheDocument();
		expect(screen.getByText(m.firc_pkg_webui_off_hint())).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('checkbox', { name: m.firc_pkg_webui() }));
		expect(api.fircSetWebUi).toHaveBeenCalledWith(true);
	});

	it('ready с незакрытым отчётом переезда — отчёт над копией mt-c', () => {
		setStatus(base({ state: 'ready', migration: migration({ phase: 'done', stamp: 's', copyPath: '/c/s' }) }));
		render(FircRouterPanel);
		const report = screen.getByText(m.firc_mig_done_title());
		const root = screen.getByTestId('firc-ui-root');
		expect(report.compareDocumentPosition(root) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
	});

	it('ready с закрытым отчётом — отчёта нет', () => {
		setStatus(base({ state: 'ready', migration: migration({ phase: 'done', dismissed: true }) }));
		render(FircRouterPanel);
		expect(screen.queryByText(m.firc_mig_done_title())).not.toBeInTheDocument();
		expect(screen.getByTestId('firc-ui-root')).toBeInTheDocument();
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

	it('ready: демон работает мимо панели, AWGM Route не выбран — и «Стоп», и «Запустить»', async () => {
		setStatus(base({ state: 'ready', selected: false, running: true }));
		render(FircRouterPanel);
		await fireEvent.click(screen.getByRole('button', { name: m.firc_router_stop() }));
		expect(api.fircControl).toHaveBeenCalledWith('stop');
		await fireEvent.click(screen.getByRole('button', { name: m.firc_router_start() }));
		expect(api.fircControl).toHaveBeenCalledWith('start');
	});

	it('незаконченный переезд в ready: без «Запустить» и переключателя веб-интерфейса', () => {
		setStatus(base({ state: 'ready', migration: migration({ phase: 'verify', error: 'групп 3, ожидалось 4' }) }));
		render(FircRouterPanel);
		expect(screen.queryByRole('button', { name: m.firc_router_start() })).not.toBeInTheDocument();
		expect(screen.queryByRole('checkbox', { name: m.firc_pkg_webui() })).not.toBeInTheDocument();
		expect(screen.getByRole('button', { name: m.firc_mig_retry() })).toBeInTheDocument();
		expect(fircUiRoot).not.toHaveBeenCalled();
	});
});

