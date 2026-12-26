import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import Page from './+page.svelte';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/') }) };
});
vi.mock('$lib/api/tunnels', () => ({ list: () => new Promise(() => {}) }));

describe('«Обзор»', () => {
	it('одна карточка — туннели; перестановки и сброса порядка нет', () => {
		render(Page);
		expect(screen.getAllByRole('heading', { level: 2 }).map((e) => e.textContent!.trim())).toEqual(['Туннели']);
		expect(screen.queryByRole('button', { name: /порядок|Переместить/i })).toBeNull();
	});
});
