import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';

vi.mock('$lib/stores/system', async () => {
	const { readable } = await import('svelte/store');
	return { systemInfo: readable({ data: { version: '3.0.4', firmwareVersion: '5.02.C.2.0-1' }, loading: false, error: null }) };
});

import { systemStats } from '$lib/stores/systemStats';
import { updateAvailable } from '$lib/stores/updateAvailable';
import { formatUptimeClock } from '$lib/utils/format';
import type { SystemStats } from '$lib/types/system';
import SystemCard from './SystemCard.svelte';

const stats: SystemStats = {
	cpuPercent: 4.2,
	memTotalKb: 254976,
	memAvailableKb: 117760,
	daemonRssKb: 40755,
	uptimeSec: 71168,
	daemonUptimeSec: 55300,
	model: 'KN-1810',
	cpuHistory: [1, 2, 3],
	memUsedHistoryKb: [130000, 137216],
	rssHistoryKb: [30000, 40000],
};

function stubMedia(matches: boolean) {
	vi.stubGlobal('matchMedia', () => ({ matches, addEventListener: () => {}, removeEventListener: () => {} }));
}

beforeEach(() => {
	stubMedia(false);
	systemStats.set(null);
	updateAvailable.set(false);
});

describe('SystemCard', () => {
	it('три подзаголовка', () => {
		systemStats.set(stats);
		render(SystemCard);
		expect(screen.getByText('Состояние системы')).toBeTruthy();
		expect(screen.getByText('AWG Manager')).toBeTruthy();
		expect(screen.getByText('Устройство')).toBeTruthy();
	});

	it('ОЗУ: процент и МБ', () => {
		systemStats.set(stats);
		render(SystemCard);
		expect(screen.getByText('54% (134 / 249 МБ)')).toBeTruthy();
		expect(screen.getByText('4%')).toBeTruthy();
	});

	it('температура: все три датчика', () => {
		systemStats.set({ ...stats, cpuTempC: 79, wifi24TempC: 70, wifi5TempC: 68 });
		render(SystemCard);
		expect(screen.getByText('ЦП 79 °C · Wi-Fi 2,4 ГГц 70 °C · 5 ГГц 68 °C')).toBeTruthy();
	});

	it('температура: только ЦП', () => {
		systemStats.set({ ...stats, cpuTempC: 79 });
		render(SystemCard);
		expect(screen.getByText('ЦП 79 °C')).toBeTruthy();
	});

	it('температура: нет датчиков — строки нет', () => {
		systemStats.set(stats);
		render(SystemCard);
		expect(screen.queryByText('Температура')).toBeNull();
	});

	it('время работы роутера и панели', () => {
		systemStats.set(stats);
		render(SystemCard);
		expect(screen.getByText(formatUptimeClock(71168))).toBeTruthy();
		expect(screen.getByText(formatUptimeClock(55300))).toBeTruthy();
	});

	it('версия: обновлений нет', () => {
		systemStats.set(stats);
		render(SystemCard);
		expect(screen.getByText('3.0.4')).toBeTruthy();
		expect(screen.getByText('Обновлений нет')).toBeTruthy();
	});

	it('версия: есть обновление — ссылка на вкладку обновлений', () => {
		systemStats.set(stats);
		updateAvailable.set(true);
		render(SystemCard);
		expect(screen.getByRole('link', { name: 'Есть обновление' }).getAttribute('href')).toBe('/settings?tab=updates');
	});

	it('модель и версия ОС', () => {
		systemStats.set(stats);
		render(SystemCard);
		expect(screen.getByText(/KN-1810/)).toBeTruthy();
		expect(screen.getByText('5.02.C.2.0-1')).toBeTruthy();
	});

	it('три мини-истории; у памяти панели max = пик × 1,25', () => {
		systemStats.set(stats);
		render(SystemCard);
		for (const name of ['ЦП', 'ОЗУ', 'Память панели']) {
			expect(screen.getByRole('img', { name })).toBeTruthy();
		}
		// пик 40000 → max 50000 → последний столбик 40000/50000*20 = 16
		const rects = screen.getByRole('img', { name: 'Память панели' }).querySelectorAll('rect');
		expect(rects[rects.length - 1].getAttribute('height')).toBe('16');
	});

	it('ширина мини-истории: 160 на компьютере, 100 на телефоне', () => {
		systemStats.set(stats);
		const { unmount } = render(SystemCard);
		expect(screen.getByRole('img', { name: 'ЦП' }).getAttribute('width')).toBe('160');
		unmount();
		stubMedia(true);
		render(SystemCard);
		expect(screen.getByRole('img', { name: 'ЦП' }).getAttribute('width')).toBe('100');
	});

	it('память панели — по языку интерфейса (запятая в ru)', () => {
		systemStats.set(stats);
		render(SystemCard);
		expect(screen.getByText('39,8 МБ')).toBeTruthy();
	});
});
