import { describe, it, expect, vi } from 'vitest';
import { render, screen, fireEvent, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { singboxInstallProgress } from '$lib/stores/singboxInstall';
import { m } from '$lib/i18n';
import { formatBytes } from '$lib/utils/format';
import SingboxCard from './SingboxCard.svelte';
import type { SingboxStatus } from '$lib/types';

const status = (installed: boolean): SingboxStatus =>
	({ installed, running: false, version: '1.14.0' }) as SingboxStatus;

const baseProps = {
	singboxInstalling: false,
	singboxInstallError: null,
	oninstallSingbox: vi.fn(),
};

it('shows retained bytes while retrying and cumulative progress on resume', async () => {
	try {
		render(SingboxCard, { ...baseProps, singboxStatus: status(true) });
		singboxInstallProgress.ingest({ op: 'update', phase: 'retry', downloaded: 1024, total: 4096 });
		await tick();
		expect(screen.getByText(m.settings_download_retry({ downloaded: formatBytes(1024) }))).toBeTruthy();
		singboxInstallProgress.ingest({ op: 'update', phase: 'download', downloaded: 2048, total: 4096 });
		await tick();
		expect(screen.getByText(/50%/)).toBeTruthy();
	} finally {
		singboxInstallProgress.clear();
	}
});

describe('SingboxCard — удаление sing-box', () => {
	it('не установлен — предлагается установка, удалять нечего', () => {
		render(SingboxCard, {
			...baseProps,
			singboxStatus: status(false),
			onuninstallSingbox: vi.fn(),
		});
		expect(screen.queryByText('Установить')).not.toBeNull();
		expect(screen.queryByText('Удалить')).toBeNull();
	});

	it('установлен — кнопка удаления рядом с «Открыть»', () => {
		render(SingboxCard, {
			...baseProps,
			singboxStatus: status(true),
			onuninstallSingbox: vi.fn(),
		});
		expect(screen.queryByText('Открыть')).not.toBeNull();
		expect(screen.queryByText('Удалить')).not.toBeNull();
	});

	it('удаление идёт только после подтверждения', async () => {
		const onuninstallSingbox = vi.fn();
		render(SingboxCard, { ...baseProps, singboxStatus: status(true), onuninstallSingbox });

		await fireEvent.click(screen.getByText('Удалить'));
		expect(onuninstallSingbox).not.toHaveBeenCalled();
		expect(screen.queryByText('Удалить sing-box?')).not.toBeNull();

		await fireEvent.click(within(screen.getByRole('dialog')).getByText('Удалить'));
		expect(onuninstallSingbox).toHaveBeenCalledTimes(1);
	});

	it('без обработчика удаления кнопки нет (старый вызов карточки)', () => {
		render(SingboxCard, { ...baseProps, singboxStatus: status(true) });
		expect(screen.queryByText('Удалить')).toBeNull();
	});
});

it('shows byte counts without a percentage when the response has no length', async () => {
	try {
		render(SingboxCard, { ...baseProps, singboxStatus: status(true) });
		singboxInstallProgress.ingest({ op: 'install', phase: 'download', downloaded: 1024, total: 0 });
		await tick();
		expect(screen.getByText(m.settings_integrations_phase_downloading({ downloaded: formatBytes(1024) }))).toBeTruthy();
	} finally {
		singboxInstallProgress.clear();
	}
});

describe('SingboxCard — процесс', () => {
	it('работает — перезапуск и остановка идут наверх', async () => {
		const oncontrol = vi.fn();
		render(SingboxCard, { ...baseProps, singboxStatus: { ...status(true), running: true } as SingboxStatus, oncontrol });
		await fireEvent.click(screen.getByText('Перезапустить'));
		await fireEvent.click(screen.getByText('Остановить'));
		expect(oncontrol.mock.calls).toEqual([['restart'], ['stop']]);
	});

	it('ждёт обновления — перезапуск заперт', () => {
		render(SingboxCard, {
			...baseProps,
			singboxStatus: { ...status(true), running: true, updateAvailable: true, requiredVersion: '1.15.0' } as SingboxStatus,
			oncontrol: vi.fn(),
		});
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Перезапустить' }).disabled).toBe(true);
	});

	it('не установлен — строки процесса нет', () => {
		render(SingboxCard, { ...baseProps, singboxStatus: status(false), oncontrol: vi.fn() });
		expect(screen.queryByText('Процесс')).toBeNull();
	});
});

it('offers explicit removal after an interruption even without a binary', async () => {
	const remove = vi.fn();
	render(SingboxCard, {
		...baseProps, singboxStatus: { ...status(false), removalPending: true }, onuninstallSingbox: remove,
	});
	expect(screen.queryByText(m.settings_integrations_install())).toBeNull();
	await fireEvent.click(screen.getByText(m.singbox_finish_removal()));
	expect(remove).not.toHaveBeenCalled();
	await fireEvent.click(within(screen.getByRole('dialog')).getByText(m.common_delete()));
	expect(remove).toHaveBeenCalledOnce();
});

it('distinguishes deferred legacy cleanup from a damaged installation', () => {
	render(SingboxCard, { ...baseProps, singboxStatus: { ...status(true), cleanupPending: true } });
	expect(screen.getByText(m.singbox_cleanup_pending())).toBeTruthy();
	expect(screen.queryByText(m.singbox_reinstall_recovery())).toBeNull();
});
