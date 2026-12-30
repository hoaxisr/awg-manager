import { beforeEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import { get } from 'svelte/store';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { overviewOrder } from './cardOrder';
import Host from './OverviewGridHost.svelte';
import { pointer, rect } from '$lib/test-utils/pointer';

const HANDLE = '[aria-label="Переместить карточку"]';
const order = () => [...document.querySelectorAll('[data-card-id]')].map((e) => e.getAttribute('data-card-id'));
const cols = () => [...document.querySelectorAll('.ov-col')].map((c) => [...c.querySelectorAll('[data-card-id]')].map((e) => e.getAttribute('data-card-id')));
const handleOf = (id: string) => document.querySelector(`[data-card-id="${id}"] ${HANDLE}`) as HTMLElement;

function stubMedia(matches: boolean) {
	vi.stubGlobal('matchMedia', () => ({ matches, addEventListener: () => {}, removeEventListener: () => {} }));
}

function rectAt(el: Element, left: number, top: number, height: number): void {
	el.getBoundingClientRect = () => rect(left, top, 300, height);
}

function placeAt(id: string, top: number): void {
	rectAt(document.querySelector(`[data-card-id="${id}"]`)!, 0, top, 200);
}

beforeEach(() => {
	stubMedia(false);
	localStorage.clear();
	overviewOrder.reset(['tunnels', 'traffic', 'system', 'routing']);
});

describe('OverviewGrid', () => {
	it('заголовок — h2-ссылка на раздел, кнопки «Действия» нет', () => {
		render(Host);
		expect(screen.getByRole('heading', { level: 2, name: 'system' })).toBeTruthy();
		expect(screen.getByRole('link', { name: 'system' }).getAttribute('href')).toBe('/system');
		expect(screen.queryByText('Действия')).toBeNull();
		expect(document.querySelector('[aria-haspopup="menu"]')).toBeNull();
	});

	it('компьютер: две колонки по сохранённому порядку', () => {
		render(Host);
		expect(cols()).toEqual([['tunnels', 'traffic'], ['system', 'routing']]);
	});

	it('телефон: одна колонка — левая, затем правая', () => {
		stubMedia(true);
		render(Host);
		expect(cols()).toEqual([['tunnels', 'traffic', 'system', 'routing']]);
	});

	it('ручка — один элемент role=button без HTML5 drag, стрелки в aria-keyshortcuts', () => {
		render(Host);
		const handle = handleOf('tunnels');
		expect(handle.getAttribute('role')).toBe('button');
		expect(handle.getAttribute('tabindex')).toBe('0');
		expect(handle.getAttribute('aria-keyshortcuts')).toBe('ArrowUp ArrowDown ArrowLeft ArrowRight');
		expect(document.querySelector('[draggable="true"]')).toBeNull();
		expect(handle.querySelector('button')).toBeNull();
		expect(document.querySelectorAll('.ov-card button').length).toBe(0);
	});

	it('ArrowDown на ручке — ниже в своей колонке', async () => {
		render(Host);
		await fireEvent.keyDown(handleOf('tunnels'), { key: 'ArrowDown' });
		expect(cols()).toEqual([['traffic', 'tunnels'], ['system', 'routing']]);
	});

	it('ArrowUp на ручке — выше в своей колонке', async () => {
		render(Host);
		await fireEvent.keyDown(handleOf('traffic'), { key: 'ArrowUp' });
		expect(cols()).toEqual([['traffic', 'tunnels'], ['system', 'routing']]);
	});

	it('ArrowRight переносит в соседнюю колонку, фокус на ручке той же карточки', async () => {
		render(Host);
		handleOf('traffic').focus();
		await fireEvent.keyDown(handleOf('traffic'), { key: 'ArrowRight' });
		await tick();
		expect(cols()).toEqual([['tunnels'], ['system', 'traffic', 'routing']]);
		expect(document.activeElement).toBe(handleOf('traffic'));
		await fireEvent.keyDown(handleOf('traffic'), { key: 'ArrowLeft' });
		await tick();
		expect(cols()).toEqual([['tunnels', 'traffic'], ['system', 'routing']]);
		expect(document.activeElement).toBe(handleOf('traffic'));
	});

	it('перетаскивание за ручку на верхнюю половину карточки другой колонки — перед ней', async () => {
		render(Host);
		placeAt('tunnels', 0);
		placeAt('routing', 300);
		pointer(handleOf('routing'), 'pointerdown', 10, 310);
		pointer(window, 'pointermove', 10, 330);
		expect(document.querySelector('.awgm-dnd-chip')?.textContent).toBe('routing');
		pointer(window, 'pointermove', 50, 50);
		pointer(window, 'pointerup', 50, 50);
		await tick();
		expect(get(overviewOrder)).toEqual({ left: ['routing', 'tunnels', 'traffic'], right: ['system'] });
		expect(cols()).toEqual([['routing', 'tunnels', 'traffic'], ['system']]);
	});

	it('ниже карточек колонки — в её конец; начало перетаскивания ничего не вставляет в колонки', async () => {
		render(Host);
		const [left, right] = [...document.querySelectorAll('.ov-col')];
		rectAt(left, 0, 0, 600);
		rectAt(right, 320, 0, 600);
		placeAt('tunnels', 0);
		placeAt('traffic', 216);
		rectAt(document.querySelector('[data-card-id="system"]')!, 320, 0, 200);
		rectAt(document.querySelector('[data-card-id="routing"]')!, 320, 216, 200);
		const before = [left.children.length, right.children.length];
		pointer(handleOf('tunnels'), 'pointerdown', 10, 10);
		pointer(window, 'pointermove', 10, 30);
		expect([left.children.length, right.children.length]).toEqual(before);
		expect(document.querySelector('.ov-tail')).toBeNull();
		pointer(window, 'pointermove', 400, 300);
		expect(right.lastElementChild?.classList.contains('awgm-dnd-slot')).toBe(false);
		pointer(window, 'pointermove', 400, 500);
		expect(right.lastElementChild?.classList.contains('awgm-dnd-slot')).toBe(true);
		pointer(window, 'pointerup', 400, 500);
		await tick();
		expect(cols()).toEqual([['traffic'], ['system', 'routing', 'tunnels']]);
	});

	it('телефон: ↓ у последней левой и ↑ у первой правой переходят стык', async () => {
		stubMedia(true);
		render(Host);
		await fireEvent.keyDown(handleOf('traffic'), { key: 'ArrowDown' });
		await tick();
		expect(get(overviewOrder)).toEqual({ left: ['tunnels'], right: ['traffic', 'system', 'routing'] });
		expect(document.activeElement).toBe(handleOf('traffic'));
		await fireEvent.keyDown(handleOf('traffic'), { key: 'ArrowUp' });
		await tick();
		expect(get(overviewOrder)).toEqual({ left: ['tunnels', 'traffic'], right: ['system', 'routing'] });
	});

	it('телефон: бросок после карточки левой части — в левую колонку', async () => {
		stubMedia(true);
		render(Host);
		placeAt('tunnels', 0);
		placeAt('system', 300);
		pointer(handleOf('system'), 'pointerdown', 10, 310);
		pointer(window, 'pointermove', 10, 330);
		pointer(window, 'pointermove', 50, 150);
		pointer(window, 'pointerup', 50, 150);
		await tick();
		expect(get(overviewOrder)).toEqual({ left: ['tunnels', 'system', 'traffic'], right: ['routing'] });
		expect(order()).toEqual(['tunnels', 'system', 'traffic', 'routing']);
	});

	it('390 px: ↓ у последней карточки левой колонки — в начало правой, фокус на месте', async () => {
		stubMedia(true);
		render(Host, { ids: ['tunnels', 'traffic', 'system'] });
		handleOf('traffic').focus();
		await fireEvent.keyDown(handleOf('traffic'), { key: 'ArrowDown' });
		await tick();
		expect(order()).toEqual(['tunnels', 'traffic', 'system']);
		expect(get(overviewOrder).right).toEqual(['traffic', 'system', 'routing']);
		expect(document.activeElement).toBe(handleOf('traffic'));
	});
});
