import { vi, it, expect } from 'vitest';
import { get } from 'svelte/store';
import { render } from '@testing-library/svelte';
import { tick } from 'svelte';
import Banner from '$lib/components/singbox/SingboxInstallBanner.svelte';
import { singboxStatus } from './singbox';
import { singboxInstallProgress as progress } from './singboxInstall';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import type { SingboxStatus } from '$lib/types';

vi.mock('$lib/api/client', () => ({ api: { singboxGetStatus: vi.fn() } }));

it('unblocks the observer after a failed installation even if the first refresh fails', async () => {
	vi.useFakeTimers();
	const frame = { op: 'install', phase: 'download', operationId: 'first', sequence: 1, total: 8, downloaded: 2 } as const;
	const base = { installed: false, installState: 'missing', running: false, proxyComponent: true, requiredVersion: '2',
		tunnelCount: 0, ndmsProxyEnabled: true, updateAvailable: false } as SingboxStatus;
	const probe = vi.mocked(api.singboxGetStatus);
	probe.mockResolvedValue({ ...base, installBusy: true, progress: frame });
	const view = render(Banner);
	try {
		progress.onConnect(() => api.singboxGetStatus(), 'observer');
		await vi.advanceTimersByTimeAsync(1);
		expect(get(singboxStatus).data?.installBusy).toBe(true);
		probe.mockRejectedValueOnce(Error('offline')).mockResolvedValue({ ...base, installBusy: false });
		progress.ingest({ ...frame, phase: 'error', sequence: 2, error: 'network' });
		await vi.advanceTimersByTimeAsync(3000);
		await tick();
		expect(get(singboxStatus).data?.installBusy).toBe(false);
		expect(view.getByRole('button', { name: m.settings_integrations_install() })).toBeTruthy();
	} finally {
		progress.clear();
		view.unmount();
		vi.useRealTimers();
	}
});
