// Правки панели в вендор-копии фронта mt-c (src/lib/firc-ui, метки awgm:).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { api } from '$lib/api/client';
import { fetcher } from '$lib/firc-ui/utils/fetcher';
import FircUiRoot from '$lib/firc-ui/FircUiRoot.svelte';

function jsonResponse(body: unknown, status = 200): Response {
	return new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
}

describe('firc-ui: правки панели', () => {
	let fetchMock: ReturnType<typeof vi.fn>;

	beforeEach(() => {
		fetchMock = vi.fn(async () => jsonResponse({}));
		vi.stubGlobal('fetch', fetchMock);
		vi.stubGlobal(
			'ResizeObserver',
			class {
				observe() {}
				unobserve() {}
				disconnect() {}
			},
		);
	});

	afterEach(() => {
		vi.unstubAllGlobals();
		vi.useRealTimers();
		vi.restoreAllMocks();
	});

	it('fetcher ходит в /api/firc/v1 без X-Firc-Token', async () => {
		localStorage.setItem('auth', JSON.stringify('stale-token'));
		await fetcher.get('/groups');
		const [url, opts] = fetchMock.mock.calls[0] as [string, RequestInit];
		expect(url).toBe('/api/firc/v1/groups');
		expect(JSON.stringify(opts.headers ?? {})).not.toContain('X-Firc-Token');
	});

	it('401 отдаёт сессию панели и не показывает тост', async () => {
		fetchMock.mockResolvedValueOnce(new Response('', { status: 401 }));
		const expired = vi.spyOn(api, 'notifyUnauthorized');
		const toasts: Event[] = [];
		const onToast = (e: Event) => toasts.push(e);
		window.addEventListener('toast', onToast);
		await expect(fetcher.get('/groups')).rejects.toThrow();
		window.removeEventListener('toast', onToast);
		expect(expired).toHaveBeenCalledOnce();
		expect(toasts).toHaveLength(0);
	});

	it('css копии не трогает :root, html и body', () => {
		const sheets: Record<string, string> = import.meta.glob('./firc-ui/**/*.css', { query: '?raw', import: 'default', eager: true });
		expect(Object.keys(sheets).length).toBeGreaterThan(0);
		for (const [path, css] of Object.entries(sheets)) {
			// html.dnd-dragging ставит библиотека перетаскивания на время жеста — допустимо.
			const global = css.match(/(^|[\s,}]):root\b|(^|[\s,}])(html|body)\b(?!\.dnd-dragging)/m);
			expect(global, path).toBeNull();
		}
	});

	it('поповеры копии открываются внутри .firc-ui (там её токены)', async () => {
		render(FircUiRoot, { props: { tab: 'logs', tabs: ['logs'] } });
		await fireEvent.click(await screen.findByRole('button', { name: /Фильтр|Filter/ }));
		const content = await waitFor(() => {
			const el = document.querySelector('[data-popover-content]');
			if (!el) throw new Error('нет поповера');
			return el;
		});
		expect(content.closest('.firc-ui')).not.toBeNull();
	});

	it('настройки открываются без самообновления mt-c (обновляет установщик панели)', async () => {
		render(FircUiRoot, { props: { tab: 'settings', tabs: ['logs', 'settings'] } });
		await waitFor(() => expect(fetchMock.mock.calls.some(([u]) => String(u).startsWith('/api/firc/v1/system/settings'))).toBe(true));
		expect(fetchMock.mock.calls.some(([u]) => String(u).includes('/system/update'))).toBe(false);
	});

	it('в каталоге настроек нет проверки обновлений mt-c', async () => {
		const { FIELDS } = await import('$lib/firc-ui/modules/settings/catalogue');
		expect(Object.keys(FIELDS).filter((k) => k.startsWith('app.update'))).toEqual([]);
	});

	it('опросы останавливаются после unmount', async () => {
		vi.useFakeTimers();
		const { unmount } = render(FircUiRoot, { props: { tab: 'logs', tabs: ['logs'] } });
		await vi.advanceTimersByTimeAsync(10_000);
		expect(fetchMock).toHaveBeenCalled();
		unmount();
		const calls = fetchMock.mock.calls.length;
		await vi.advanceTimersByTimeAsync(120_000);
		expect(fetchMock.mock.calls.length).toBe(calls);
	});
});
