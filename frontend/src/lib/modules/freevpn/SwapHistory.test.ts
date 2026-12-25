import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { NOW, auto } from './rows.test-helper';
import SwapHistory from './SwapHistory.svelte';

const swap = { at: NOW, auto: true, cause: 'no_link' as const, oldEndpoint: '1.1.1.1:2408', newEndpoint: '2.2.2.2:500', oldColo: 'HEL', colo: '', pingMs: 41, verdict: 'works' as const };
const show = (total: number) =>
	render(SwapHistory, { props: { auto: auto({ total, swaps: [swap] }), colo: 'HEL', endpoint: '1.1.1.1:2408', locale: 'ru', onclose: () => {} } });

afterEach(cleanup);

describe('SwapHistory', () => {
	it('shows a swap in a row, the address of an unknown place is muted', () => {
		show(1);
		const cells = [...document.querySelectorAll('tbody td')].map((td) => td.textContent?.replace(/\s+/g, ' ').trim());
		expect(cells.slice(1)).toEqual(['Хельсинки → 2.2.2.2', 'Не отвечал', 'Работает, 41 мс']);
		expect(screen.getByText('2.2.2.2').className).toContain('kv-muted');
		expect(document.body.textContent).not.toContain('Показаны последние');
	});

	it('says how many swaps are not listed', () => {
		show(45);
		expect(document.body.textContent).toContain('Показаны последние 1 из 45.');
	});
});
