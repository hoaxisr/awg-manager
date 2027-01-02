import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, expect, it, vi } from 'vitest';
import Tabs from './Tabs.svelte';

/** Ширина строки; без неё помещается всё. */
let row = 0;
/** Сменился размер у того, за чем следят. */
let resized: Record<string, () => void> = {};
vi.stubGlobal(
	'ResizeObserver',
	class {
		constructor(private seen: (entries: unknown[]) => void) {}
		observe(target: Element) {
			const fire = () => this.seen([{ target, contentRect: { width: row } }]);
			resized[target.classList[0]] = fire;
			fire();
		}
		disconnect() {}
	},
);
afterEach(() => {
	cleanup();
	row = 0;
	resized = {};
	vi.restoreAllMocks();
});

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

it('the words of a tab that does not fit are at the button that shows it', () => {
	row = 170;
	vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue({ width: 80 } as DOMRect);
	const tabs = (label?: string) => [
		{ id: 'a', label: 'A', badge: 1 },
		{ id: 'b', label: 'B', badge: 2 },
		{ id: 'c', label: 'C', badge: '!', badgeLabel: label },
	];
	const view = render(Tabs, { tabs: tabs('broken'), active: 'a', onchange: () => {} });
	expect(screen.getByRole('button', { name: '+2 broken' })).toBeInTheDocument();
	view.unmount();
	render(Tabs, { tabs: tabs(), active: 'a', onchange: () => {} });
	expect(screen.getByRole('button', { name: '+2' })).toBeInTheDocument();
});

it('says which tab is chosen, in the copy for measuring too, and what the «+N» button opens', async () => {
	row = 170;
	vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue({ width: 80 } as DOMRect);
	const tabs = ['a', 'b', 'c'].map((id) => ({ id, label: id.toUpperCase() }));
	const { container } = render(Tabs, { tabs, active: 'a', onchange: () => {} });
	const current = [...container.querySelectorAll('[aria-current]')];
	expect(current.map((x) => [x.textContent?.trim(), x.getAttribute('aria-current')])).toEqual([['A', 'true']]);
	const more = screen.getByRole('button', { name: '+2' });
	expect([more.getAttribute('aria-haspopup'), more.getAttribute('aria-expanded')]).toEqual(['menu', 'false']);
	await fireEvent.click(more);
	expect(more.getAttribute('aria-expanded')).toBe('true');
});

it('measures again when the tabs themselves grow: the font comes after the first measuring', async () => {
	row = 170;
	const width = vi.spyOn(Element.prototype, 'getBoundingClientRect').mockReturnValue({ width: 50 } as DOMRect);
	render(Tabs, { tabs: ['a', 'b', 'c'].map((id) => ({ id, label: id })), active: 'a', onchange: () => {} });
	expect(screen.queryByRole('button', { name: '+2' })).toBeNull();
	width.mockReturnValue({ width: 80 } as DOMRect);
	resized['measure-row']();
	expect(await screen.findByRole('button', { name: '+2' })).toBeInTheDocument();
});
