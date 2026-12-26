// Настоящие корневой layout, меню, сторы и поток; подменены fetch, EventSource и `page` из kit.
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';

const h = vi.hoisted(() => {
	// В jsdom нет matchMedia, а тема читает его при запуске.
	Object.defineProperty(window, 'matchMedia', {
		configurable: true,
		value: () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }),
	});
	return { core: vi.fn<(url: string) => Promise<Response>>(), reload: vi.fn() };
});
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://router/hello') }) };
});
vi.mock('$app/state', () => ({
	page: {
		get url() { return new URL(kit.path, 'http://router'); },
		get error() { return kit.error; },
		get status() { return kit.status; },
	},
}));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), afterNavigate: vi.fn() }));
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
vi.stubGlobal('fetch', h.core);

let hint = (_resource: string) => {};
vi.stubGlobal('EventSource', class {
	CLOSED = 2;
	readyState = 1;
	addEventListener(name: string, fn: (e: { data: string }) => void) {
		if (name === 'resource:invalidated') hint = (resource) => fn({ data: JSON.stringify({ resource }) });
	}
	removeEventListener() {}
	close() {}
});

import { createRawSnippet } from 'svelte';
import { m } from '$lib/i18n';
import { coreAuth } from '$lib/stores/coreAuth';
import { catalog as catalogStore } from '$lib/stores/moduleCatalog';
import { modules as modulesStore } from '$lib/stores/modules';
import Layout from './+layout.svelte';

const START = { path: '/hello', error: null as { message: string } | null, status: 200 };
const kit = $state({ ...START });
/** Кусок страницы не пришёл: kit ставит страницу ошибки. */
const brokenChunk = { error: { message: 'Internal Error' }, status: 500 };

const row = (state: string, over = {}) => ({
	name: 'hello',
	source: 'catalog',
	title: { ru: 'Заметка', en: 'Note' },
	description: { ru: '', en: '' },
	state,
	actions: ['uninstall'],
	menu: [{ section: 'system', id: 'hello', href: '/hello', label: { ru: 'Заметка', en: 'Note' }, order: 900 }],
	...over,
});
const catalog = (over = {}) => ({ modules: [{ name: 'hello', title: { ru: 'Заметка', en: 'Note' }, description: { ru: '', en: '' } }], external: [], operation: null, errors: {}, pending: null, installed: {}, ...over });

/** Ответ ядра на `/api/modules` и каталог; `null` — отказ. */
let rows: unknown[] | null;
let release: object | null;
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });
const answer = (body: unknown) => (body === null ? json({ code: 'internal', message: 'ядро сломалось' }, 500) : json(body));
const asked = (url: string) => h.core.mock.calls.filter(([u]) => u === url).length;

/** Страница: сколько раз смонтирована и снята. */
const mounted = vi.fn();
const removed = vi.fn();
const children = createRawSnippet(() => ({
	render: () => '<p>страница</p>',
	setup: () => {
		mounted();
		return removed;
	},
}));
const shown = () => screen.queryByText('страница');
const open = () => render(Layout, { props: { children } });

/** Ядро не отвечает на `/api/modules`, пока не позвать возвращённое. */
function holdModules(): () => void {
	let reply!: () => void;
	const wait = new Promise<void>((done) => (reply = done));
	const core = h.core.getMockImplementation()!;
	h.core.mockImplementation(async (url) => {
		if (url === '/api/modules') await wait;
		return core(url);
	});
	return reply;
}

async function to(...next: unknown[]) {
	rows = next;
	hint('modules');
	await vi.waitFor(() => expect(modulesStore.peek()).toMatchObject({ status: 'fresh', data: next }));
	await new Promise((done) => setTimeout(done));
}

beforeEach(async () => {
	Object.assign(kit, START);
	rows = [row('running')];
	release = catalog();
	for (const fn of [mounted, removed, h.reload]) fn.mockReset();
	h.core.mockReset().mockImplementation(async (url) => {
		if (url === '/api/auth/status') return json({ authenticated: true, who: { login: 'admin', method: 'router' }, methods: ['router'] });
		if (url === '/api/auth/logout') return new Response(null, { status: 204 });
		if (url === '/api/modules') return answer(rows);
		if (url === '/api/modules/catalog') return answer(release);
		return json({ code: 'not_found', message: 'm' }, 404);
	});
	vi.stubGlobal('location', { reload: h.reload, href: 'http://router/hello', pathname: '/hello' });
	// Вкладка новая: прежних ответов в ней нет.
	modulesStore.applyMutationResponse(null as never);
	catalogStore.applyMutationResponse(null as never);
});
afterEach(async () => {
	await coreAuth.logout();
});

