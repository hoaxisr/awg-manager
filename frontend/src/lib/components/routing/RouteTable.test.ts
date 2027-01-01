import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { createRawSnippet, tick } from 'svelte';
import { clicksBack, dragRow, pointer } from '$lib/test-utils/pointer';
import type { RouteRow, RouteWords } from './routeRows';
import RouteTable from './RouteTable.svelte';

const words: RouteWords = {
	what: 'Что',
	where: 'Куда',
	up: (at) => `${at}: выше`,
	down: (at) => `${at}: ниже`,
	moved: ({ at, of }) => `Теперь ${at} из ${of}`,
};
const line = (key: string): RouteRow => ({ key, icons: ['globe'], title: key.toUpperCase(), target: { dot: 'success', title: 'Нидерланды' } });
const ABC = ['a', 'b', 'c'].map(line);

function show(changes: Record<string, unknown> = {}) {
	const onmove = vi.fn();
	const onopen = vi.fn();
	const view = render(RouteTable, { props: { rows: ABC, words, onopen, onmove, ...changes } });
	return { onmove, onopen, ...view };
}
/** Владелец переставляет строку, как страница. */
function live(changes: Record<string, unknown> = {}) {
	let rows = ABC;
	const view = show({
		onmove: (key: string, to: number) => {
			const row = rows.find((r) => r.key === key)!;
			rows = rows.filter((r) => r !== row).toSpliced(to, 0, row);
			void view.rerender({ rows });
		},
		...changes,
	});
	return view;
}
const body = () => screen.getAllByRole('row').slice(1);
const order = () => body().map((r) => r.querySelector('.kv-link')!.textContent);
const arrow = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const arrows = () => [...document.querySelectorAll<HTMLButtonElement>('.move button')].map((b) => b.disabled);
const settled = async () => {
	await tick();
	await tick();
};

afterEach(() => {
	cleanup();
	return clicksBack();
});

