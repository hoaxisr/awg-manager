import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { UpdateInfo } from '$lib/types';
import { notifications } from '$lib/stores/notifications';

const { getBootStatusMock, applyUpdateMock, checkUpdateMock } = vi.hoisted(() => ({
	getBootStatusMock: vi.fn(),
	applyUpdateMock: vi.fn(),
	checkUpdateMock: vi.fn(),
}));

vi.mock('$lib/api/client', () => ({
	api: {
		getBootStatus: getBootStatusMock,
		applyUpdate: applyUpdateMock,
		checkUpdate: checkUpdateMock,
	},
}));

import UpdateSection from './UpdateSection.svelte';

const available: UpdateInfo = {
	available: true,
	currentVersion: '2.20.6',
	latestVersion: '2.21.0',
	checkedAt: '2026-11-27T10:00:00Z',
	checking: false,
};

async function confirmUpdate() {
	await fireEvent.click(screen.getByRole('button', { name: m.common_update() }));
	const dialog = await screen.findByRole('dialog');
	const confirm = Array.from(dialog.querySelectorAll('button')).find((b) => b.textContent?.trim() === m.common_update());
	await fireEvent.click(confirm!);
}

// F933: opkg отказал до остановки старой версии — демон прежний, UI показывает
// причину вместо «сервер не ответил» через две минуты.
describe('UpdateSection: обновление не установилось', () => {
	beforeEach(() => {
		vi.resetAllMocks();
		getBootStatusMock.mockResolvedValue({ initializing: false, remainingSeconds: 0, phase: 'ready', instanceId: 'same' });
		applyUpdateMock.mockResolvedValue({ status: 'upgrading' });
		checkUpdateMock.mockResolvedValue({
			...available,
			upgradeError: "wget: bad address 'bin.entware.net'\nupgrade FAILED: opkg rc=255",
			upgradeErrorHint: 'dns',
			upgradeErrorAt: '2026-11-27T10:01:00Z',
		});
	});
	afterEach(cleanup);

	it('показывает причину и подсказку, ожидание прекращается', async () => {
		render(UpdateSection, { props: { updateInfo: { ...available } } });
		await confirmUpdate();

		await waitFor(() => expect(screen.getAllByText(m.settings_update_failed()).length).toBeGreaterThan(0), { timeout: 5000 });
		expect(screen.getByText(m.settings_update_failed_hint_dns())).toBeInTheDocument();
		expect(screen.getByText(/bad address 'bin\.entware\.net'/)).toBeInTheDocument();
		expect(screen.queryByText(m.settings_update_in_progress())).not.toBeInTheDocument();
		expect(checkUpdateMock).toHaveBeenCalledWith(false);
	});
});

// F1033: ставится только та версия, которую человек видел в окне.
describe('UpdateSection: подтверждённая версия', () => {
	beforeEach(() => {
		vi.resetAllMocks();
		getBootStatusMock.mockResolvedValue({ initializing: false, remainingSeconds: 0, phase: 'ready', instanceId: 'same' });
	});
	afterEach(cleanup);

	it('на сервере уже другая — показывает её и снова ждёт подтверждения', async () => {
		applyUpdateMock.mockRejectedValue(Object.assign(new Error('409'), { status: 409, body: { code: 'UPDATE_VERSION_CHANGED' } }));
		checkUpdateMock.mockResolvedValue({ ...available, latestVersion: '2.21.1' });
		render(UpdateSection, { props: { updateInfo: { ...available } } });
		await confirmUpdate();

		await waitFor(() =>
			expect(screen.getByText(m.settings_update_version_available({ version: '2.21.1' }))).toBeInTheDocument(),
		);
		expect(applyUpdateMock).toHaveBeenCalledExactlyOnceWith('2.21.0');
		expect(checkUpdateMock).toHaveBeenCalledWith(true);
		expect(screen.getByRole('button', { name: m.common_update() })).toBeEnabled();
	});

	it.each([
		['UPDATE_NO_CHECKSUM', m.settings_update_no_checksum()],
		['UPDATE_CHECK_REQUIRED', m.settings_update_check_required()],
	])('отказ %s — текст из словаря, а не ответ сервера', async (code, text) => {
		const error = vi.spyOn(notifications, 'error');
		applyUpdateMock.mockRejectedValue(
			Object.assign(new Error('сырой текст'), { status: 409, body: { code, message: 'сырой текст' } }),
		);
		render(UpdateSection, { props: { updateInfo: { ...available } } });
		await confirmUpdate();
		await waitFor(() =>
			expect(error).toHaveBeenCalledWith(m.settings_update_start_failed({ error: text })),
		);
	});
});

