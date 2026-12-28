import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import ServiceTiles from './ServiceTiles.svelte';

const items = [
	{ id: 'youtube', icon: 'youtube', title: 'YouTube' },
	{ id: 'netflix', icon: 'netflix', title: 'Netflix' },
	{ id: 'ads', icon: 'ban', title: 'Реклама' },
];
function show(chosen: string[] = []) {
	const onchange = vi.fn();
	return { onchange, ...render(ServiceTiles, { props: { items, chosen, onchange, searchLabel: 'Найти сервис' } }) };
}
const tiles = () => screen.queryAllByRole<HTMLInputElement>('checkbox').map((x) => [document.getElementById(x.getAttribute('aria-labelledby')!)!.textContent, x.checked]);
const find = (value: string) => fireEvent.input(screen.getByRole('searchbox', { name: 'Найти сервис' }), { target: { value } });

afterEach(cleanup);

describe('service tiles', () => {
	it('the chosen ones are checked', () => {
		show(['netflix']);
		expect(tiles()).toEqual([['YouTube', false], ['Netflix', true], ['Реклама', false]]);
		expect([...document.querySelectorAll('[data-icon]')].map((x) => x.getAttribute('data-icon'))).toEqual(['youtube', 'netflix', 'ban']);
	});

	it('a tile is a checkbox the keyboard reaches: the choice is added to the end or taken out', async () => {
		const { onchange } = show(['netflix']);
		const box = screen.getByRole('checkbox', { name: 'YouTube' });
		box.focus();
		expect(document.activeElement).toBe(box);
		await fireEvent.click(box);
		await fireEvent.click(screen.getByRole('checkbox', { name: 'Netflix' }));
		expect(onchange.mock.calls).toEqual([[['netflix', 'youtube']], [[]]]);
	});

	it('the search narrows by title and id, and what it hides stays chosen', async () => {
		const { onchange } = show(['netflix']);
		await find('рекл');
		expect(tiles()).toEqual([['Реклама', false]]);
		await fireEvent.click(screen.getByRole('checkbox', { name: 'Реклама' }));
		expect(onchange.mock.calls).toEqual([[['netflix', 'ads']]]);
		await find('ADS');
		expect(tiles().map(([title]) => title)).toEqual(['Реклама']);
		await find('нет такого');
		expect([tiles(), screen.getByRole('status').textContent]).toEqual([[], 'Ничего не нашлось']);
	});
});
