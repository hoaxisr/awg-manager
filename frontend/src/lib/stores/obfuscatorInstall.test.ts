import { describe, expect, it, vi, beforeEach } from 'vitest';
import { get } from 'svelte/store';

const statusMock = vi.fn(async (subsystem: string) => ({
	binariesPresent: true,
	installedVersion: '1.6-1',
	instances: subsystem === 'obf-phobos' ? 2 : 0,
}));

vi.mock('$lib/api/client', () => ({
	api: {
		obfuscatorInstallStatus: (s: string) => statusMock(s),
	},
}));

describe('obfuscatorInstallStatus', () => {
	beforeEach(() => {
		statusMock.mockClear();
	});

	it.each(['obfuscator.binaries', 'tunnels'])('подсказка %s перечитывает статус', async (key) => {
		const { obfuscatorInstallStatus } = await import('./obfuscatorInstall');
		const { invalidateResource } = await import('./storeRegistry');

		// Подписка запускает первую загрузку: без неё invalidate только пометит
		// store устаревшим, и проверять было бы нечего.
		const stop = obfuscatorInstallStatus['obf-phobos'].subscribe(() => {});
		await vi.waitFor(() => expect(get(obfuscatorInstallStatus['obf-phobos']).data?.instances).toBe(2));
		const before = statusMock.mock.calls.length;

		// Ровно то, что делает SSE-обработчик, получив resource:invalidated.
		invalidateResource(key);
		await vi.waitFor(() => expect(statusMock.mock.calls.length).toBeGreaterThan(before));
		stop();
	});

	it('у каждой подсистемы свой статус', async () => {
		const { obfuscatorInstallStatus } = await import('./obfuscatorInstall');
		const stopP = obfuscatorInstallStatus['obf-phobos'].subscribe(() => {});
		const stopC = obfuscatorInstallStatus['obf-clusterm'].subscribe(() => {});
		await vi.waitFor(() => {
			expect(get(obfuscatorInstallStatus['obf-phobos']).data?.instances).toBe(2);
			expect(get(obfuscatorInstallStatus['obf-clusterm']).data?.instances).toBe(0);
		});
		stopP();
		stopC();
	});
});
