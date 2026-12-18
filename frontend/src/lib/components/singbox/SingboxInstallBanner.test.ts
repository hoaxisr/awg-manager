import { api } from '$lib/api/client';
import { tick } from 'svelte';
import { m, locale } from '$lib/i18n';
import { connectSSE } from '$lib/api/events';
import { formatBytes } from '$lib/utils/format';
import { singboxInstallProgress } from '$lib/stores/singboxInstall';
import { describe, it, expect, vi, beforeEach } from 'vitest';
import { fireEvent, render } from '@testing-library/svelte';
import SingboxInstallBanner from './SingboxInstallBanner.svelte';
import type { SingboxStatus } from '$lib/types';
import type { PollingState } from '$lib/stores/polling';

const { statusWritable } = vi.hoisted(() => {
	const { writable } = require('svelte/store') as typeof import('svelte/store');
	const statusWritable = writable<PollingState<SingboxStatus>>({
		data: null,
		status: 'idle',
		error: null,
		lastFetchedAt: 0,
		consecutiveFailures: 0,
	});
	return { statusWritable };
});

vi.mock('$lib/stores/singbox', () => ({
	singboxStatus: {
		subscribe: statusWritable.subscribe,
		applyMutationResponse: vi.fn(),
		invalidate: vi.fn(),
		refetch: vi.fn(),
	},
}));

vi.mock('$lib/api/client', () => ({
	api: {
		singboxInstall: vi.fn(),
		singboxUpdate: vi.fn(),
	},
}));

function setStatus(data: SingboxStatus): void {
	statusWritable.set({
		data,
		status: 'fresh',
		error: null,
		lastFetchedAt: Date.now(),
		consecutiveFailures: 0,
	});
}

const baseStatus: SingboxStatus = {
	installed: true,
	running: false,
	tunnelCount: 0,
	proxyComponent: true,
	ndmsProxyEnabled: true,
	updateAvailable: false,
	requiredVersion: '1.10.0',
};

describe('SingboxInstallBanner', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		// Reset localStorage so dismiss state doesn't bleed between tests
		vi.stubGlobal('localStorage', {
			getItem: vi.fn(() => null),
			setItem: vi.fn(),
		});
		statusWritable.set({
			data: null,
			status: 'idle',
			error: null,
			lastFetchedAt: 0,
			consecutiveFailures: 0,
		});
	});

	it('renders missing-no-space state', () => {
		setStatus({
			...baseStatus,
			installed: false,
			installState: 'missing_no_space',
			requiredBytes: 50_000_000,
			freeBytes: 10_000_000,
		});
		const { getByText } = render(SingboxInstallBanner);
		expect(getByText(/sing-box не установлен/i)).toBeTruthy();
		expect(getByText(/Не хватает места/i)).toBeTruthy();
	});

	it('renders outdated-no-space state', () => {
		setStatus({
			...baseStatus,
			installed: true,
			installState: 'outdated_no_space',
			updateAvailable: true,
			currentVersion: '1.9.0',
			requiredVersion: '1.10.0',
			requiredBytes: 30_000_000,
			freeBytes: 5_000_000,
		});
		const { getByText } = render(SingboxInstallBanner);
		expect(getByText(/Обновление sing-box недоступно/i)).toBeTruthy();
	});

	it('does not render missing-no-space when installState is missing (not missing_no_space)', () => {
		setStatus({
			...baseStatus,
			installed: false,
			installState: 'missing',
		});
		const { queryByText } = render(SingboxInstallBanner);
		expect(queryByText(/Не хватает места/i)).toBeNull();
	});

	it('renders nothing for a build without with_naive_outbound (tags are not a banner concern)', () => {
		setStatus({
			...baseStatus,
			installState: 'installed',
			currentVersion: '1.10.0',
			features: ['with_gvisor', 'with_quic'],
		});
		const { container } = render(SingboxInstallBanner);
		expect(container.querySelector('.banner')).toBeNull();
	});

	it('does not render outdated-no-space when updateAvailable without installState', () => {
		setStatus({
			...baseStatus,
			installed: true,
			updateAvailable: true,
			currentVersion: '1.9.0',
			installState: undefined,
		});
		const { queryByText } = render(SingboxInstallBanner);
		expect(queryByText(/Обновление sing-box недоступно/i)).toBeNull();
	});
});

