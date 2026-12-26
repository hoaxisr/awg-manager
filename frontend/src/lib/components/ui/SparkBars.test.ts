import { describe, expect, it } from 'vitest';
import { render } from '@testing-library/svelte';
import SparkBars from './SparkBars.svelte';

const rects = (c: HTMLElement) => [...c.querySelectorAll('rect')];

describe('SparkBars', () => {
	it('3 значения — 3 столбика, последний прижат вправо', () => {
		const { container } = render(SparkBars, { props: { values: [1, 2, 3], max: 4, label: 'cpu' } });
		const r = rects(container);
		expect(r).toHaveLength(3);
		expect(r[2].getAttribute('x')).toBe('158');
		const svg = container.querySelector('svg');
		expect(svg?.getAttribute('role')).toBe('img');
		expect(svg?.getAttribute('aria-label')).toBe('cpu');
		expect(svg?.getAttribute('width')).toBe('160');
		expect(svg?.getAttribute('height')).toBe('20');
	});

	it('60 значений при width 160 — последние 53', () => {
		const values = Array.from({ length: 60 }, (_, i) => i);
		const { container } = render(SparkBars, { props: { values, max: 60, label: 'x' } });
		expect(rects(container)).toHaveLength(53);
	});

	it('нулевое значение — высота 1', () => {
		const { container } = render(SparkBars, { props: { values: [0], max: 10, label: 'x' } });
		expect(rects(container)[0].getAttribute('height')).toBe('1');
	});

	it('max=0 — без деления на ноль, высота 1', () => {
		const { container } = render(SparkBars, { props: { values: [5], max: 0, label: 'x' } });
		expect(rects(container)[0].getAttribute('height')).toBe('1');
	});

	it('высота пропорциональна значению', () => {
		const { container } = render(SparkBars, { props: { values: [5, 10], max: 10, label: 'x' } });
		expect(rects(container).map((r) => r.getAttribute('height'))).toEqual(['10', '20']);
	});

	it('NaN и Infinity — как 0, высота 1', () => {
		const { container } = render(SparkBars, { props: { values: [NaN, Infinity, -Infinity], max: 10, label: 'x' } });
		expect(rects(container).map((r) => r.getAttribute('height'))).toEqual(['1', '1', '1']);
	});
});

describe('SparkBars без данных', () => {
	it('пустой ряд — ни столбиков, ни NaN', () => {
		const { container } = render(SparkBars, { props: { values: [], max: 0, label: 'x' } });
		expect(container.querySelectorAll('rect')).toHaveLength(0);
		expect(container.innerHTML).not.toContain('NaN');
	});
});
