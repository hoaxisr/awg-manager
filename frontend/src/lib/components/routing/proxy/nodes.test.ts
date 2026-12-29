import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import NodesCard, { type NodeItem } from './NodesCard.svelte';

afterEach(cleanup);

const node = (i: number, over: Partial<NodeItem> = {}): NodeItem => ({ key: `k${i}`, flag: null, name: `узел ${i}`, dot: 'muted', state: '', on: true, ...over });
const show = (rows: NodeItem[]) => render(NodesCard, { rows, search: true, onprobe: vi.fn(), ontoggle: vi.fn() });
const keys = () => [...document.querySelectorAll('tr[data-node]')].map((r) => r.getAttribute('data-node'));
const first = (n: number) => Array.from({ length: n }, (_, i) => `k${i}`);

describe('длинный список узлов', () => {
	// Мутации: сворачивать 12; спрятать работающий или выбранный; не разворачивать; искать только по видимым.
	it('shows ten, the working and the picked one; all on request and in search', async () => {
		const rows = Array.from({ length: 20 }, (_, i) => node(i, i === 14 ? { carries: true } : i === 17 ? { picked: true } : {}));
		show(rows);
		expect(keys()).toEqual([...first(10), 'k14', 'k17']);
		await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'узел 19' } });
		expect(keys()).toEqual(['k19']);
		expect(screen.queryByRole('button', { name: m.m_proxy_show_all({ count: 20 }) })).toBeNull();
		await fireEvent.input(screen.getByRole('searchbox'), { target: { value: '' } });
		await fireEvent.click(screen.getByRole('button', { name: m.m_proxy_show_all({ count: 20 }) }));
		expect(keys()).toEqual(first(20));
		await fireEvent.click(screen.getByRole('button', { name: m.m_proxy_show_less() }));
		expect(keys()).toHaveLength(12);
	});

	it('a list of twelve is shown whole', () => {
		show(Array.from({ length: 12 }, (_, i) => node(i)));
		expect(keys()).toHaveLength(12);
		expect(screen.queryByRole('button', { name: m.m_proxy_show_all({ count: 12 }) })).toBeNull();
	});
});
