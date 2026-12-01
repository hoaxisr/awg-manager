import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { tick } from 'svelte';

const {
	fircGetMigrationState,
	fircGetInstallStatus,
	fircInstall,
	singboxInstall,
	fircPurgeEngine,
	fircRestoreSnapshot,
	fircCreateSnapshot,
	fircDeleteSnapshot,
} = vi.hoisted(() => {
	if (typeof window !== 'undefined' && typeof window.matchMedia !== 'function') {
		Object.defineProperty(window, 'matchMedia', {
			writable: true,
			value: (query: string) => ({
				matches: false,
				media: query,
				onchange: null,
				addListener: () => {},
				removeListener: () => {},
				addEventListener: () => {},
				removeEventListener: () => {},
				dispatchEvent: () => false,
			}),
		});
	}
	if (typeof globalThis.ResizeObserver === 'undefined') {
		globalThis.ResizeObserver = class {
			observe() {}
			unobserve() {}
			disconnect() {}
		};
	}
	return {
		fircGetMigrationState: vi.fn(),
		fircGetInstallStatus: vi.fn(),
		fircInstall: vi.fn(),
		singboxInstall: vi.fn(),
		fircPurgeEngine: vi.fn(),
		fircRestoreSnapshot: vi.fn(),
		fircCreateSnapshot: vi.fn(),
		fircDeleteSnapshot: vi.fn(),
	};
});

vi.mock('$lib/api/client', () => ({
	api: {
		fircGetMigrationState,
		fircGetInstallStatus,
		fircInstall,
		singboxInstall,
		fircPurgeEngine,
		fircRestoreSnapshot,
		fircCreateSnapshot,
		fircDeleteSnapshot,
	},
}));

vi.mock('$lib/stores/notifications', () => ({
	notifications: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() },
}));
vi.mock('$lib/stores/firc', async () => {
	const { writable } = await import('svelte/store');
	return {
		reloadFircAll: vi.fn().mockResolvedValue(undefined),
		fircStatus: writable(null),
		fircForeign: writable(undefined),
		acquireFircStatusWatch: () => () => {},
	};
});
vi.mock('$lib/stores/settings', () => ({
	reloadSettings: vi.fn().mockResolvedValue(undefined),
}));
vi.mock('$lib/stores/singboxRouter', () => ({
	singboxRouter: { reloadSettings: vi.fn().mockResolvedValue(undefined) },
}));
vi.mock('$lib/stores/singbox', async () => {
	const { readable } = await import('svelte/store');
	return {
		singboxStatus: {
			...readable({ data: { installed: false } }),
			refetch: vi.fn().mockResolvedValue(undefined),
		},
		singboxTunnels: { refetch: vi.fn().mockResolvedValue(undefined) },
	};
});
vi.mock('$lib/stores/subscriptions', () => ({
	subscriptionsStore: { refetch: vi.fn().mockResolvedValue(undefined) },
	subscriptionGroupsStore: { refetch: vi.fn().mockResolvedValue(undefined) },
}));
vi.mock('$lib/stores/awg3', () => ({
	awg3Tunnels: { refetch: vi.fn().mockResolvedValue(undefined) },
}));
vi.mock('$lib/stores/tunnels', () => ({
	tunnels: { refetch: vi.fn().mockResolvedValue(undefined) },
}));

import FircMigrationWizardModal from './FircMigrationWizardModal.svelte';
import {
	closeFircMigrationModal,
	openFircMigrationModal,
} from '$lib/stores/fircMigrationModal';
import { m } from '$lib/i18n';
import type { FircInstallStatus, FircMigrationOverview } from '$lib/types/firc';

const installedFircStatus: FircInstallStatus = {
	state: 'installed',
	available: true,
	fircdPresent: true,
	tunvlessPresent: true,
	installedVersion: '0.7.0',
	busy: false,
} as FircInstallStatus;

function baseOverview(overrides: Partial<FircMigrationOverview> = {}): FircMigrationOverview {
	return {
		activeEngine: 'sing-box',
		fircRunning: false,
		fircInstalled: true,
		singboxRunning: true,
		singboxInstalled: true,
		fircTunnelsCount: 1,
		fircGroupsCount: 1,
		snapshots: [],
		...overrides,
	};
}

beforeEach(() => {
	vi.clearAllMocks();
	closeFircMigrationModal();
	fircGetInstallStatus.mockResolvedValue(installedFircStatus);
	fircGetMigrationState.mockResolvedValue(baseOverview());
});

afterEach(() => {
	closeFircMigrationModal();
	cleanup();
});

