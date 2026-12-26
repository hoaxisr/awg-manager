import { fireEvent, render, screen } from '@testing-library/svelte';
import { expect, it, vi } from 'vitest';
import { m } from '$lib/i18n';

const page = vi.hoisted(() => ({ status: 404, error: { message: 'Not Found' } }));
vi.mock('$app/state', () => ({ page }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://router/nope') }) };
});

import ErrorPage from './+error.svelte';

// Оболочку вокруг даёт сам kit: `+error.svelte` корня рисуется внутри корневого layout.
it('error_page_404_inside_shell', () => {
	render(ErrorPage);
	expect(screen.getByRole('heading', { name: m.page_not_found() })).toBeTruthy();
	expect(screen.getByRole('link', { name: m.page_to_overview() }).getAttribute('href')).toBe('/');
	expect(screen.queryByRole('button')).toBeNull();
});

it('не 404 — текст ошибки и перезагрузка', async () => {
	Object.assign(page, { status: 500, error: { message: 'диск переполнен' } });
	const reload = vi.fn();
	vi.stubGlobal('location', { reload });
	render(ErrorPage);
	expect(screen.getByText('диск переполнен')).toBeTruthy();
	expect(screen.queryByRole('link')).toBeNull();
	await fireEvent.click(screen.getByRole('button', { name: m.page_reload() }));
	expect(reload).toHaveBeenCalledOnce();
	vi.unstubAllGlobals();
});

it('служебный текст kit не показывается', () => {
	Object.assign(page, { status: 500, error: { message: 'Internal Error' } });
	render(ErrorPage);
	expect(screen.getByRole('heading', { name: m.page_broken() })).toBeTruthy();
	expect(screen.queryByText('Internal Error')).toBeNull();
});
