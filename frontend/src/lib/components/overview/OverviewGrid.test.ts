import { beforeEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import { get } from 'svelte/store';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { overviewOrder } from './cardOrder';
import Host from './OverviewGridHost.svelte';

const HANDLE = '[aria-label="Переместить карточку"]';
const order = () => [...document.querySelectorAll('[data-card-id]')].map((e) => e.getAttribute('data-card-id'));
const cols = () => [...document.querySelectorAll('.ov-col')].map((c) => [...c.querySelectorAll('[data-card-id]')].map((e) => e.getAttribute('data-card-id')));
const handleOf = (id: string) => document.querySelector(`[data-card-id="${id}"] ${HANDLE}`) as HTMLElement;

function stubMedia(matches: boolean) {
	vi.stubGlobal('matchMedia', () => ({ matches, addEventListener: () => {}, removeEventListener: () => {} }));
}

function pointer(target: EventTarget, type: string, x: number, y: number): void {
	target.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, pointerId: 1, isPrimary: true, button: 0, clientX: x, clientY: y }));
}

function placeAt(id: string, top: number): void {
	const cell = document.querySelector(`[data-card-id="${id}"]`) as HTMLElement;
	cell.getBoundingClientRect = () => ({ left: 0, top, width: 300, height: 200, right: 300, bottom: top + 200, x: 0, y: top, toJSON: () => ({}) });
}

beforeEach(() => {
	stubMedia(false);
	localStorage.clear();
	overviewOrder.reset();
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

	it('ArrowDown на ⋮⋮ — ниже в своей колонке', async () => {
		render(Host);
		await fireEvent.keyDown(handleOf('tunnels'), { key: 'ArrowDown' });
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

	it('перетаскивание за ⋮⋮ на верхнюю половину карточки другой колонки — перед ней', async () => {
		render(Host);
		placeAt('tunnels', 0);
		placeAt('routing', 300);
		pointer(handleOf('routing'), 'pointerdown', 10, 310);
		pointer(window, 'pointermove', 10, 330);
		expect(document.querySelector('.awgm-dnd-chip')?.textContent).toBe('⋮⋮routing');
		pointer(window, 'pointermove', 50, 50);
		pointer(window, 'pointerup', 50, 50);
		await tick();
		expect(get(overviewOrder)).toEqual({ left: ['routing', 'tunnels', 'traffic'], right: ['system'] });
		expect(cols()).toEqual([['routing', 'tunnels', 'traffic'], ['system']]);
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
});