describe('FircMigrationWizardModal engine purge & recovery', () => {
	it('до ответа — без кнопок разделов, сбой installStatus не оставляет прошлый ответ', async () => {
		fircGetMigrationState.mockResolvedValue(baseOverview());
		let answer!: (v: FircInstallStatus) => void;
		fircGetInstallStatus.mockReturnValue(new Promise((r) => (answer = r)));
		render(FircMigrationWizardModal);
		openFircMigrationModal();
		await waitFor(() => expect(fircGetInstallStatus).toHaveBeenCalled());
		expect(screen.queryByRole('button', { name: m.firc_migration_snap_create() })).not.toBeInTheDocument();
		answer(installedFircStatus);
		expect(await screen.findByRole('button', { name: m.firc_migration_snap_create() })).toBeInTheDocument();

		closeFircMigrationModal();
		await tick();
		fircGetInstallStatus.mockRejectedValue(new Error('сеть'));
		openFircMigrationModal();
		expect(await screen.findByRole('alert')).toHaveTextContent(m.firc_migration_load_failed());
	});

	it('повторное открытие не показывает пояснение с прошлого раза', async () => {
		fircGetMigrationState.mockResolvedValue(baseOverview());
		fircGetInstallStatus.mockResolvedValue({ ...installedFircStatus, state: 'foreign', foreign: { package: 'firc' } });
		render(FircMigrationWizardModal);
		openFircMigrationModal();
		expect(await screen.findByText(m.firc_foreign_text())).toBeInTheDocument();
		closeFircMigrationModal();
		await tick();
		fircGetInstallStatus.mockReturnValue(new Promise(() => {}));
		openFircMigrationModal();
		await waitFor(() => expect(fircGetInstallStatus).toHaveBeenCalledTimes(2));
		expect(screen.queryByText(m.firc_foreign_text())).not.toBeInTheDocument();
	});

	it('сторонний firc ушёл при открытом окне — данные перечитываются', async () => {
		const { fircForeign } = await import('$lib/stores/firc');
		const store = fircForeign as unknown as { set(v: unknown): void };
		store.set({ package: 'firc' });
		fircGetMigrationState.mockResolvedValue(baseOverview());
		fircGetInstallStatus.mockResolvedValue({ ...installedFircStatus, state: 'foreign', foreign: { package: 'firc' } });
		render(FircMigrationWizardModal);
		openFircMigrationModal();
		expect(await screen.findByText(m.firc_foreign_text())).toBeInTheDocument();
		fircGetInstallStatus.mockResolvedValue(installedFircStatus);
		store.set(null);
		await waitFor(() => expect(fircGetInstallStatus).toHaveBeenCalledTimes(2));
		expect(await screen.findByRole('button', { name: m.firc_migration_snap_create() })).toBeInTheDocument();
		store.set(undefined);
	});

	it('при стороннем firc — пояснение вместо разделов, без разделов', async () => {
		fircGetMigrationState.mockResolvedValue(baseOverview({ activeEngine: 'firc' }));
		fircGetInstallStatus.mockResolvedValue({
			...installedFircStatus,
			state: 'foreign',
			fircdPresent: false,
			tunvlessPresent: false,
			foreign: { binary: '/opt/bin/fircd' },
		});
		render(FircMigrationWizardModal);
		openFircMigrationModal();
		expect(await screen.findByText(m.firc_foreign_binary({ path: '/opt/bin/fircd' }))).toBeInTheDocument();
		expect(screen.getByRole('button', { name: m.firc_foreign_leave() })).toBeInTheDocument();
		expect(screen.queryByRole('button', { name: m.firc_migration_snap_create() })).not.toBeInTheDocument();
	});

	it('allows 2-click purge of inactive Sing-box from engine strip when FIRC is active', async () => {
		fircGetMigrationState.mockResolvedValueOnce(
			baseOverview({
				activeEngine: 'firc',
				fircRunning: true,
				singboxRunning: false,
				singboxInstalled: true,
				singboxSubscriptionsCount: 1,
			}),
		);
		fircPurgeEngine.mockResolvedValue({
			engine: 'sing-box',
			tunnelsRemoved: 2,
			groupsRemoved: 0,
			subscriptionsRemoved: 1,
			runtimeRemoved: true,
			snapshotCreated: {
				id: 'snap-pre-purge',
				createdAt: 1794900010,
				label: 'pre-purge',
				trigger: 'auto-pre-purge',
				activeEngine: 'firc',
				fircTunnelsCount: 1,
				fircGroupsCount: 1,
				filesCount: 5,
			},
			preservedSnapshots: 1,
		});
		fircGetMigrationState.mockResolvedValue(
			baseOverview({
				activeEngine: 'firc',
				fircRunning: true,
				singboxRunning: false,
				singboxInstalled: false,
				singboxSubscriptionsCount: 0,
			}),
		);

		render(FircMigrationWizardModal);
		openFircMigrationModal();

		const purgeBtn = await screen.findByRole('button', { name: m.firc_migration_purge_singbox() });
		expect(screen.queryByRole('button', { name: m.firc_migration_purge_firc() })).toBeNull();

		await fireEvent.click(purgeBtn);
		const confirmBtn = await screen.findByRole('button', { name: m.firc_migration_purge_confirm() });
		await fireEvent.click(confirmBtn);

		await waitFor(() => {
			expect(fircPurgeEngine).toHaveBeenCalledWith('sing-box');
		});
		await screen.findByText(/Движок Sing-box и его туннели удалены/i);
	});

	it('копию можно восстановить и без установленного движка, в котором она снята', async () => {
		fircGetMigrationState.mockResolvedValue(
			baseOverview({
				activeEngine: 'firc',
				singboxRunning: false,
				singboxInstalled: false,
				snapshots: [
					{
						id: 'snap-purge-1',
						createdAt: 1794900030,
						label: 'Перед удалением Sing-box',
						trigger: 'auto-pre-purge',
						activeEngine: 'sing-box',
						fircTunnelsCount: 1,
						fircGroupsCount: 1,
						filesCount: 6,
					},
				],
			}),
		);
		fircRestoreSnapshot.mockResolvedValue({ id: 'snap-purge-1', label: 'x', filesCount: 6, createdAt: 1 });

		render(FircMigrationWizardModal);
		openFircMigrationModal();

		await screen.findByText(m.firc_migration_trigger_pre_purge());
		const restoreBtn = screen.getByRole('button', { name: m.firc_migration_snap_restore() });
		expect(restoreBtn).not.toBeDisabled();
		await fireEvent.click(restoreBtn);
		await fireEvent.click(screen.getByRole('button', { name: m.firc_migration_snap_confirm_replace() }));
		await waitFor(() => expect(fircRestoreSnapshot).toHaveBeenCalledWith('snap-purge-1'));
	});

});
