import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';

const stats = vi.fn();
vi.mock('$lib/api/events', async () => (await import('$lib/stores/fakeStream')).eventsMock);
vi.mock('$lib/api/system', () => ({ getSystemStats: () => stats() }));
// `shoes` в списке ещё нет — строка под своим именем.
vi.mock(import('$lib/api/coreModules'), async (original) => ({
	...(await original()),
	listModules: async () => [{ name: 'firc', title: { ru: 'Обход FIRC', en: 'FIRC' } }] as never,
}));
vi.mock('$lib/api/tunnels', () => ({ system: async () => ({ version: '3.0.0', model: 'KN-1810', firmware: '5.2.2' }) }));

import { systemStats } from '$lib/stores/systemStats.svelte';
import SystemCard from './SystemCard.svelte';

const full = {
	cpuPercent: 4,
	memTotalKb: 254976,
	memAvailableKb: 117760,
	rssKb: 40755,
	totalKb: 107110,
	modules: [
		{ name: 'shoes', rssKb: 10445 },
		{ name: 'firc', rssKb: 55910 },
	],
	uptimeSec: 71168,
	coreUptimeSec: 55300,
	history: { cpu: [1, 2, 3], memUsedKb: [130000, 137216], totalKb: [30000, 40000] },
};

beforeEach(() => {
	stats.mockReset();
	systemStats.set(null);
});

/** Строки памяти по порядку: имя, число, ширина полосы. */
const parts = (root: HTMLElement) =>
	[...root.querySelectorAll('.part')].map((row) => [
		row.querySelector('.name')!.textContent,
		row.querySelector('.val')!.textContent,
		row.querySelector('i')!.style.width,
	]);

describe('SystemCard', () => {
	it('замеры, версия — ссылкой на обновления, память — сумма с графиком', async () => {
		stats.mockResolvedValue(full);
		render(SystemCard);
		expect(await screen.findByText('54% (134 / 249 МБ)')).toBeTruthy();
		expect(screen.getByText('4%')).toBeTruthy();
		expect(screen.getByText('104,6 МБ')).toBeTruthy();
		expect(screen.getByRole('link', { name: '3.0.0' }).getAttribute('href')).toBe('/updates');
		// Пик 40000 → максимум 50000 → столбик 16 из 20.
		const bars = screen.getByRole('img', { name: 'Память' }).querySelectorAll('rect');
		expect(bars[bars.length - 1].getAttribute('height')).toBe('16');
	});

	// Мутации: порядок из тела; полоса от суммы; имя модуля вместо заголовка; пустая строка без него.
	it('память по частям: по убыванию, заголовком компонента, полоса от наибольшего', async () => {
		stats.mockResolvedValue(full);
		const { container } = render(SystemCard);
		await screen.findByText('Обход FIRC');
		expect(parts(container)).toEqual([
			['Обход FIRC', '54,6 МБ', '100%'],
			['Панель', '39,8 МБ', `${(40755 / 55910) * 100}%`],
			['shoes', '10,2 МБ', `${(10445 / 55910) * 100}%`],
		]);
	});

	// Мутации: ноль вместо непрочитанного; без наименьшей ширины.
	it('непрочитанное — прочерк и пустая полоса, крошечное видно', async () => {
		stats.mockResolvedValue({ ...full, totalKb: undefined, modules: [{ name: 'firc' }, { name: 'shoes', rssKb: 1 }] });
		const { container } = render(SystemCard);
		await screen.findByText('Обход FIRC');
		expect(parts(container)).toEqual([
			['Панель', '39,8 МБ', '100%'],
			['shoes', '0,0 МБ', '2%'],
			['Обход FIRC', '—', '0%'],
		]);
		expect(screen.queryByText('104,6 МБ')).toBeNull();
	});

	// Мутации: строка без датчика; порог `>`; значение не прижато; цвет без числа.
	it('температура: строка на датчик, от 90 красным, за краем — к краю', async () => {
		stats.mockResolvedValue({ ...full, cpuTempC: 89, wifi5TempC: 90 });
		const { unmount } = render(SystemCard);
		expect(await screen.findByText('Температура')).toBeTruthy();
		expect(screen.getAllByRole('meter').map((e) => e.getAttribute('aria-label'))).toEqual(['Процессор', 'Wi-Fi 5 ГГц']);
		expect(screen.getByText('89 °C').classList.contains('hot')).toBe(false);
		expect(screen.getByText('90 °C').classList.contains('hot')).toBe(true);
		unmount();

		stats.mockResolvedValue({ ...full, cpuTempC: 125, wifi24TempC: 12 });
		systemStats.set(null);
		render(SystemCard);
		const [hot, cold] = await screen.findAllByRole('meter');
		const state = (e: HTMLElement) => [e.getAttribute('aria-valuemin'), e.getAttribute('aria-valuenow'), e.getAttribute('aria-valuemax'), e.getAttribute('aria-valuetext'), e.querySelector('i')!.style.left];
		expect(state(hot)).toEqual(['30', '110', '110', '125 °C', '100%']);
		expect(state(cold)).toEqual(['30', '30', '110', '12 °C', '0%']);
	});

	// Мутация: пустой раздел без датчиков.
	it('нет датчиков — нет раздела', async () => {
		stats.mockResolvedValue(full);
		render(SystemCard);
		await screen.findByText('4%');
		expect(screen.queryByText('Температура')).toBeNull();
		expect(screen.queryByRole('meter')).toBeNull();
	});

	// Мутация: пустая карточка или нули без замера.
	it('нет замера — прочерки, модель и версия видны', async () => {
		stats.mockResolvedValue(null);
		const { container } = render(SystemCard);
		expect(await screen.findByText('KN-1810')).toBeTruthy();
		expect(screen.getByText('5.2.2')).toBeTruthy();
		expect(screen.getByText('3.0.0')).toBeTruthy();
		expect(screen.getAllByText('—')).toHaveLength(5);
		expect(parts(container)).toEqual([]);
	});
});