describe('gate_does_not_render_page_when_not_running', () => {
	it.each(['stopped', 'starting', 'waiting', 'failed', 'outdated'])('%s: карточка есть, страница не смонтирована', async (state) => {
		rows = [row(state)];
		open();
		await waitFor(() => expect(screen.getByRole('heading', { name: 'Заметка' })).toBeInTheDocument());
		expect(document.title).toBe('Заметка - AWG Manager');
		expect(mounted).not.toHaveBeenCalled();
		// Гарду каталог не нужен; читает его карточка — отказы и идущую операцию.
		expect(asked('/api/modules/catalog')).toBe(1);
	});

	it('не установлен: каталог спросили один раз', async () => {
		rows = [];
		open();
		await waitFor(() => expect(screen.getByText(m.components_mark_absent())).toBeInTheDocument());
		expect(mounted).not.toHaveBeenCalled();
		expect(asked('/api/modules/catalog')).toBe(1);
	});

	it('нет нигде — «Нет такой страницы»', async () => {
		kit.path = '/x/x-foo';
		open();
		await waitFor(() => expect(screen.getByRole('heading', { name: m.page_not_found() })).toBeInTheDocument());
		expect(mounted).not.toHaveBeenCalled();
	});

	it('пока ответа нет — ни страницы, ни карточки, а потом страница', async () => {
		const reply = holdModules();
		open();
		await waitFor(() => expect(asked('/api/modules')).toBe(1));
		expect(mounted).not.toHaveBeenCalled();
		expect(screen.queryByRole('heading')).toBeNull();
		reply();
		await waitFor(() => expect(shown()).toBeInTheDocument());
		expect(asked('/api/modules/catalog')).toBe(0);
	});
});

it('страница ядра не ждёт списка компонентов и не спрашивает каталог', async () => {
	kit.path = '/tunnels';
	const reply = holdModules();
	open();
	await waitFor(() => expect(shown()).toBeInTheDocument());
	expect(asked('/api/modules/catalog')).toBe(0);
	reply();
});

it('соглашение без входа: ядро о компонентах не спрашивают', async () => {
	kit.path = '/terms';
	h.core.mockImplementation(async () => json({ authenticated: false, methods: ['router'] }));
	open();
	await waitFor(() => expect(shown()).toBeInTheDocument());
	expect(asked('/api/modules')).toBe(0);
});

describe('gate_switches_on_invalidation', () => {
	it('работает → остановлен → работает — по подсказке, пункт меню подсвечен всё время', async () => {
		open();
		await waitFor(() => expect(shown()).toBeInTheDocument());
		const current = () => screen.getByRole('link', { current: 'page' });
		await to(row('stopped'));
		expect(shown()).toBeNull();
		expect(removed).toHaveBeenCalledTimes(1);
		expect(screen.getByText(m.components_state_stopped())).toBeInTheDocument();
		expect(current()).toHaveTextContent('Заметка');
		await to(row('running'));
		expect(shown()).toBeInTheDocument();
		expect(mounted).toHaveBeenCalledTimes(2);
		expect(current()).toHaveTextContent('Заметка');
		expect(h.reload).not.toHaveBeenCalled();
	});

	it('подсказка без смены состояния страницу не пересоздаёт', async () => {
		open();
		await waitFor(() => expect(shown()).toBeInTheDocument());
		await to(row('running', { actions: [] }));
		expect(removed).not.toHaveBeenCalled();
		expect(mounted).toHaveBeenCalledTimes(1);
	});

	it('ход установки: каталог читается, пока он нужен, и только по подсказке', async () => {
		rows = [];
		open();
		await waitFor(() => expect(screen.getByText(m.components_mark_absent())).toBeInTheDocument());
		release = catalog({ operation: { id: 1, name: 'hello', kind: 'install', cancellable: false, steps: [] } });
		vi.useFakeTimers();
		await vi.advanceTimersByTimeAsync(600_000);
		vi.useRealTimers();
		expect([asked('/api/modules'), asked('/api/modules/catalog')]).toEqual([1, 1]);
		await to();
		await waitFor(() => expect(screen.getByText(m.components_state_installing())).toBeInTheDocument());
		await to(row('running'));
		expect(shown()).toBeInTheDocument();
		const before = asked('/api/modules/catalog');
		await to(row('running'));
		expect(asked('/api/modules/catalog')).toBe(before);
	});
});

