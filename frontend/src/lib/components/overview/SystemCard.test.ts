import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';

const stats = vi.fn();
vi.mock('$lib/api/events', async () => (await import('$lib/stores/fakeStream')).eventsMock);
vi.mock('$lib/api/system', () => ({ getSystemStats: () => stats() }));
vi.mock('$lib/api/tunnels', () => ({ system: async () => ({ version: '3.0.0', model: 'KN-1810', firmware: '5.2.2' }) }));

import SystemCard from './SystemCard.svelte';

const full = {
	cpuPercent: 4,
	memTotalKb: 254976,
	memAvailableKb: 117760,
	rssKb: 40755,
	uptimeSec: 71168,
	coreUptimeSec: 55300,
	history: { cpu: [1, 2, 3], memUsedKb: [130000, 137216], rssKb: [30000, 40000] },
};

beforeEach(() => stats.mockReset());

describe('SystemCard', () => {
	it('замеры, датчики по наличию, версия — ссылкой на обновления', async () => {
		stats.mockResolvedValue({ ...full, cpuTempC: 61, wifi5TempC: 63 });
		render(SystemCard);
		expect(await screen.findByText('54% (134 / 249 МБ)')).toBeTruthy();
		expect(screen.getByText('4%')).toBeTruthy();
		expect(screen.getByText('ЦП 61 °C · 5 ГГц 63 °C')).toBeTruthy();
		expect(screen.getByText('39,8 МБ')).toBeTruthy();
		expect(screen.getByRole('link', { name: '3.0.0' }).getAttribute('href')).toBe('/updates');
		// Память панели: пик 40000 → максимум 50000 → столбик 16 из 20.
		const bars = screen.getByRole('img', { name: 'Память панели' }).querySelectorAll('rect');
		expect(bars[bars.length - 1].getAttribute('height')).toBe('16');
	});

	// Мутация: ноль градусов вместо отсутствия строки.
	it('нет датчика — нет строки', async () => {
		stats.mockResolvedValue(full);
		render(SystemCard);
		await screen.findByText('4%');
		expect(screen.queryByText('Температура')).toBeNull();
	});

	// Мутация: пустая карточка или нули без замера.
	it('нет замера — прочерки, модель и версия видны', async () => {
		stats.mockResolvedValue(null);
		render(SystemCard);
		expect(await screen.findByText('KN-1810')).toBeTruthy();
		expect(screen.getByText('5.2.2')).toBeTruthy();
		expect(screen.getByText('3.0.0')).toBeTruthy();
		expect(screen.getAllByText('—')).toHaveLength(5);
	});
});