it('keeps the known fraction and a label during retries', async () => {
	setStatus({ ...baseStatus, installed: false, installState: 'missing' });
	const { container } = render(SingboxInstallBanner);
	try {
		const frame = { op: 'install' as const, downloaded: 1024, total: 4096 };
		singboxInstallProgress.ingest({ ...frame, phase: 'retry' });
		await tick();
		expect(container.querySelector('.progress-label')?.textContent).toBe(
			m.settings_download_retry({ downloaded: formatBytes(1024) }),
		);
		expect(container.querySelector('.progress-fill')?.getAttribute('style')).toContain('25%');
		singboxInstallProgress.ingest({ ...frame, phase: 'download', downloaded: 995, total: 1000 });
		await tick();
		expect(container.querySelector('.progress-label')?.textContent).toContain('99%');
		singboxInstallProgress.ingest({ ...frame, phase: 'retry', total: 0 });
		await tick();
		expect(container.querySelector('.progress-bar')?.classList.contains('indeterminate')).toBe(true);
	} finally {
		singboxInstallProgress.clear();
	}
});

it('renders retry frames from the SSE listener in both locales', async () => {
	const source = new EventTarget();
	vi.stubGlobal(
		'EventSource',
		class {
			addEventListener = source.addEventListener.bind(source);
			close() {
				/* test source */
			}
		},
	);
	const stop = connectSSE({ onSingboxInstallProgress: (ev) => singboxInstallProgress.ingest(ev) });
	const original = locale.current;
	try {
		setStatus({ ...baseStatus, installed: false, installState: 'missing' });
		const { container } = render(SingboxInstallBanner);
		const send = (phase: string) =>
			source.dispatchEvent(
				new MessageEvent('singbox:install-progress', {
					data: JSON.stringify({ op: 'install', phase, downloaded: 1024, total: 4096 }),
				}),
			);
		for (const language of ['ru', 'en'] as const) {
			locale.set(language);
			send('retry');
			await tick();
			expect(container.querySelector('.progress-label')?.textContent).toBe(
				m.settings_download_retry({ downloaded: formatBytes(1024) }),
			);
			send('download');
			await tick();
			expect(container.querySelector('.progress-label')?.textContent).toContain('25%');
		}
		send('done');
		await tick();
		expect(container.querySelector('.progress-label')?.textContent).toBe(m.common_done());
	} finally {
		stop();
		vi.unstubAllGlobals();
		singboxInstallProgress.clear();
		locale.set(original);
	}
});

it.each(['ru', 'en'] as const)('reports failed sync and respects server busy in %s', async (lang) => {
	const previous = locale.current;
	try {
		locale.set(lang);
		setStatus({ ...baseStatus, syncPending: true });
		const view = render(SingboxInstallBanner);
		expect(await view.findByText(m.singbox_sync_missing_id())).toBeTruthy();
		expect(view.queryByRole('button', { name: m.singbox_sync_pending() })).toBeNull();
		setStatus({ ...baseStatus, syncPending: true, syncId: 'task1', installBusy: true });
		const button = await view.findByRole('button', { name: m.singbox_sync_pending() });
		expect((button as HTMLButtonElement).disabled).toBe(true);
		setStatus({ ...baseStatus, syncPending: true, syncId: 'task1', installBusy: false });
		await tick();
		vi.mocked(api.singboxInstall).mockRejectedValueOnce({ body: { code: 'SYNC_INCOMPLETE' } });
		await fireEvent.click(button);
		expect(api.singboxInstall).toHaveBeenCalledWith('task1');
		expect((await view.findByRole('alert')).textContent).toContain(m.singbox_sync_failed());
		view.unmount();
	} finally {
		locale.set(previous);
	}
});

it('confirms B, then receives the delayed end of unknown A and the next B frame', async () => {
	setStatus({ ...baseStatus, installed: false, installState: 'missing' });
	const view = render(SingboxInstallBanner);
	const progress = singboxInstallProgress;
	const b = { operationId: 'B', op: 'install', phase: 'download', sequence: 1, total: 8, downloaded: 2 } as const;
	progress.onConnect(async () => ({ installBusy: true, progress: b }));
	await Promise.resolve();
	await tick();
	const label = () => view.container.querySelector('.progress-label')?.textContent;
	expect(label()).toContain('25%');
	const source = new EventTarget();
	vi.stubGlobal(
		'EventSource',
		class {
			addEventListener = source.addEventListener.bind(source);
			close() {}
		},
	);
	const stop = connectSSE({ onSingboxInstallProgress: (ev) => progress.ingest(ev) });
	const send = (ev: object) =>
		source.dispatchEvent(new MessageEvent('singbox:install-progress', { data: JSON.stringify(ev) }));
	send({ ...b, operationId: 'A', phase: 'done', sequence: 5 });
	await tick();
	expect(label()).toContain('25%');
	send({ ...b, downloaded: 4, sequence: 2 });
	await tick();
	expect(label()).toContain('50%');
	await new Promise((resolve) => setTimeout(resolve, 2200));
	send({ ...b, downloaded: 6, sequence: 3 });
	await tick();
	expect(label()).toContain('75%');
	stop();
	progress.clear();
	view.unmount();
	vi.unstubAllGlobals();
});
