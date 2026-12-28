import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import Tabs from './Tabs.svelte';

vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
afterEach(cleanup);

it('a badge with words is read out by them, a number — as it is', () => {
	const tabs = [
		{ id: 'a', label: 'A', badge: 3 },
		{ id: 'b', label: 'B', badge: '!', badgeLabel: 'broken' },
	];
	render(Tabs, { tabs, active: 'a', onchange: () => {} });
	expect(screen.getByRole('button', { name: 'A 3' })).toBeInTheDocument();
	expect(screen.getByRole('button', { name: 'B broken' })).toBeInTheDocument();
	expect(screen.getAllByRole('img').map((x) => x.textContent)).toEqual(['!']);
});

it('the words of a badge in a menu of tabs are read out too', async () => {
	const children = [
		{ id: 'a', label: 'A', badge: '!', badgeLabel: 'broken' },
		{ id: 'b', label: 'B', badge: '?', badgeLabel: 'unknown' },
	];
	render(Tabs, { tabs: [{ id: 'm', label: 'M', children }], active: 'a', onchange: () => {} });
	await fireEvent.click(screen.getByRole('button', { name: 'M A broken' }));
	expect(screen.getByRole('button', { name: 'B unknown' })).toBeInTheDocument();
});
