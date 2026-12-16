import { describe, expect, it } from 'vitest';
import { render } from '@testing-library/svelte';
import NdwIcon from './NdwIcon.svelte';

describe('NdwIcon', () => {
	it('рисует svg выбранной иконки с currentColor', () => {
		const { container } = render(NdwIcon, { props: { name: 'globe' } });
		const svg = container.querySelector('svg');
		expect(svg).toBeTruthy();
		for (const el of container.querySelectorAll('[fill], [stroke]')) {
			for (const attr of ['fill', 'stroke']) {
				const v = el.getAttribute(attr);
				if (v !== null) expect(['none', 'currentColor']).toContain(v);
			}
		}
		expect(svg?.getAttribute('viewBox')).toBe('0 0 24 24');
		const { container: small } = render(NdwIcon, { props: { name: 'globe', size: 16 } });
		expect(small.querySelector('svg')?.getAttribute('viewBox')).not.toBe('0 0 24 24');
	});

	it('две одинаковые иконки не делят id внутри svg', () => {
		const a = render(NdwIcon, { props: { name: 'left_narrow' } }).container;
		const b = render(NdwIcon, { props: { name: 'left_narrow' } }).container;
		const ids = (c: HTMLElement) => [...c.querySelectorAll('[id]')].map((e) => e.id);
		expect(ids(a).length).toBeGreaterThan(0);
		expect(ids(a).filter((id) => ids(b).includes(id))).toEqual([]);
		const ref = a.querySelector('use')?.getAttribute('xlink:href')?.slice(1);
		expect(ids(a)).toContain(ref);
	});
});
