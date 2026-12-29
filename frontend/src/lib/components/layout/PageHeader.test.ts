import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import { createRawSnippet, tick } from 'svelte';

const nav = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	return { page: writable({ url: new URL('http://r/updates') }) };
});
vi.mock('$app/stores', () => ({ page: nav.page }));

vi.mock('$lib/api/coreModules', () => ({
	listModules: () =>
		Promise.resolve([
			{ name: 'x-foo', state: 'running', menu: [{ section: 'system', id: 'foo', href: '/x/foo', label: { ru: 'Свой', en: 'Own' }, order: 1 }] },
		]),
}));

import { locale } from '$lib/i18n';
import PageHeader from './PageHeader.svelte';

afterEach(() => cleanup());

const h1 = () => screen.getByRole('heading', { level: 1 }).textContent;

describe('PageHeader', () => {
	it('без title — название пункта меню, оно же в заголовке окна; следует за адресом', async () => {
		render(PageHeader);
		expect(h1()).toBe('Обновления и компоненты');
		expect(document.title).toBe('Обновления и компоненты - AWG Manager');
		nav.page.set({ url: new URL('http://r/external-access') });
		await tick();
		expect(h1()).toBe('Доступ из интернета');
		expect(document.title).toBe('Доступ из интернета - AWG Manager');
	});

	it('страница компонента — подпись манифеста на текущем языке, и на вложенном адресе', async () => {
		nav.page.set({ url: new URL('http://r/x/foo/bar') });
		render(PageHeader);
		await waitFor(() => expect(h1()).toBe('Свой'));
		locale.set('en');
		await tick();
		expect(h1()).toBe('Own');
		locale.set('ru');
	});

	it('своё название страницы вне меню важнее', () => {
		render(PageHeader, { props: { title: 'Подписка X' } });
		expect(h1()).toBe('Подписка X');
	});

	// Мутация: обрезать и без значков / не давать подсказку → красный.
	it('название при значках обрезается и целиком видно в подсказке, остальные — нет', () => {
		const lead = createRawSnippet(() => ({ render: () => '<span></span>' }));
		render(PageHeader, { props: { title: 'Длинное', lead } });
		expect(screen.getByRole('heading', { level: 1 })).toHaveClass('clamp');
		expect(screen.getByRole('heading', { level: 1 })).toHaveAttribute('title', 'Длинное');
		cleanup();
		render(PageHeader, { props: { title: 'Длинное' } });
		expect(screen.getByRole('heading', { level: 1 })).not.toHaveClass('clamp');
		expect(screen.getByRole('heading', { level: 1 })).not.toHaveAttribute('title');
	});
});
