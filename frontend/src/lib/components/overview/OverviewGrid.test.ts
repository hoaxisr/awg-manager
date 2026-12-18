import { beforeEach, describe, expect, it, vi } from 'vitest';
import { tick } from 'svelte';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { overviewOrder } from './cardOrder';
import Host from './OverviewGridHost.svelte';

const order = () => [...document.querySelectorAll('[data-card-id]')].map((e) => e.getAttribute('data-card-id'));

function dataTransfer() {
	const data: Record<string, string> = {};
	return { setData: (k: string, v: string) => (data[k] = v), getData: (k: string) => data[k] ?? '', effectAllowed: '', dropEffect: '' };
}

function stubMedia(matches: boolean) {
	vi.stubGlobal('matchMedia', () => ({ matches, addEventListener: () => {}, removeEventListener: () => {} }));
}

beforeEach(() => {
	stubMedia(true);
	localStorage.clear();
	overviewOrder.reset();
});

describe('OverviewGrid', () => {
	it('карточки по порядку; заголовок — ссылка на раздел', () => {
		render(Host);
		expect(order()).toEqual(['tunnels', 'system', 'traffic', 'routing']);
		expect(screen.getByRole('link', { name: 'system' }).getAttribute('href')).toBe('/system');
	});

	it('заголовок — h2, кнопки «Действия» нет', () => {
		render(Host);
		expect(screen.getByRole('heading', { level: 2, name: 'system' })).toBeTruthy();
		expect(screen.queryByText('Действия')).toBeNull();
		expect(document.querySelector('[aria-haspopup="menu"]')).toBeNull();
	});

	it('ArrowDown на ⋮⋮ двигает карточку ниже', async () => {
		render(Host);
		const first = document.querySelector('[data-card-id="tunnels"]') as HTMLElement;
		await fireEvent.keyDown(first.querySelector('[aria-label="Переместить карточку"]') as HTMLElement, { key: 'ArrowDown' });
		expect(order()).toEqual(['system', 'tunnels', 'traffic', 'routing']);
	});

	it('после стрелки фокус на ручке той же карточки', async () => {
		render(Host);
		const handle = document.querySelector('[data-card-id="tunnels"] [aria-label="Переместить карточку"]') as HTMLElement;
		handle.focus();
		await fireEvent.keyDown(handle, { key: 'ArrowDown' });
		await tick();
		const now = document.querySelector('[data-card-id="tunnels"] [aria-label="Переместить карточку"]');
		expect(document.activeElement).toBe(now);
	});

	it('ручка — один элемент: draggable, role=button, без вложенной кнопки', () => {
		render(Host);
		const handle = document.querySelector('[data-card-id="tunnels"] [aria-label="Переместить карточку"]') as HTMLElement;
		expect(handle.getAttribute('draggable')).toBe('true');
		expect(handle.getAttribute('role')).toBe('button');
		expect(handle.getAttribute('tabindex')).toBe('0');
		expect(handle.querySelector('button')).toBeNull();
		expect(handle.closest('button')).toBeNull();
		expect(document.querySelectorAll('.ov-card button').length).toBe(0);
	});

	it('перетаскивание за ручку ставит карточку перед целью', async () => {
		render(Host);
		const dt = dataTransfer();
		const handle = document.querySelector('[data-card-id="traffic"] [draggable="true"]') as HTMLElement;
		await fireEvent.dragStart(handle, { dataTransfer: dt });
		const target = document.querySelector('[data-card-id="tunnels"]') as HTMLElement;
		await fireEvent.dragOver(target, { dataTransfer: dt });
		await fireEvent.drop(target, { dataTransfer: dt });
		expect(order()).toEqual(['traffic', 'tunnels', 'system', 'routing']);
	});

	it('компьютер: две колонки, слева 1-я и 3-я, справа 2-я и 4-я', () => {
		stubMedia(false);
		render(Host);
		const cols = [...document.querySelectorAll('.ov-col')].map((c) => [...c.querySelectorAll('[data-card-id]')].map((e) => e.getAttribute('data-card-id')));
		expect(cols).toEqual([['tunnels', 'traffic'], ['system', 'routing']]);
	});

	it('телефон: одна колонка 1..4', () => {
		render(Host);
		const cols = [...document.querySelectorAll('.ov-col')].map((c) => [...c.querySelectorAll('[data-card-id]')].map((e) => e.getAttribute('data-card-id')));
		expect(cols).toEqual([['tunnels', 'system', 'traffic', 'routing']]);
	});
});