describe('отказ чтения', () => {
	const retry = () => fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));

	it('список не прочитан — отказ и «Повторить», потом страница', async () => {
		rows = null;
		document.title = 'Туннели - AWG Manager';
		open();
		await waitFor(() => expect(screen.getByRole('button', { name: m.common_retry() })).toBeInTheDocument());
		expect(screen.getByText(/ядро сломалось/)).toBeInTheDocument();
		expect(document.title).toBe('AWG Manager');
		expect(mounted).not.toHaveBeenCalled();
		rows = [row('running')];
		await retry();
		await waitFor(() => expect(shown()).toBeInTheDocument());
	});

	it('каталог не прочитан — не «не установлен»', async () => {
		[rows, release] = [[], null];
		open();
		await waitFor(() => expect(screen.getByText(/ядро сломалось/)).toBeInTheDocument());
		expect(screen.queryByText(m.components_mark_absent())).toBeNull();
		release = catalog();
		await retry();
		await waitFor(() => expect(screen.getByText(m.components_mark_absent())).toBeInTheDocument());
	});
});

describe('gate_reloads_once_after_failed_chunk', () => {
	it('карточка сменилась страницей, а кусок не пришёл — одна перезагрузка; не помогла — страница ошибки', async () => {
		rows = [];
		Object.assign(kit, brokenChunk);
		const tab = open();
		await waitFor(() => expect(screen.getByText(m.components_mark_absent())).toBeInTheDocument());
		expect(h.reload).not.toHaveBeenCalled();
		await to(row('running'));
		await to(row('running', { actions: [] }));
		expect(h.reload).toHaveBeenCalledTimes(1);
		// До перезагрузки страница ошибки не мелькает.
		expect(mounted).not.toHaveBeenCalled();

		// Вкладка после перезагрузки: компонент работает, куска по-прежнему нет.
		tab.unmount();
		open();
		await waitFor(() => expect(shown()).toBeInTheDocument());
		await to(row('running'));
		expect(h.reload).toHaveBeenCalledTimes(1);

		// Компонент выключили и включили — перезагрузка снова доступна.
		await to(row('stopped'));
		await to(row('running'));
		expect(h.reload).toHaveBeenCalledTimes(2);
	});

	it('установили на другой странице и вернулись — тоже', async () => {
		rows = [];
		open();
		await waitFor(() => expect(screen.getByText(m.components_mark_absent())).toBeInTheDocument());
		kit.path = '/updates';
		await waitFor(() => expect(shown()).toBeInTheDocument());
		await to(row('running'));
		expect(h.reload).not.toHaveBeenCalled();
		Object.assign(kit, { path: '/hello', ...brokenChunk });
		await waitFor(() => expect(h.reload).toHaveBeenCalledTimes(1));
	});

	it('кусок пришёл, а ошибка случилась позже — перезагрузки нет', async () => {
		rows = [row('stopped')];
		open();
		await waitFor(() => expect(screen.getByText(m.components_state_stopped())).toBeInTheDocument());
		await to(row('running'));
		expect(shown()).toBeInTheDocument();
		Object.assign(kit, brokenChunk);
		await to(row('running', { actions: [] }));
		expect(h.reload).not.toHaveBeenCalled();
	});

	it('адреса нет в самой странице (404) — перезагрузка не поможет', async () => {
		Object.assign(kit, { path: '/hello/nope', error: { message: 'Not Found' }, status: 404 });
		rows = [row('stopped')];
		open();
		await waitFor(() => expect(screen.getByText(m.components_state_stopped())).toBeInTheDocument());
		await to(row('running'));
		expect(shown()).toBeInTheDocument();
		expect(h.reload).not.toHaveBeenCalled();
	});
});
