import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { overviewOrder } from '$lib/components/overview';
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

	it('кнопка внизу возвращает порядок по умолчанию', async () => {
		render(Page);
		const reset = vi.spyOn(overviewOrder, 'reset');
		await fireEvent.click(screen.getByRole('button', { name: 'Вернуть порядок по умолчанию' }));
		expect(reset).toHaveBeenCalledOnce();
	});
});
