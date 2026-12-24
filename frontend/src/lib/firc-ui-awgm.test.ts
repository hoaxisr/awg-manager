// Правки панели в вендор-копии фронта mt-c (src/lib/firc-ui, метки awgm:).
import { readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { api } from '$lib/api/client';
import { fetcher } from '$lib/firc-ui/utils/fetcher';
import FircUiRoot from '$lib/firc-ui/FircUiRoot.svelte';

// import.meta.glob с ?raw отдаёт CSS в vitest пустой строкой — читаем с диска.
const COPY = resolve(process.cwd(), 'src/lib/firc-ui');
const copyCss = (): Record<string, string> =>
	Object.fromEntries(
		(readdirSync(COPY, { recursive: true }) as string[])
			.filter((f) => f.endsWith('.css'))
			.map((f) => [f, readFileSync(join(COPY, f), 'utf8')]),
	);

const POOL = { entries: 0, limit: 0, blocks: 0, blocksTotal: 0, now: 0, samples: [], groups: [] };

function jsonResponse(body: unknown, status = 200): Response {
	return new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
}

describe('firc-ui: правки панели', () => {
	let fetchMock: ReturnType<typeof vi.fn>;

	beforeEach(() => {
		fetchMock = vi.fn(async () => jsonResponse({}));
		vi.stubGlobal('fetch', fetchMock);
		vi.stubGlobal('matchMedia', (query: string) => ({ matches: false, media: query, addEventListener() {}, removeEventListener() {} }));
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
		const sheets = copyCss();
		expect(Object.keys(sheets).length).toBeGreaterThan(0);
		for (const [path, css] of Object.entries(sheets)) {
			expect(css.length, path).toBeGreaterThan(0);
			// html.dnd-dragging ставит библиотека перетаскивания на время жеста — допустимо.
			const global = css.replace(/\/\*[\s\S]*?\*\//g, '').match(/(^|[\s,}]):root\b|(^|[\s,}])(html|body)\b(?!\.dnd-dragging)/m);
			expect(global, path).toBeNull();
		}
	});

	it('поповеры копии открываются в слое .firc-ui-layer: токены копии и уровень модалок панели', async () => {
		render(FircUiRoot, { props: { tab: 'logs', tabs: ['logs'] } });
		await fireEvent.click(await screen.findByRole('button', { name: /Фильтр|Filter/ }));
		const content = await waitFor(() => {
			const el = document.querySelector('[data-popover-content]');
			if (!el) throw new Error('нет поповера');
			return el;
		});
		expect(content.closest('.firc-ui-layer')).not.toBeNull();
	});

	it('диалог группы открывается в слое, а не на месте под вкладками панели', async () => {
		fetchMock.mockImplementation(async (url: string) =>
			jsonResponse(
				String(url).includes('/system/pool') ? POOL
				: String(url).includes('/interfaces') ? { interfaces: [] }
				: String(url).includes('/groups') ? { groups: [] }
				: {},
			),
		);
		render(FircUiRoot, { props: { tab: 'groups', tabs: ['groups', 'logs'] } });
		const add = await screen.findByRole('button', { name: /Добавить группу|Add group/ });
		await waitFor(() => expect(add.classList.contains('inactive')).toBe(false));
		await fireEvent.click(add);
		const dialog = await screen.findByRole('dialog');
		expect(dialog.closest('.firc-ui-layer')).not.toBeNull();
	});

	it('виды остаются смонтированными: переход из журнала «к правилу» подставляет поиск в группы', async () => {
		const { groupsBridge } = await import('$lib/firc-ui/data/groups-bridge.svelte');
		const { tabRequest } = await import('$lib/firc-ui/data/tab-request.svelte');
		fetchMock.mockImplementation(async (url: string) =>
			jsonResponse(
				String(url).includes('/system/pool') ? POOL
				: String(url).includes('/interfaces') ? { interfaces: [] }
				: String(url).includes('/groups') ? { groups: [] }
				: {},
			),
		);
		render(FircUiRoot, { props: { tab: 'logs', tabs: ['groups', 'logs'] } });
		await waitFor(() => expect(groupsBridge.store).not.toBeNull());
		tabRequest.open('groups', 'example.com');
		await waitFor(() => expect(groupsBridge.store?.searchValue).toBe('example.com'));
	});

	it('несохранённые группы и туннели видны панели — охрана ухода со вкладки AWGM Route', async () => {
		const { hasUnsavedFircUi } = await import('$lib/firc-ui/FircUiRoot.svelte');
		const { groupsBridge } = await import('$lib/firc-ui/data/groups-bridge.svelte');
		const { tunnelsBridge } = await import('$lib/firc-ui/data/tunnels-bridge.svelte');
		fetchMock.mockImplementation(async (url: string) =>
			jsonResponse(
				String(url).includes('/system/pool') ? POOL
				: String(url).includes('/interfaces') ? { interfaces: [] }
				: String(url).includes('/tunnels') ? { tunnels: [] }
				: {},
			),
		);
		const { unmount } = render(FircUiRoot, { props: { tab: 'tunnels', tabs: ['groups', 'tunnels'] } });
		await waitFor(() => expect(tunnelsBridge.store).not.toBeNull());
		expect(hasUnsavedFircUi()).toBe(false);
		const saved = { groups: groupsBridge.store, tunnels: tunnelsBridge.store };
		tunnelsBridge.store = { canSave: true } as never;
		expect(hasUnsavedFircUi()).toBe(true);
		tunnelsBridge.store = saved.tunnels;
		groupsBridge.store = { canSave: true } as never;
		expect(hasUnsavedFircUi()).toBe(true);
		groupsBridge.store = saved.groups;
		unmount();
		expect(tunnelsBridge.store).toBeNull();
	});

	it('перезапуск после смены веб-порта firc ждёт демон через панель, а не уводит браузер на порт firc', async () => {
		const { settings, restartDaemon } = await import('$lib/firc-ui/modules/settings/settings.svelte');
		const { WEB_PORT } = await import('$lib/firc-ui/modules/settings/settings');
		const before = JSON.parse(JSON.stringify(settings));
		settings.saved = { ...settings.saved, [WEB_PORT]: 9999 };
		settings.pendingRestart = [WEB_PORT];
		settings.boot = 'b1';
		fetchMock.mockImplementation(async () => jsonResponse({ boot: 'b2', settings: {}, classes: {}, pendingRestart: [] }));
		vi.useFakeTimers();
		const done = restartDaemon();
		await vi.advanceTimersByTimeAsync(5_000);
		const urls = fetchMock.mock.calls.map(([u]) => String(u));
		expect(urls.some((u) => u.includes(':9999'))).toBe(false);
		expect(urls.some((u) => u.startsWith('/api/firc/v1/system/settings'))).toBe(true);
		await vi.advanceTimersByTimeAsync(60_000);
		await done;
		Object.assign(settings, before);
	});

	it('слой копии стоит на уровне модалок панели и не перехватывает клики', () => {
		const css = copyCss()['awgm-tokens.css'];
		expect(css).toMatch(/\.firc-ui-layer\s*\{[^}]*position:\s*fixed[^}]*z-index:\s*var\(--z-modal\)[^}]*pointer-events:\s*none/);
	});

	it('светлая тема: чёрные значки не выворачиваются в белые, жёлтый текст — цвет панели', () => {
		const icon = readFileSync(join(COPY, 'modules/groups/components/GroupIcon.svelte'), 'utf8');
		expect(icon).toMatch(/:global\(\[data-theme="dark"\]\) \.monochrome\s*\{\s*filter: invert\(1\)/);
		expect(copyCss()['awgm-tokens.css']).toContain('--yellow-bright: var(--color-warning);');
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

	it('поток синхронизации списков идёт через прокси панели без токена', async () => {
		const { ListsController } = await import('$lib/firc-ui/modules/groups/lists.svelte');
		fetchMock.mockResolvedValueOnce(new Response('', { status: 401 }));
		const expired = vi.spyOn(api, 'notifyUnauthorized');
		const lists = new ListsController(() => ({ id: 'g1', lists: [] }) as never, {
			listGroups: () => [],
			isOpen: () => false,
			query: () => '',
			isSaved: () => true,
			pageLoaded: () => {},
			daemonHolds: () => {},
		});
		await lists.followSync('g1');
		lists.destroy();
		const [url, opts] = fetchMock.mock.calls[0] as [string, RequestInit];
		expect(url).toBe('/api/firc/v1/groups/g1/sync/events');
		expect(JSON.stringify(opts.headers ?? {})).not.toContain('X-Firc-Token');
		expect(expired).toHaveBeenCalledOnce();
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
