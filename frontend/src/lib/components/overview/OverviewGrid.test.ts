import { beforeEach, describe, expect, it } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { overviewOrder } from './cardOrder';
import Host from './OverviewGridHost.svelte';

const order = () => [...document.querySelectorAll('[data-card-id]')].map((e) => e.getAttribute('data-card-id'));

function dataTransfer() {
	const data: Record<string, string> = {};
	return { setData: (k: string, v: string) => (data[k] = v), getData: (k: string) => data[k] ?? '', effectAllowed: '', dropEffect: '' };
}

beforeEach(() => {
	localStorage.clear();
	overviewOrder.reset();
});

describe('OverviewGrid', () => {
	it('карточки по порядку; заголовок — ссылка на раздел', () => {
		render(Host);
		expect(order()).toEqual(['tunnels', 'system', 'traffic', 'routing']);
		expect(screen.getByRole('link', { name: 'system' }).getAttribute('href')).toBe('/system');
	});

	it('пункт меню «Ниже» у первой карточки меняет порядок', async () => {
		render(Host);
		const first = document.querySelector('[data-card-id="tunnels"]') as HTMLElement;
		await fireEvent.click(first.querySelector('[aria-haspopup="menu"] button') as HTMLElement);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Ниже' }));
		expect(order()).toEqual(['system', 'tunnels', 'traffic', 'routing']);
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
});
