import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';

const nav = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	return { page: writable({ url: new URL('http://r/routing?tab=policy') }) };
});
vi.mock('$app/stores', () => ({ page: nav.page }));

import PageHeader from './PageHeader.svelte';

afterEach(() => cleanup());

const h1 = () => screen.getByRole('heading', { level: 1 }).textContent;

describe('PageHeader', () => {
	it('без title — название пункта меню, оно же в заголовке окна; следует за адресом', async () => {
		render(PageHeader);
		expect(h1()).toBe('Политики доступа');
		expect(document.title).toBe('Политики доступа - AWG Manager');
		nav.page.set({ url: new URL('http://r/routing?tab=geodata') });
		await tick();
		expect(h1()).toBe('Гео-данные');
		expect(document.title).toBe('Гео-данные - AWG Manager');
	});

	it('своё название страницы вне меню важнее', () => {
		render(PageHeader, { props: { title: 'Подписка X' } });
		expect(h1()).toBe('Подписка X');
	});
});
