import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';

vi.mock('$lib/stores/system', async () => {
	const { readable } = await import('svelte/store');
	return { systemInfo: readable({ data: { version: '3.0.0', firmwareVersion: '5.02.B.1' }, loading: false, error: null }) };
});

import { systemStats } from '$lib/stores/systemStats';
import { updateAvailable } from '$lib/stores/updateAvailable';
import SystemCard from './SystemCard.svelte';

const stats = { cpuPercent: 12.4, memTotalKb: 245760, memAvailableKb: 81920, daemonRssKb: 31248, uptimeSec: 90000, daemonUptimeSec: 3600, model: 'KN-1810' };

beforeEach(() => {
	systemStats.set(null);
	updateAvailable.set(false);
});

describe('SystemCard', () => {
	it('CPU, полоса памяти роутера, модель и прошивка', () => {
		systemStats.set(stats);
		render(SystemCard);
		expect(screen.getByText('12 %')).toBeTruthy();
		expect(screen.getByRole('progressbar').getAttribute('aria-valuenow')).toBe('67');
		expect(screen.getByText(/KN-1810/)).toBeTruthy();
		expect(screen.getByText(/5\.02\.B\.1/)).toBeTruthy();
		expect(screen.getByText('v3.0.0')).toBeTruthy();
	});

	it('без CPU — прочерк', () => {
		systemStats.set({ ...stats, cpuPercent: undefined });
		render(SystemCard);
		expect(screen.getByText('—')).toBeTruthy();
	});

	it('есть обновление — ссылка на вкладку обновлений', () => {
		systemStats.set(stats);
		updateAvailable.set(true);
		render(SystemCard);
		expect(screen.getByRole('link', { name: 'Обновить' }).getAttribute('href')).toBe('/settings?tab=updates');
	});
});
