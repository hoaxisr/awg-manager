import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { NOW, auto } from './rows.test-helper';
import SwapHistory from './SwapHistory.svelte';

const swap = { at: NOW, auto: true, cause: 'no_link' as const, oldEndpoint: '1.1.1.1:2408', newEndpoint: '2.2.2.2:500', oldColo: 'HEL', colo: '', pingMs: 41, verdict: 'works' as const };
const show = (total: number, over = {}) =>
	render(SwapHistory, { props: { auto: auto({ total, swaps: [swap] }), colo: 'HEL', endpoint: '1.1.1.1:2408', unchecked: false, locale: 'ru', onclose: () => {}, ...over } });

afterEach(cleanup);

describe('SwapHistory', () => {
	it('shows a swap in a row, the address of an unknown place is muted', () => {
		show(1);
		const cells = [...document.querySelectorAll('tbody td')].map((td) => td.textContent?.replace(/\s+/g, ' ').trim());
		expect(cells.slice(1)).toEqual(['Хельсинки → 2.2.2.2', 'Не отвечал', 'Работает, 41 мс']);
		expect(screen.getByText('2.2.2.2').className).toContain('kv-muted');
		expect(document.body.textContent).not.toContain('Показаны последние');
	});

	it('marks the swap that brought a new key', () => {
		const why = (newKey?: boolean) => {
			show(1, { auto: auto({ total: 1, swaps: [{ ...swap, newKey }] }) });
			const text = document.querySelectorAll('tbody td')[2].textContent?.replace(/\s+/g, ' ').trim();
			cleanup();
			return text;
		};
		expect(why(true)).toBe('Не отвечал Cloudflare не принял прежний ключ, получен новый');
		expect(why()).toBe('Не отвечал');
	});

	it('says how many swaps are not listed', () => {
		const note = () => document.querySelector('p.kv-muted')?.textContent;
		show(45);
		expect(note()).toBe('Показана последняя 1 смена из 45.');
		cleanup();
		const list = (n: number) => ({ auto: auto({ total: 45, swaps: Array(n).fill(swap) }) });
		show(45, list(2));
		expect(note()).toBe('Показаны последние 2 смены из 45.');
		cleanup();
		show(45, list(5));
		expect(note()).toBe('Показаны последние 5 смен из 45.');
	});

	it('an empty search long ago has no server name', () => {
		const lastAttempt = { at: NOW - 86400, result: 'empty' as const, errorCode: '' };
		show(45, { auto: auto({ total: 45, swaps: [swap], lastAttempt }) });
		const last = document.querySelector('tbody tr:last-child')!;
		expect(last.textContent).toContain('Другой не нашёлся');
		expect(last.querySelectorAll('td')[1].textContent?.trim()).toBe('—');
	});
});