describe('route table', () => {
	it('arrows move by one, at the edge there is nowhere to go; focus and words follow the row', async () => {
		live();
		expect(arrows()).toEqual([true, false, false, false, false, true]);
		await fireEvent.click(arrow('1: ниже'));
		await settled();
		expect(order()).toEqual(['B', 'A', 'C']);
		expect(document.activeElement).toBe(arrow('2: ниже'));
		expect(screen.getByText('Теперь 2 из 3')).toBeTruthy();
	});

	it.each([
		[0, 2, 'after', 'a', 2],
		[0, 2, 'before', 'a', 1],
		[2, 0, 'before', 'c', 0],
		[2, 0, 'after', 'c', 1],
	] as const)('row %i dropped at row %i, %s: %s goes to %i', async (from, to, edge, key, place) => {
		const { onmove } = show();
		dragRow(body(), from, to, edge);
		await settled();
		expect(onmove.mock.calls).toEqual([[key, place]]);
	});

	it('a dragged row lands and is told; dropped where it was, it moves nothing', async () => {
		live();
		dragRow(body(), 0, 0, 'before');
		await settled();
		expect([order(), screen.queryByText(/Теперь/)]).toEqual([['A', 'B', 'C'], null]);
		dragRow(body(), 0, 2, 'after');
		await settled();
		expect(order()).toEqual(['B', 'C', 'A']);
		expect(screen.getByText('Теперь 3 из 3')).toBeTruthy();
	});

	it('only the handle drags: elsewhere a finger scrolls the page', () => {
		const { onmove } = show();
		dragRow(body(), 0, 1, 'after', false);
		// Место вставки — строка во всю ширину таблицы.
		const slot = document.querySelector<HTMLTableRowElement>('.awgm-dnd-slot')!;
		expect([slot.tagName, slot.cells[0].colSpan, slot.previousElementSibling]).toEqual(['TR', 4, body()[1]]);
		const chip = document.querySelector('.awgm-dnd-chip')!;
		expect([chip.textContent, chip.querySelectorAll('circle').length]).toEqual(['A', 6]);
		pointer(window, 'pointercancel', 10, 60);
		expect(document.querySelector('.awgm-dnd-slot')).toBeNull();

		pointer(body()[0].querySelector('.what')!, 'pointerdown', 10, 20);
		pointer(window, 'pointermove', 10, 75);
		expect(document.querySelector('.awgm-dnd-slot')).toBeNull();
		pointer(window, 'pointerup', 10, 75);
		expect(onmove).not.toHaveBeenCalled();
	});

	it('read only: neither the order nor the ticks change, rows still open', async () => {
		const { onopen } = show({ readonly: true, pick: { chosen: new Set(['b']), onpick: vi.fn() } });
		expect(arrows()).toEqual([true, true, true, true, true, true]);
		expect(document.querySelector('.awgm-dnd-handle')).toBeNull();
		expect(screen.getAllByRole<HTMLInputElement>('checkbox').map((x) => [x.disabled, x.checked])).toEqual([[true, false], [true, true], [true, false]]);
		await fireEvent.click(arrow('B'));
		expect(onopen.mock.calls).toEqual([['b']]);
	});

	it('without an order there is nothing to move, and a single row has nowhere to go', () => {
		show({ onmove: undefined });
		expect([arrows(), document.querySelector('.awgm-dnd-handle')]).toEqual([[], null]);
		cleanup();
		show({ rows: [line('a')] });
		expect([arrows(), document.querySelector('.awgm-dnd-handle')]).toEqual([[true, true], null]);
	});

	it('picking: a tick stands in place of the number', async () => {
		const onpick = vi.fn();
		const { rerender } = show();
		const first = () => body().map((r) => r.querySelector('td')!.textContent!.trim());
		expect(first()).toEqual(['1', '2', '3']);
		await rerender({ pick: { chosen: new Set(['b']), onpick } });
		expect(first()).toEqual(['A', 'B', 'C']);
		expect(screen.getAllByRole<HTMLInputElement>('checkbox').map((x) => x.checked)).toEqual([false, true, false]);
		await fireEvent.click(screen.getByRole('checkbox', { name: 'A' }));
		await fireEvent.click(screen.getByRole('checkbox', { name: 'B' }));
		expect(onpick.mock.calls).toEqual([['a', true], ['b', false]]);
	});

	it('the tail is in every row and the words of a row are where they belong', () => {
		const tail = createRawSnippet<[RouteRow]>((row) => ({ render: () => `<i>${row().key}</i>` }));
		const rows: RouteRow[] = [
			{ ...line('a'), note: '2 списка', bad: 'Плохой адрес', target: { icon: 'ban', dot: 'warning', title: 'Финляндия', note: 'Запасной', warn: true } },
			{ ...line('b'), off: true },
		];
		show({ rows, tail });
		expect([...document.querySelectorAll('td.tail i')].map((x) => x.textContent)).toEqual(['a', 'b']);
		expect([...body()[0].querySelectorAll('small')].map((x) => [x.textContent, x.classList.contains('bad'), x.classList.contains('warn')])).toEqual([
			['2 списка', false, false],
			['Плохой адрес', true, false],
			['Запасной', false, true],
		]);
		expect(body()[0].querySelector('.where [data-icon="ban"]')).not.toBeNull();
		expect(body().map((r) => r.querySelectorAll('.cell.off').length)).toEqual([0, 2]);
	});

	// Мутации: ссылка без `onopen`; номер по порядку вместо `n`.
	it('without onopen a title is plain text, and `n` is the number shown', () => {
		show({ onopen: undefined, rows: [{ ...line('a'), n: 4 }] });
		expect(screen.queryByRole('button', { name: 'A' })).toBeNull();
		expect(screen.getByText('A').tagName).toBe('SPAN');
		expect(screen.getByRole('cell', { name: '4' })).toBeTruthy();
		expect(screen.getByRole('button', { name: words.up(4) })).toBeTruthy();
	});
});
