import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { FircStatus } from '$lib/types/firc';

const { op, check } = vi.hoisted(() => ({ op: vi.fn(), check: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api: { fircPackageOp: op, fircCheckUpdate: check } }));
vi.mock('$lib/stores/firc', async () => {
	const { writable } = await import('svelte/store');
	return { fircStatus: writable(null), watchFircStatus: () => () => {} };
});

import { fircStatus } from '$lib/stores/firc';
import FircIntegrationSection from './FircIntegrationSection.svelte';
import { m } from '$lib/i18n';

const setStatus = (v: FircStatus | null) => (fircStatus as never as { set(v: unknown): void }).set(v);
const st = (over: Partial<FircStatus>): FircStatus => ({
	state: 'ready',
	version: '1.4.0',
	minVersion: '1.4.0',
	selected: false,
	running: false,
	webUi: { enabled: false },
	op: { busy: false, busyAction: '', progress: 0 },
	...over,
});

beforeEach(() => {
	vi.resetAllMocks();
	op.mockResolvedValue(undefined);
});
afterEach(() => {
	cleanup();
	setStatus(null);
});

describe('карточка пакета firc в «Компонентах»', () => {
	it('до статуса — кнопок нет', () => {
		render(FircIntegrationSection);
		expect(screen.queryAllByRole('button')).toHaveLength(0);
	});

	it('absent: установка', async () => {
		setStatus(st({ state: 'absent', version: undefined }));
		render(FircIntegrationSection);
		await fireEvent.click(screen.getByRole('button', { name: m.firc_runtime_install() }));
		expect(op).toHaveBeenCalledWith('install');
	});

	it('ready: обновление с подтверждением, удаление запрещено при включённом AWGM Route', async () => {
		setStatus(st({ selected: true, running: true }));
		render(FircIntegrationSection);
		expect(screen.getByText('1.4.0')).toBeInTheDocument();
		expect(screen.getByRole('button', { name: m.firc_runtime_remove() })).toBeDisabled();
		await fireEvent.click(screen.getByRole('button', { name: m.firc_runtime_upgrade() }));
		expect(op).not.toHaveBeenCalled();
		const confirm = screen.getAllByRole('button', { name: m.firc_runtime_upgrade() }).at(-1)!;
		await fireEvent.click(confirm);
		await waitFor(() => expect(op).toHaveBeenCalledWith('upgrade'));
	});

	it('ready и выключен: удаление с подтверждением', async () => {
		setStatus(st({}));
		render(FircIntegrationSection);
		await fireEvent.click(screen.getByRole('button', { name: m.firc_runtime_remove() }));
		expect(screen.getByText(m.firc_runtime_config_preserved())).toBeInTheDocument();
		await fireEvent.click(screen.getAllByRole('button', { name: m.firc_runtime_remove() }).at(-1)!);
		await waitFor(() => expect(op).toHaveBeenCalledWith('uninstall'));
	});

	it('legacy: пояснение про переезд, без операций пакета', () => {
		setStatus(st({ state: 'legacy', version: undefined }));
		render(FircIntegrationSection);
		expect(screen.getByText(m.firc_pkg_legacy_settings_note())).toBeInTheDocument();
		expect(screen.queryAllByRole('button')).toHaveLength(0);
	});

	it('идёт операция: ход и ошибка прошлой — из статуса, кнопки заблокированы', () => {
		setStatus(st({ op: { busy: true, busyAction: 'upgrade', progress: 0.5, error: 'opkg: сбой' } }));
		render(FircIntegrationSection);
		expect(screen.getByText(m.firc_runtime_upgrading())).toBeInTheDocument();
		expect(screen.getByRole('alert')).toHaveTextContent('opkg: сбой');
		for (const b of screen.getAllByRole('button')) expect(b).toBeDisabled();
	});

	it('отказ с кодом — текстом из словаря', () => {
		setStatus(st({ op: { busy: false, busyAction: '', progress: 0, error: 'сырой текст', errorCode: 'UPDATE_NO_CHECKSUM' } }));
		render(FircIntegrationSection);
		expect(screen.getByRole('alert')).toHaveTextContent(m.settings_update_no_checksum());
	});

	it('незаконченный переезд (пакета ещё нет) — установки нет', () => {
		setStatus(st({ state: 'absent', version: undefined, migration: { phase: 'install', running: false, attempts: 1, copyDeleted: false, dismissed: false, copiesDir: '/c' } }));
		render(FircIntegrationSection);
		expect(screen.queryByRole('button', { name: m.firc_runtime_install() })).not.toBeInTheDocument();
		expect(screen.getByText(m.firc_pkg_legacy_settings_note())).toBeInTheDocument();
	});

	it('ready с журналом фазы до cutover (firc поставлен руками) — операции пакета есть', () => {
		setStatus(st({ migration: { phase: 'fetch', running: false, attempts: 3, copyDeleted: false, dismissed: false, copiesDir: '/c' } }));
		render(FircIntegrationSection);
		expect(screen.getByRole('button', { name: m.firc_runtime_upgrade() })).toBeInTheDocument();
		expect(screen.queryByText(m.firc_pkg_legacy_settings_note())).not.toBeInTheDocument();
	});

	it('ход операции — по op.progress', () => {
		setStatus(st({ op: { busy: true, busyAction: 'install', progress: 0.5 } }));
		const { container } = render(FircIntegrationSection);
		expect(container.querySelector('progress')?.getAttribute('value')).toBe('0.5');
	});

	// F998: «Обновить» выключена, когда проверка показала, что новее нет.
	it('проверка: обновления нет — «Обновить» выключена', async () => {
		setStatus(st({}));
		check.mockResolvedValue(st({ latestVersion: '1.4.0', updateAvailable: false }));
		render(FircIntegrationSection);
		expect(screen.getByRole('button', { name: m.firc_runtime_upgrade() })).toBeEnabled();
		await fireEvent.click(screen.getByRole('button', { name: m.firc_runtime_check() }));
		await waitFor(() => expect(screen.getByRole('button', { name: m.firc_runtime_upgrade() })).toBeDisabled());
		expect(screen.getByText(m.firc_runtime_up_to_date())).toBeInTheDocument();
	});

	it('проверка: есть новее — «Обновить» доступна, видна версия', () => {
		setStatus(st({ latestVersion: '1.5.0-1', updateAvailable: true }));
		render(FircIntegrationSection);
		expect(screen.getByRole('button', { name: m.firc_runtime_upgrade() })).toBeEnabled();
		expect(screen.getByText(m.firc_runtime_update_available({ version: '1.5.0-1' }))).toBeInTheDocument();
	});

	it('проверка не удалась — «Обновить» доступна, видна причина', () => {
		setStatus(st({ checkError: 'timeout' }));
		render(FircIntegrationSection);
		expect(screen.getByRole('button', { name: m.firc_runtime_upgrade() })).toBeEnabled();
		expect(screen.getByRole('alert')).toHaveTextContent('timeout');
	});
});
