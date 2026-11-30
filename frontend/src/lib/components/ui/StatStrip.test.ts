import { afterEach, describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import { compile } from 'svelte/compiler';
import { cleanup, render } from '@testing-library/svelte';
import StatStrip from './StatStrip.svelte';

afterEach(() => {
	cleanup();
});

describe('StatStrip', () => {
	it('компилирует :has(:nth-child(...)) без скоупинга Svelte для snippet-детей и сбрасывает правую границу чётных ячеек на мобильном', () => {
		const source = readFileSync('src/lib/components/ui/StatStrip.svelte', 'utf8');
		const compiled = compile(source, { filename: 'StatStrip.svelte' });

		expect(compiled.warnings).toHaveLength(0);
		const css = compiled.css?.code ?? '';
		expect(css).not.toMatch(/:has\([^)]*:where\(\.svelte-/);
		expect(css).toContain(':has(> :nth-child(5))');
		expect(css).toContain(':has(> :nth-child(4):last-child)');
		expect(css).toContain(':has(> :nth-child(2))');

		const mobileSection = css.slice(css.indexOf('@media (max-width: 600px)'));
		expect(mobileSection).toMatch(
			/:has\(>\s*:nth-child\(2\)\)\s*>\s*:nth-child\(even\)\s*\{[^}]*border-right:\s*none/,
		);
	});

	it('рендерит заданное число ячеек статистики для 1 и 4 элементов', () => {
		const single = render(StatStrip, {
			props: {
				stats: [{ value: '1', label: 'One' }],
			},
		});
		expect(single.container.querySelectorAll('.strip > .stat-cell')).toHaveLength(1);
		single.unmount();

		const quad = render(StatStrip, {
			props: {
				stats: [
					{ value: '1', label: 'A' },
					{ value: '2', label: 'B' },
					{ value: '3', label: 'C' },
					{ value: '4', label: 'D' },
				],
			},
		});
		expect(quad.container.querySelectorAll('.strip > .stat-cell')).toHaveLength(4);
	});
});
