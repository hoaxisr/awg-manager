import { describe, expect, it } from 'vitest';
import { render } from '@testing-library/svelte';
import TrafficChart from './TrafficChart.svelte';

// 125000 байт/с = 1 Мбит/с.
const rx = [0, 125000, 250000, 125000];
const tx = [0, 12500, 25000, 12500];

describe('TrafficChart', () => {
	it('линии ломаные: в d нет кривых Безье', () => {
		const { container } = render(TrafficChart, { rxRates: rx, txRates: tx });
		const ds = [...container.querySelectorAll('path')].map((p) => p.getAttribute('d') ?? '');
		expect(ds.length).toBe(4);
		for (const d of ds) expect(d).not.toMatch(/[CQ]/);
	});

	it('пунктирная рамка 2/2 и сплошная база', () => {
		const { container } = render(TrafficChart, { rxRates: rx, txRates: tx });
		expect(container.querySelector('rect[stroke-dasharray="2 2"]')).not.toBeNull();
		expect(container.querySelector('line.baseline')).not.toBeNull();
	});

	it('максимум шкалы — 1/2/5 × 10ⁿ не ниже пика, сверху справа', () => {
		// пик 2 Мбит/с → ровно 2
		const { container } = render(TrafficChart, { rxRates: rx, txRates: tx });
		expect(container.querySelector('.max-rate')?.textContent).toBe('2 Мбит/с');
	});

	it('пик 2.1 Мбит/с округляется вверх до 5', () => {
		const { container } = render(TrafficChart, { rxRates: [0, 262500], txRates: [0, 0] });
		expect(container.querySelector('.max-rate')?.textContent).toBe('5 Мбит/с');
	});

	it('легенда с текущими значениями и подписи времени в углах', () => {
		const { container } = render(TrafficChart, {
			rxRates: rx,
			txRates: tx,
			startLabel: '14:19:05',
			endLabel: '14:22:14'
		});
		const legend = container.querySelector('.chart-legend')?.textContent ?? '';
		expect(legend).toContain('Приём: 1 Мбит/с');
		expect(legend).toContain('Отдача: 100 Кбит/с');
		expect(container.querySelector('.t-start')?.textContent).toBe('14:19:05');
		expect(container.querySelector('.t-end')?.textContent).toBe('14:22:14');
	});

	it('текущие значения из пропсов важнее последней точки ряда', () => {
		const { container } = render(TrafficChart, { rxRates: rx, txRates: tx, currentRx: 0, currentTx: 125000 });
		const legend = container.querySelector('.chart-legend')?.textContent ?? '';
		expect(legend).toContain('Приём: 0 бит/с');
		expect(legend).toContain('Отдача: 1 Мбит/с');
	});

	it('цвета линий и легенды — токены --tc-rx/--tc-tx', () => {
		const { container } = render(TrafficChart, { rxRates: rx, txRates: tx });
		const strokes = [...container.querySelectorAll('path[stroke]')].map((p) => p.getAttribute('stroke'));
		expect(strokes).toEqual(['var(--tc-rx)', 'var(--tc-tx)']);
	});
});
