import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { FircStatus } from '$lib/types/firc';
import type { RoutesMigrationState } from '$lib/types/routesmigrate';

const { api } = vi.hoisted(() => ({
	api: {
		routesMigrationRun: vi.fn(),
		routesMigrationDecline: vi.fn(),
		fircPackageOp: vi.fn(),
		fircControl: vi.fn(),
	},
}));
vi.mock('$lib/api/client', () => ({ api }));
vi.mock('$lib/stores/firc', async () => {
	const { writable } = await import('svelte/store');
	return { fircStatus: writable(null), watchFircStatus: () => () => {}, refreshFircStatus: vi.fn().mockResolvedValue(undefined) };
});

import RoutesMigrationModal from './RoutesMigrationModal.svelte';
import { fircStatus } from '$lib/stores/firc';
import { m } from '$lib/i18n';

const setStatus = (v: FircStatus | null) => (fircStatus as never as { set(v: unknown): void }).set(v);
const firc = (over: Partial<FircStatus>): FircStatus => ({
	state: 'ready',
	version: '1.4.0',
	minVersion: '1.4.0',
	selected: true,
	running: true,
	webUi: { enabled: false },
	op: { busy: false, busyAction: '', progress: 0 },
	...over,
});
const rule = { kind: 'dns' as const, name: 'youtube', groupName: 'yt', interfaces: ['Wireguard0'], moved: true };
const pending = (over: Partial<RoutesMigrationState> = {}): RoutesMigrationState => ({
	pending: true,
	fircBlocked: false,
	rules: [rule, { ...rule, name: 'bad', kind: 'static', moved: false, stricter: true }],
	report: null,
	...over,
});
const mount = (state: RoutesMigrationState) => render(RoutesMigrationModal, { open: true, data: state, onclose: vi.fn(), onchange: vi.fn() });

beforeEach(() => vi.clearAllMocks());
afterEach(() => {
	cleanup();
	setStatus(null);
});

describe('окно переноса маршрутов', () => {
	it('fircBlocked: нет «Перенести», «Понятно» зовёт decline', async () => {
		setStatus(firc({}));
		api.routesMigrationDecline.mockResolvedValue({ outcome: 'declined', at: '2026-12-15T10:00:00Z', rules: [] });
		mount(pending({ fircBlocked: true }));
		expect(screen.queryByText(m.routes_migration_btn_move())).toBeNull();
		await fireEvent.click(screen.getByText(m.routes_migration_btn_ok()));
		await waitFor(() => expect(api.routesMigrationDecline).toHaveBeenCalledTimes(1));
	});

	it('absent: кнопка установки зовёт fircPackageOp(install)', async () => {
		setStatus(firc({ state: 'absent', selected: false, running: false }));
		api.fircPackageOp.mockResolvedValue(undefined);
		mount(pending());
		await fireEvent.click(screen.getByText(m.routes_migration_btn_install()));
		await waitFor(() => expect(api.fircPackageOp).toHaveBeenCalledWith('install'));
		expect(api.routesMigrationRun).not.toHaveBeenCalled();
	});

	it('ready, но выключен: кнопка включения зовёт fircControl(start)', async () => {
		setStatus(firc({ selected: false, running: false }));
		api.fircControl.mockResolvedValue(firc({}));
		api.routesMigrationRun.mockResolvedValue({ outcome: 'moved', at: '2026-12-15T10:00:00Z', rules: [] });
		mount(pending());
		await fireEvent.click(screen.getByText(m.routes_migration_btn_start()));
		await waitFor(() => expect(api.fircControl).toHaveBeenCalledWith('start'));
	});

	it('ready+running: «Перенести» зовёт run и показывает причину непереехавшего правила', async () => {
		setStatus(firc({}));
		api.routesMigrationRun.mockResolvedValue({
			outcome: 'moved',
			at: '2026-12-15T10:00:00Z',
			rules: [rule, { ...rule, name: 'bad', moved: false, reason: 'интерфейс не найден' }],
		});
		const { component } = mount(pending());
		void component;
		expect(screen.getByText(m.routes_migration_stricter())).toBeInTheDocument();
		await fireEvent.click(screen.getByText(m.routes_migration_btn_move()));
		await waitFor(() => expect(api.routesMigrationRun).toHaveBeenCalledTimes(1));
		expect(await screen.findByText('интерфейс не найден')).toBeInTheDocument();
		expect(screen.queryByText(m.routes_migration_btn_move())).toBeNull();
	});
});
