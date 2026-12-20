import '@testing-library/jest-dom/vitest';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { get } from 'svelte/store';
import { overviewOrder } from '$lib/components/overview';
import { DEFAULT_COLUMNS } from '$lib/components/overview/cardOrder';
import Page from './+page.svelte';

vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/') }) };
});

describe('«Обзор»', () => {
	beforeEach(() => {
		localStorage.clear();
		overviewOrder.reset();
	});

	it('у сводок без отдельной страницы нет ссылок на случайный подраздел', () => {
		render(Page);
		for (const name of ['Система', 'Маршрутизация']) {
			expect(screen.getByRole('heading', { name })).toBeInTheDocument();
			expect(screen.queryByRole('link', { name })).not.toBeInTheDocument();
		}
	});

	it('кнопка внизу возвращает порядок по умолчанию', async () => {
		render(Page);
		overviewOrder.move('tunnels', 'right');
		expect(get(overviewOrder)).not.toEqual(DEFAULT_COLUMNS);
		await fireEvent.click(screen.getByRole('button', { name: 'Вернуть порядок по умолчанию' }));
		expect(get(overviewOrder)).toEqual(DEFAULT_COLUMNS);
	});
});
