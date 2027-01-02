// Настоящие корневой layout, меню, страница адреса, сторы и поток; подменены fetch, EventSource, `page` из kit и бандл компонента.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';

const h = vi.hoisted(() => ({ core: vi.fn<(url: string) => Promise<Response>>() }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://router/hello') }) };
});
vi.mock('$app/state', () => ({
	page: {
		get url() { return new URL(kit.path, 'http://router'); },
	},
}));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), afterNavigate: vi.fn(), beforeNavigate: vi.fn() }));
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

import { createRawSnippet, mount, unmount } from 'svelte';
import { m } from '$lib/i18n';
import { coreAuth } from '$lib/stores/coreAuth';
import { catalog as catalogStore } from '$lib/stores/moduleCatalog';
import { modules as modulesStore } from '$lib/stores/modules';
import { authAnswer, json } from '$lib/test-utils/signedIn';
import Layout from './+layout.svelte';
import Address from './[...path]/+page.svelte';

const kit = $state({ path: '/hello' });

const row = (state: string, over = {}) => ({
	name: 'hello',
	source: 'catalog',
	title: { ru: 'Заметка', en: 'Note' },
	description: { ru: '', en: '' },
	state,
	actions: ['uninstall'],
	menu: [{ section: 'system', id: 'hello', href: '/hello', label: { ru: 'Заметка', en: 'Note' }, order: 900 }],
	ui: { routes: ['/hello'] },
	entry: '/_x/hello/1/index.js',
	...over,
});
const catalog = (over = {}) => ({ modules: [{ name: 'hello', routes: ['/hello'], title: { ru: 'Заметка', en: 'Note' }, description: { ru: '', en: '' } }], external: [], operation: null, errors: {}, pending: null, installed: {}, receivedAt: 1, catalogError: null, ...over });

/** Ответ ядра на `/api/modules` и каталог; `null` — отказ. */
let rows: unknown[] | null;
let release: object | null;
const answer = (body: unknown) => (body === null ? json({ code: 'internal', message: 'ядро сломалось' }, 500) : json(body));
const asked = (url: string) => h.core.mock.calls.filter(([u]) => u === url).length;

/** Страница компонента: сколько раз смонтирована и снята. */
const mounted = vi.fn();
const removed = vi.fn();
const bundle = vi.hoisted(() => ({ mount: vi.fn() }));
vi.mock('/_x/hello/1/index.js', () => bundle);
vi.mock('/_x/other/1/index.js', () => bundle);

/** Страница адреса, которого у панели нет. */
const address = createRawSnippet(() => ({
	render: () => '<div></div>',
	setup: (target) => {
		const app = mount(Address, { target });
		return () => void unmount(app);
	},
}));
const plain = createRawSnippet(() => ({ render: () => '<p>страница ядра</p>' }));
const shown = () => screen.queryByText('страница');
const open = (children = address) => render(Layout, { props: { children } });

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
	kit.path = '/hello';
	rows = [row('running')];
	release = catalog();
	for (const fn of [mounted, removed]) fn.mockReset();
	bundle.mount.mockReset().mockImplementation((target: HTMLElement) => {
		mounted();
		target.innerHTML = '<p>страница</p>';
		return removed;
	});
	h.core.mockReset().mockImplementation(async (url) => {
		const auth = authAnswer(url);
		if (auth) return auth;
		if (url === '/api/modules') return answer(rows);
		if (url === '/api/modules/catalog') return answer(release);
		return json({ code: 'not_found', message: 'm' }, 404);
	});
	vi.stubGlobal('location', { href: 'http://router/hello', origin: 'http://router', pathname: '/hello' });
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

	it.each(['/x/x-foo', '/no-such', '/tunnels/a/b'])('%s ничей — «Нет такой страницы»', async (path) => {
		kit.path = path;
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
	rows = [row('running', { update: true })];
	const reply = holdModules();
	open(plain);
	await waitFor(() => expect(screen.getByText('страница ядра')).toBeInTheDocument());
	reply();
	// Значок обновлений считает по списку компонентов.
	await waitFor(() => expect(screen.getByRole('link', { name: 'Доступно обновлений: 1' })).toBeInTheDocument());
	hint('modules');
	await waitFor(() => expect(asked('/api/modules')).toBe(2));
	expect(asked('/api/modules/catalog')).toBe(0);
});

it('соглашение без входа: ядро о компонентах не спрашивают', async () => {
	kit.path = '/terms';
	h.core.mockImplementation(async () => json({ authenticated: false, methods: ['router'] }));
	open(plain);
	await waitFor(() => expect(screen.getByText('страница ядра')).toBeInTheDocument());
	expect(asked('/api/modules')).toBe(0);
});

it('с компонента на компонент: каждая страница — своя, со своим адресом', async () => {
	rows = [row('running'), row('running', { name: 'other', ui: { routes: ['/other'] }, entry: '/_x/other/1/index.js', menu: [] })];
	open();
	await waitFor(() => expect(mounted).toHaveBeenCalledTimes(1));
	kit.path = '/other/1';
	await waitFor(() => expect(mounted).toHaveBeenCalledTimes(2));
	expect(removed).toHaveBeenCalledTimes(1);
	const [target, ctx] = bundle.mount.mock.lastCall!;
	expect([target.dataset.module, ctx.path]).toEqual(['other', '/1']);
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

	it('удалили при открытой странице — «не установлен», поставили снова — страница', async () => {
		open();
		await waitFor(() => expect(shown()).toBeInTheDocument());
		await to();
		await waitFor(() => expect(screen.getByText(m.components_mark_absent())).toBeInTheDocument());
		expect([shown(), removed.mock.calls.length]).toEqual([null, 1]);
		await to(row('running'));
		await waitFor(() => expect(shown()).toBeInTheDocument());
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

	it('список не получен самим ядром — так и сказано, «Повторить» просит спросить сервер', async () => {
		kit.path = '/brandnew';
		release = catalog({ modules: [], receivedAt: null });
		open();
		await waitFor(() => expect(asked('/api/modules/catalog')).toBe(1));
		expect(screen.queryByRole('heading')).toBeNull();
		release = catalog({ modules: [], receivedAt: null, catalogError: { code: 'download_failed', message: 'сервер молчит' } });
		await to();
		await waitFor(() => expect(screen.getByText(`${m.components_load_failed()}: ${m.components_gate_unlisted()}`)).toBeInTheDocument());
		expect(screen.getByText(/сервер молчит/)).toBeInTheDocument();
		await retry();
		await waitFor(() => expect(asked('/api/update/check')).toBe(1));
		release = catalog({ modules: [{ name: 'brandnew', routes: ['/brandnew'], title: { ru: 'Новый', en: 'New' }, description: { ru: '', en: '' } }] });
		await to();
		await waitFor(() => expect(screen.getByRole('heading', { name: 'Новый' })).toBeInTheDocument());
	});
});
