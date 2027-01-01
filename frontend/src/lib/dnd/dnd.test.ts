import { readFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { dnd_state, draggable, droppable, type Edge } from '.';
import { pointer, rect } from '$lib/test-utils/pointer';

let source: HTMLElement;
let handle: HTMLElement;
let target: HTMLElement;
let onDrop: ReturnType<typeof vi.fn<(source: string, target: unknown, edge: Edge) => void>>;
let cleanup: (() => void)[] = [];

beforeEach(() => {
	source = document.createElement('div');
	handle = document.createElement('span');
	handle.className = 'grip';
	source.appendChild(handle);
	target = document.createElement('div');
	document.body.append(source, target);
	source.getBoundingClientRect = () => rect(0, 0, 200, 80);
	target.getBoundingClientRect = () => rect(0, 100, 200, 100);
	onDrop = vi.fn<(source: string, target: unknown, edge: Edge) => void>();
	const d = draggable(source, { data: 'a', scope: 't', handle: '.grip', chip: () => ({ grip: true, parts: ['Туннели'] }), onDrop });
	const t = droppable(target, { data: 'b', scope: 't' });
	cleanup = [() => d.destroy(), () => t.destroy()];
});

afterEach(() => {
	cleanup.forEach((f) => f());
	document.body.innerHTML = '';
});

describe('lib/dnd', () => {
	it('сдвиг меньше 4 px — перетаскивания нет', () => {
		pointer(handle, 'pointerdown', 10, 10);
		pointer(window, 'pointermove', 12, 12);
		expect(dnd_state.is_dragging).toBe(false);
		expect(document.documentElement.classList.contains('awgm-dnd-dragging')).toBe(false);
		expect(document.querySelector('.awgm-dnd-chip')).toBeNull();
		pointer(window, 'pointerup', 12, 12);
	});

	it('больше 4 px — перетаскивание, фишка с названием, бросок над целью зовёт onDrop', () => {
		pointer(handle, 'pointerdown', 10, 10);
		pointer(window, 'pointermove', 10, 30);
		expect(dnd_state.is_dragging).toBe(true);
		expect(document.documentElement.classList.contains('awgm-dnd-dragging')).toBe(true);
		expect(document.documentElement.dataset.awgmDndScope).toBe('t');
		expect(source.classList.contains('awgm-dnd-origin')).toBe(true);
		expect(document.querySelector('.awgm-dnd-chip')?.textContent).toBe('Туннели');
		pointer(window, 'pointermove', 50, 170);
		expect(dnd_state.target).toBe('b');
		expect(target.nextElementSibling?.classList.contains('awgm-dnd-slot')).toBe(true);
		pointer(window, 'pointerup', 50, 170);
		expect(onDrop).toHaveBeenCalledWith('a', 'b', 'after');
		expect(dnd_state.is_dragging).toBe(false);
		expect(document.documentElement.classList.contains('awgm-dnd-dragging')).toBe(false);
		expect(document.querySelector('.awgm-dnd-chip')).toBeNull();
	});

	it('верхняя половина цели — edge before', () => {
		source.after(document.createElement('div'));
		pointer(handle, 'pointerdown', 10, 10);
		pointer(window, 'pointermove', 50, 120);
		pointer(window, 'pointerup', 50, 120);
		expect(onDrop).toHaveBeenCalledWith('a', 'b', 'before');
	});

	// Мутация: край по половине цели → слот встаёт на прежнее место строки, бросок ничего не меняет.
	it('сосед: любая его половина — по ту сторону от него', () => {
		pointer(handle, 'pointerdown', 10, 10);
		pointer(window, 'pointermove', 50, 110);
		expect(target.nextElementSibling?.classList.contains('awgm-dnd-slot')).toBe(true);
		pointer(window, 'pointerup', 50, 110);
		expect(onDrop).toHaveBeenLastCalledWith('a', 'b', 'after');

		target.after(source);
		pointer(handle, 'pointerdown', 10, 10);
		pointer(window, 'pointermove', 50, 190);
		expect(target.previousElementSibling?.classList.contains('awgm-dnd-slot')).toBe(true);
		pointer(window, 'pointerup', 50, 190);
		expect(onDrop).toHaveBeenLastCalledWith('a', 'b', 'before');
	});

	it('Esc отменяет без onDrop', () => {
		pointer(handle, 'pointerdown', 10, 10);
		pointer(window, 'pointermove', 50, 170);
		window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
		expect(dnd_state.is_dragging).toBe(false);
		expect(document.querySelector('.awgm-dnd-chip')).toBeNull();
		pointer(window, 'pointerup', 50, 170);
		expect(onDrop).not.toHaveBeenCalled();
	});

	it('указатель в зазоре между карточками колонки сохраняет текущую цель', () => {
		const col = document.createElement('div');
		const c1 = document.createElement('div');
		const c2 = document.createElement('div');
		col.append(c1, c2);
		document.body.append(col);
		col.getBoundingClientRect = () => rect(300, 0, 200, 300);
		c1.getBoundingClientRect = () => rect(300, 0, 200, 100);
		c2.getBoundingClientRect = () => rect(300, 150, 200, 100);
		const dc = droppable(col, { data: 'col', scope: 't', inside: true });
		const d1 = droppable(c1, { data: 'c1', scope: 't' });
		const d2 = droppable(c2, { data: 'c2', scope: 't' });
		cleanup.push(() => dc.destroy(), () => d1.destroy(), () => d2.destroy());
		pointer(handle, 'pointerdown', 10, 10);
		pointer(window, 'pointermove', 350, 60);
		expect(dnd_state.target).toBe('c1');
		pointer(window, 'pointermove', 350, 125);
		expect(dnd_state.target).toBe('c1');
		expect(col.lastElementChild?.classList.contains('awgm-dnd-slot')).toBe(false);
		pointer(window, 'pointermove', 350, 280);
		expect(dnd_state.target).toBe('col');
		pointer(window, 'pointerup', 350, 280);
	});

	// Классы ставит скрипт: их правила уже пропадали как неиспользуемые, и фишки со слотом не было видно.
	it('у каждого класса, который ставит перетаскивание, есть правило', () => {
		const names = new Set(readFileSync('src/lib/dnd/draggable.ts', 'utf8').match(/awgm-dnd-[a-z]+(?:-[a-z]+)*/g));
		names.delete('awgm-dnd-slot-closing');
		const css = readFileSync('src/lib/styles/dnd.css', 'utf8');
		expect(names.size).toBeGreaterThan(5);
		expect([...names].filter((x) => !new RegExp(`\\.${x}[\\s,>]`).test(css))).toEqual([]);
		expect(readFileSync('src/app.css', 'utf8')).toContain("@import './lib/styles/dnd.css'");
	});
});