// После отказа opkg прежнюю версию поднял скрипт: страница перезагружена,
// проверки ещё не было.
describe('UpdateSection: причина прошлого запуска', () => {
	afterEach(cleanup);

	it('не говорит, что установлена последняя версия', () => {
		render(UpdateSection, {
			props: { updateInfo: { ...available, available: false, latestVersion: undefined, upgradeError: 'upgrade FAILED: opkg rc=255' } },
		});
		expect(screen.getByText(m.settings_update_failed())).toBeInTheDocument();
		expect(screen.queryByText(m.settings_update_latest())).not.toBeInTheDocument();
	});
});

describe('UpdateSection: opkg работает дольше ожидания', () => {
	beforeEach(() => {
		vi.resetAllMocks();
		vi.useFakeTimers({ shouldAdvanceTime: true });
		applyUpdateMock.mockResolvedValue({ status: 'upgrading' });
		checkUpdateMock.mockResolvedValue({ ...available });
	});
	afterEach(() => {
		cleanup();
		vi.useRealTimers();
		vi.restoreAllMocks();
	});

	const boot = { initializing: false, remainingSeconds: 0, phase: 'ready', instanceId: 'same' };

	it('прежний демон отвечает — установка ещё идёт; повтор 409 — тем же текстом', async () => {
		getBootStatusMock.mockResolvedValue(boot);
		const info = vi.spyOn(notifications, 'info');
		const error = vi.spyOn(notifications, 'error');
		render(UpdateSection, { props: { updateInfo: { ...available } } });
		await confirmUpdate();
		await vi.advanceTimersByTimeAsync(125_000);
		expect(info).toHaveBeenCalledExactlyOnceWith(m.settings_update_still_running());

		applyUpdateMock.mockRejectedValue(Object.assign(new Error('409'), { status: 409, body: { code: 'UPGRADE_IN_PROGRESS' } }));
		await confirmUpdate();
		await waitFor(() => expect(info).toHaveBeenCalledTimes(2));
		expect(info).toHaveBeenLastCalledWith(m.settings_update_still_running());
		expect(error).not.toHaveBeenCalled();
	});

	it('демон ответил и замолчал до конца — «сервер не ответил», а не «ещё идёт»', async () => {
		// Первый ответ — до запуска установки, второй — на первом шаге ожидания.
		getBootStatusMock.mockResolvedValueOnce(boot).mockResolvedValueOnce(boot).mockRejectedValue(new Error('down'));
		const info = vi.spyOn(notifications, 'info');
		const error = vi.spyOn(notifications, 'error');
		render(UpdateSection, { props: { updateInfo: { ...available } } });
		await confirmUpdate();
		await vi.advanceTimersByTimeAsync(125_000);
		expect(error).toHaveBeenCalledExactlyOnceWith(m.settings_update_no_response());
		expect(info).not.toHaveBeenCalled();
	});

	it('демон не отвечает — «сервер не ответил»', async () => {
		getBootStatusMock.mockResolvedValueOnce(boot).mockRejectedValue(new Error('down'));
		const error = vi.spyOn(notifications, 'error');
		render(UpdateSection, { props: { updateInfo: { ...available } } });
		await confirmUpdate();
		await vi.advanceTimersByTimeAsync(125_000);
		expect(error).toHaveBeenCalledExactlyOnceWith(m.settings_update_no_response());
	});
});

// После запуска панели Go отдаёт нулевое время проверки.
describe('UpdateSection: проверок ещё не было', () => {
	afterEach(cleanup);
	const never: UpdateInfo = { available: false, currentVersion: '2.22.2', checkedAt: '0001-01-01T00:00:00Z', checking: false };

	it('не утверждает, что версия последняя, и не пишет дату', () => {
		render(UpdateSection, { props: { updateInfo: never } });
		expect(screen.getByText(m.settings_update_never_checked())).toBeInTheDocument();
		expect(screen.queryByText(m.settings_update_latest())).not.toBeInTheDocument();
		expect(screen.getByText('AWGM 2.22.2')).toBeInTheDocument();
	});

	it('рядом с причиной отказа о проверках не пишет', () => {
		render(UpdateSection, { props: { updateInfo: { ...never, upgradeError: 'upgrade FAILED: opkg rc=0' } } });
		expect(screen.queryByText(m.settings_update_never_checked())).not.toBeInTheDocument();
		expect(screen.getByText('upgrade FAILED: opkg rc=0')).toBeInTheDocument();
	});
});
