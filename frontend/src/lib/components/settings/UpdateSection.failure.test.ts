import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { updateProgress } from '$lib/stores/singboxInstall';
import { formatBytes } from '$lib/utils/format';
import { m } from '$lib/i18n';
import type { UpdateInfo } from '$lib/types';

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
	candidateId: 'candidate-2',
	currentVersion: '2.20.6',
	latestVersion: '2.21.0',
	checkedAt: '2026-11-27T10:00:00Z',
	checking: false,
};

// F933: opkg отказал до остановки старой версии — демон прежний, UI показывает
// причину вместо «сервер не ответил» через две минуты.
describe('UpdateSection: обновление не установилось', () => {
	beforeEach(() => {
		vi.resetAllMocks();
		getBootStatusMock.mockResolvedValue({
			initializing: false,
			remainingSeconds: 0,
			phase: 'ready',
			instanceId: 'same',
		});
		applyUpdateMock.mockResolvedValue({ status: 'upgrading' });
		checkUpdateMock.mockResolvedValue({
			...available,
			upgradeError: "wget: bad address 'bin.entware.net'\nupgrade FAILED: opkg rc=255",
			upgradeErrorHint: 'dns',
			upgradeErrorAt: '2026-11-27T10:01:00Z',
		});
	});
	afterEach(() => {
		cleanup();
		updateProgress.set(null);
	});

	it('conflict followed by detached busy state without a frame', async () => {
		checkUpdateMock.mockResolvedValue(available);
		applyUpdateMock.mockRejectedValue({ body: { code: 'UPGRADE_IN_PROGRESS' } });
		const probe = vi
			.fn()
			.mockResolvedValueOnce(available)
			.mockResolvedValue({ ...available, upgrading: true });
		updateProgress.connect('x', probe);
		await Promise.resolve();
		render(UpdateSection, { props: { updateInfo: { ...available } } });
		{
			const button = await screen.findByRole('button', { name: m.common_update() });
			await fireEvent.click(button);
			const dialog = await screen.findByRole('dialog');
			const confirm = Array.from(dialog.querySelectorAll('button')).find(
				(b) => b.textContent?.trim() === m.common_update(),
			)!;
			await fireEvent.click(confirm);
			await waitFor(() => expect(probe.mock.calls.length).toBeGreaterThanOrEqual(2));
			expect(applyUpdateMock).toHaveBeenCalledExactlyOnceWith('candidate-2');
			expect(screen.queryByRole('button', { name: m.common_update() })).toBeNull();
			probe.mockResolvedValue(available);
			await updateProgress.refresh();
			expect(await screen.findByRole('button', { name: m.common_update() })).toBeEnabled();
		}
		updateProgress.disconnect();
	});

	it('reports saved bytes between attempts and returns to the usual error flow', async () => {
		let reject!: (e: Error) => void;
		applyUpdateMock.mockImplementationOnce(
			() =>
				new Promise((_, fail) => {
					reject = fail;
				}),
		);
		render(UpdateSection, { props: { updateInfo: { ...available } } });
		await fireEvent.click(screen.getByRole('button', { name: m.common_update() }));
		const dialog = await screen.findByRole('dialog');
		const confirm = Array.from(dialog.querySelectorAll('button')).find(
			(b) => b.textContent?.trim() === m.common_update(),
		);
		await fireEvent.click(confirm!);
		await waitFor(() => expect(applyUpdateMock).toHaveBeenCalled());
		updateProgress.set({ phase: 'retry', downloaded: 1024, total: 4096 });
		expect(
			await screen.findByText(m.settings_download_retry({ downloaded: formatBytes(1024) })),
		).toBeInTheDocument();
		updateProgress.set({ phase: 'download', downloaded: 2048, total: 4096 });
		expect(await screen.findByText(/50%/)).toBeInTheDocument();
		updateProgress.set(null);
		reject(new Error('interrupted'));
		expect(await screen.findByRole('button', { name: m.common_update() })).toBeInTheDocument();
	});

	it('показывает причину и подсказку, ожидание прекращается', async () => {
		render(UpdateSection, { props: { updateInfo: { ...available } } });
		await fireEvent.click(screen.getByRole('button', { name: m.common_update() }));
		const dialog = await screen.findByRole('dialog');
		const confirm = Array.from(dialog.querySelectorAll('button')).find(
			(b) => b.textContent?.trim() === m.common_update(),
		);
		await fireEvent.click(confirm!);

		await waitFor(() => expect(screen.getAllByText(m.settings_update_failed()).length).toBeGreaterThan(0), {
			timeout: 5000,
		});
		expect(screen.getByText(m.settings_update_failed_hint_dns())).toBeInTheDocument();
		expect(screen.getByText(/bad address 'bin\.entware\.net'/)).toBeInTheDocument();
		expect(screen.queryByText(m.settings_update_in_progress())).not.toBeInTheDocument();
		expect(checkUpdateMock).toHaveBeenCalledWith(false);
	});
});

it('shows server progress without allowing a second apply', async () => {
	const info: UpdateInfo = {
		...available,
		upgrading: true,
		progress: { phase: 'download', downloaded: 100, total: 200 },
	};
	checkUpdateMock.mockResolvedValue(info);
	render(UpdateSection, { props: { updateInfo: info } });
	expect(await screen.findByText(/50%/)).toBeInTheDocument();
	expect(screen.queryByRole('button', { name: m.common_update() })).toBeNull();
	cleanup();
});

it('blocks apply on first event before idle GET returns', async () => {
	updateProgress.set(null);
	checkUpdateMock.mockImplementationOnce(() => new Promise(() => {}));
	render(UpdateSection, { props: { updateInfo: { ...available } } });
	await fireEvent.click(screen.getByRole('button', { name: m.common_update() }));
	const dialog = await screen.findByRole('dialog');
	updateProgress.ingest({ operationId: 'other', sequence: 1, phase: 'download', downloaded: 1, total: 2 });
	expect(await screen.findByText(/50%/)).toBeInTheDocument();
	const confirm = Array.from(dialog.querySelectorAll('button')).find(
		(b) => b.textContent?.trim() === m.common_update(),
	)!;
	expect(confirm.disabled).toBe(true);
	updateProgress.set(null);
	cleanup();
});
