// Настоящие корневой layout, гард, страница и сторы; подменены fetch, EventSource, kit и сам бандл автора.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';

const h = vi.hoisted(() => ({ core: vi.fn<(url: string) => Promise<Response>>(), goto: vi.fn(), reload: vi.fn(), guards: new Set<(nav: unknown) => void>() }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://router/x/x-foo') }) };
});
vi.mock('$app/state', () => ({
	page: {
		get url() { return new URL(kit.path, 'http://router'); },
		get params() {
			const [, , name, ...rest] = kit.path.split('?')[0].split('/');
			return { name, path: rest.join('/') };
		},
		error: null,
		status: 200,
	},
}));
vi.mock('$app/navigation', () => ({ goto: h.goto, afterNavigate: vi.fn(), beforeNavigate: (fn: (nav: unknown) => void) => h.guards.add(fn) }));
vi.stubGlobal('fetch', h.core);

/** Слушатели потока ядра: по ним видно и доставку, и отписку. */
const stream = new Map<string, Set<(e: { data: string }) => void>>();
const emit = (name: string, data: unknown) => {
	for (const fn of stream.get(name) ?? []) fn({ data: JSON.stringify(data) });
};
vi.stubGlobal('EventSource', class {
	CLOSED = 2;
	readyState = 1;
	addEventListener(name: string, fn: (e: { data: string }) => void) {
		stream.set(name, (stream.get(name) ?? new Set()).add(fn));
	}
	removeEventListener(name: string, fn: (e: { data: string }) => void) {
		stream.get(name)?.delete(fn);
	}
	close() {
		stream.clear();
	}
});

import { createRawSnippet, mount as mountSvelte, unmount } from 'svelte';
import { locale, m } from '$lib/i18n';
import { coreAuth } from '$lib/stores/coreAuth';
import { modules as modulesStore } from '$lib/stores/modules';
import { LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import Layout from '../../routes/+layout.svelte';
import Page from '../../routes/x/[name]/[...path]/+page.svelte';
import type { ThirdPartyCtx } from './thirdParty';

const kit = $state({ path: '/x/x-foo' });

type Mount = (target: HTMLElement, ctx: ThirdPartyCtx) => unknown;
const v1 = vi.fn<Mount>();
const v2 = vi.fn<Mount>();
vi.mock('/_x/x-foo/1.0/index.js', () => ({ mount: v1 }));
vi.mock('/_x/x-foo/2.0/index.js', () => ({ mount: v2 }));
vi.mock('/_x/x-foo/no-export/index.js', () => ({ mount: undefined }));

const entry = (version: string) => `/_x/x-foo/${version}/index.js`;
const row = (over = {}) => ({
	name: 'x-foo',
	source: 'thirdParty',
	title: { ru: 'Чужой', en: 'Foreign' },
	description: { ru: '', en: '' },
	state: 'running',
	actions: ['stop', 'uninstall'],
	menu: [{ section: 'system', id: 'x-foo', href: '/x/x-foo', label: { ru: 'Чужой пункт', en: 'Foreign item' }, order: 900 }],
	entry: entry('1.0'),
	...over,
});

let rows: unknown[];
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });

const children = createRawSnippet(() => ({
	render: () => '<div></div>',
	setup: (target) => {
		const page = mountSvelte(Page, { target });
		return () => void unmount(page);
	},
}));
const open = () => render(Layout, { props: { children } });
/** Отказ страницы; полоса связи над ней — тоже alert. */
const refusal = () => document.querySelector('main [role="alert"]');

async function to(...next: unknown[]) {
	rows = next;
	emit('resource:invalidated', { resource: 'modules' });
	await vi.waitFor(() => expect(modulesStore.peek()).toMatchObject({ status: 'fresh', data: next }));
	await new Promise((done) => setTimeout(done));
}

/** Открыть и дождаться, пока бандл позовут. */
async function opened(fake = v1) {
	open();
	await waitFor(() => expect(fake).toHaveBeenCalledTimes(1));
	const [target, ctx] = fake.mock.calls[0];
	return { target, ctx };
}

beforeEach(() => {
	kit.path = '/x/x-foo';
	h.guards.clear();
	rows = [row()];
	for (const fn of [v1, v2, h.goto, h.reload]) fn.mockReset();
	h.goto.mockImplementation((path: string | URL) => {
		const { pathname, search } = new URL(path, 'http://router');
		kit.path = pathname + search;
		return Promise.resolve();
	});
	h.core.mockReset().mockImplementation(async (url) => {
		if (url === '/api/auth/status') return json({ authenticated: true, who: { login: 'admin', method: 'router' }, methods: ['router'] });
		if (url === '/api/auth/logout') return new Response(null, { status: 204 });
		if (url === '/api/modules') return json(rows);
		if (url === '/api/modules/catalog') return json({ modules: [{ name: 'hello', title: {}, description: {} }], external: [], operation: null, errors: {}, pending: null, installed: {} });
		if (url === '/api/m/x-foo/items') return json(['a']);
		return json({ code: 'not_found', message: 'm' }, 404);
	});
	vi.stubGlobal('location', { reload: h.reload, href: 'http://router/x/x-foo', origin: 'http://router', pathname: '/x/x-foo' });
	vi.spyOn(console, 'error').mockImplementation(() => {});
	// Вкладка новая: прежнего ответа в ней нет.
	modulesStore.applyMutationResponse(null as never);
});
afterEach(async () => {
	vi.restoreAllMocks();
	locale.set('ru');
	await coreAuth.logout();
});

/** Дать пройти склейке подсказок. */
const coalesced = () => new Promise((done) => setTimeout(done, LISTENER_COALESCE_MS + 20));

describe('tp_mount_gets_ctx_and_unmounts_on_leave', () => {
	it('ctx работает, а после ухода подписок нет и контейнер пуст', async () => {
		const [onHint, onData, onPath] = [vi.fn(), vi.fn(), vi.fn()];
		const order: string[] = [];
		v1.mockImplementation((target, ctx) => {
			target.innerHTML = '<p>содержимое автора</p>';
			ctx.onInvalidated('x-foo.items', onHint);
			ctx.onStream('x-foo.log', onData);
			ctx.onPath(onPath);
			return () => order.push(`stop:${target.textContent}:${stream.get('x-foo.log')?.size}`);
		});
		const { target, ctx } = await opened();
		expect(target).toBeInTheDocument();
		expect(target.dataset.module).toBe('x-foo');
		expect(ctx.locale).toBe('ru');
		expect(ctx.path).toBe('/');
		expect(await ctx.api.get('/items')).toEqual(['a']);
		expect(document.title).toBe('Чужой - AWG Manager');

		emit('resource:invalidated', { resource: 'x-foo.items' });
		emit('x-foo.log', { line: 1 });
		await coalesced();
		expect(onHint).toHaveBeenCalledTimes(1);
		expect(onData).toHaveBeenCalledExactlyOnceWith({ line: 1 });

		// Подсказка о компонентах без новой версии страницу не трогает.
		await to(row({ actions: [] }));
		expect([v1.mock.calls.length, order]).toEqual([1, []]);

		await to(row({ state: 'stopped' }));
		// Сначала функция автора — при живых подписках и содержимом.
		expect(order).toEqual(['stop:содержимое автора:1']);
		expect(target).toBeEmptyDOMElement();
		expect(stream.get('x-foo.log')?.size).toBe(0);
		emit('resource:invalidated', { resource: 'x-foo.items' });
		await coalesced();
		expect([onHint.mock.calls.length, onPath.mock.calls.length]).toEqual([1, 0]);

		// Поздний код автора: ни подписки, ни возврата человека на снятую страницу.
		ctx.onStream('x-foo.log', onData);
		ctx.navigate('/late');
		expect([stream.get('x-foo.log')?.size, h.goto.mock.calls.length]).toEqual([0, 0]);
	});

	it('отписка автора снимает только своё', async () => {
		const [first, second] = [vi.fn(), vi.fn()];
		const { ctx } = await opened();
		const off = ctx.onStream('x-foo.log', first);
		ctx.onStream('x-foo.log', second);
		off();
		off();
		emit('x-foo.log', 1);
		expect([first.mock.calls.length, second.mock.calls.length]).toEqual([0, 1]);
	});

	it('функция снятия бросила — строка в консоли, остальное снято', async () => {
		v1.mockImplementation((target, ctx) => {
			target.textContent = 'x';
			ctx.onStream('x-foo.log', () => {});
			return () => {
				throw new Error('автор ошибся');
			};
		});
		const { target } = await opened();
		await to(row({ state: 'stopped' }));
		expect(console.error).toHaveBeenCalledWith(expect.stringContaining('x-foo'), expect.objectContaining({ message: 'автор ошибся' }));
		expect(stream.get('x-foo.log')?.size).toBe(0);
		expect(target).toBeEmptyDOMElement();
		expect(screen.getByText(m.components_state_stopped())).toBeInTheDocument();
	});

	it('ушли, пока mount ещё ждал, — снятие всё равно позвано', async () => {
		let ready!: (stop: () => void) => void;
		v1.mockReturnValue(new Promise((done) => (ready = done)));
		await opened();
		await to(row({ state: 'stopped' }));
		const stop = vi.fn();
		ready(stop);
		await waitFor(() => expect(stop).toHaveBeenCalledTimes(1));
	});
});

it('tp_keys_only_own_prefix', async () => {
	const { ctx } = await opened();
	for (const key of ['firc.data', 'catalog', 'x-foo', 'x-foobar.items', 'x-fo.items', '']) {
		expect(() => ctx.onInvalidated(key, () => {}), key).toThrow(TypeError);
		expect(() => ctx.onStream(key, () => {}), key).toThrow(TypeError);
	}
});

describe('tp_navigate_stays_inside', () => {
	it.each([
		'/../tunnels', '//evil', '/a/../../x-bar', '/%2e%2e/tunnels', '/..\\tunnels', '/\\evil', '/\t/evil',
		'tunnels', '', '-bar', 'http://evil/', '/a?b=1', '/a#b',
	])('%j бросает', async (path) => {
		const { ctx } = await opened();
		expect(() => ctx.navigate(path)).toThrow(TypeError);
		expect(h.goto).not.toHaveBeenCalled();
	});

	it('внутри: страница не снимается, новый адрес приходит в onPath — и из navigate, и «назад»', async () => {
		const [stop, bad, onPath] = [vi.fn(), vi.fn(() => { throw new Error('x'); }), vi.fn()];
		v1.mockReturnValue(stop);
		const { ctx } = await opened();
		ctx.onPath(bad);
		ctx.onPath(onPath);
		ctx.navigate('/list/%D1%8F');
		expect(h.goto).toHaveBeenCalledExactlyOnceWith('/x/x-foo/list/%D1%8F');
		await waitFor(() => expect(onPath).toHaveBeenCalledExactlyOnceWith('/list/%D1%8F'));
		expect(ctx.path).toBe('/list/%D1%8F');
		kit.path = '/x/x-foo';
		await waitFor(() => expect(onPath).toHaveBeenLastCalledWith('/'));
		expect(onPath).toHaveBeenCalledTimes(2);
		expect([v1.mock.calls.length, stop.mock.calls.length]).toEqual([1, 0]);
	});

	it('go и url: адрес целиком, `?` — от текущего; path при этом прежний', async () => {
		kit.path = '/x/x-foo?tab=a';
		const { ctx } = await opened();
		const [onUrl, onPath] = [vi.fn(), vi.fn()];
		ctx.onUrl(onUrl);
		ctx.onPath(onPath);
		expect(ctx.url.search).toBe('?tab=a');
		kit.path = '/x/x-foo?tab=b';
		await waitFor(() => expect(onUrl).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ search: '?tab=b' })));
		expect(onPath).not.toHaveBeenCalled();
	});

	it('открыли сразу внутренний адрес', async () => {
		kit.path = '/x/x-foo/a/b';
		expect((await opened()).ctx.path).toBe('/a/b');
	});
});

it('notify: текст как текст, чужой вид — отказ', async () => {
	const { ctx } = await opened();
	ctx.notify('success', '<b>сохранено</b>');
	await waitFor(() => expect(screen.getByText('<b>сохранено</b>')).toBeInTheDocument());
	expect(() => ctx.notify('clearAll' as never, 'x')).toThrow(TypeError);
});

describe('tp_header_is_drawn_by_shell', () => {
	const heading = () => document.querySelector('main h1');

	it('без вызова — название из манифеста; с вызовом — заголовок, «Назад» и кнопки', async () => {
		const save = vi.fn();
		const { ctx, target } = await opened();
		expect(heading()).toHaveTextContent('Чужой');
		expect(target.contains(heading())).toBe(false);

		ctx.header({
			title: '<b>Список</b>',
			back: '/',
			actions: [{ label: 'Сохранить', kind: 'primary', onClick: save }, { label: 'Стереть', kind: 'danger', disabled: true, onClick: save }],
		});
		await waitFor(() => expect(heading()).toHaveTextContent('<b>Список</b>'));
		await waitFor(() => expect(document.title).toBe('<b>Список</b> - AWG Manager'));
		expect(screen.getByRole('link', { name: m.common_back() })).toHaveAttribute('href', '/x/x-foo/');
		expect(screen.getByRole('button', { name: 'Стереть' })).toBeDisabled();
		await fireEvent.click(screen.getByRole('button', { name: 'Сохранить' }));
		expect(save).toHaveBeenCalledExactlyOnceWith();

		// Второй вызов заменяет шапку, а не дополняет.
		ctx.header({});
		await waitFor(() => expect(heading()).toHaveTextContent('Чужой'));
		expect(screen.queryByRole('button', { name: 'Сохранить' })).toBeNull();
		expect(screen.queryByRole('link', { name: m.common_back() })).toBeNull();
	});

	it('обработчик отказал — строка в консоли с именем компонента', async () => {
		const { ctx } = await opened();
		ctx.header({ actions: [{ label: 'Сломать', onClick: async () => { throw new Error('ой'); } }] });
		await fireEvent.click(await screen.findByRole('button', { name: 'Сломать' }));
		await waitFor(() => expect(console.error).toHaveBeenCalledWith(expect.stringContaining('x-foo'), expect.objectContaining({ message: 'ой' })));
	});

	it('негодное — отказ, прежняя шапка на месте', async () => {
		const { ctx } = await opened();
		expect(() => ctx.header({ back: '/../../tunnels' })).toThrow(TypeError);
		expect(() => ctx.header({ actions: [{ label: 'a', kind: 'link' as never, onClick: () => {} }] })).toThrow(TypeError);
		expect(() => ctx.header({ actions: [{ label: 'a' } as never] })).toThrow(TypeError);
		expect(heading()).toHaveTextContent('Чужой');
	});

	it('новая версия начинает с чистой шапки, прежняя её не трогает', async () => {
		const { ctx } = await opened();
		ctx.header({ title: 'Прежняя' });
		await waitFor(() => expect(heading()).toHaveTextContent('Прежняя'));
		await to(row({ entry: entry('2.0') }));
		await waitFor(() => expect(v2).toHaveBeenCalledTimes(1));
		ctx.header({ title: 'Поздняя' });
		await new Promise((done) => setTimeout(done));
		expect(heading()).toHaveTextContent('Чужой');
	});
});

describe('tp_unsaved_asks_before_leave', () => {
	/** Уход на адрес; ответ — остановлен ли он. */
	function go(path: string, type = 'link'): boolean {
		const side = (p: string) => {
			const [, first, name] = p.split('/');
			return { url: new URL(p, 'http://router'), route: { id: first === 'x' ? '/x/[name]/[...path]' : `/${first}` }, params: first === 'x' ? { name } : {} };
		};
		const cancel = vi.fn();
		for (const guard of h.guards) guard({ type, from: side(kit.path), to: type === 'leave' ? null : side(path), cancel, willUnload: false });
		return cancel.mock.calls.length > 0;
	}

	it('спрашивает об уходе с компонента, а внутри него — нет', async () => {
		const { ctx } = await opened();
		expect(go('/tunnels')).toBe(false);
		ctx.unsaved(true);
		expect(go('/x/x-foo/list')).toBe(false);
		expect(go('', 'leave')).toBe(true);
		expect(screen.queryByText(m.third_page_unsaved())).toBeNull();
		// Маршрут у всех сторонних один: чужое имя — уже уход.
		expect(go('/x/x-bar')).toBe(true);
		expect(await screen.findByText(m.third_page_unsaved())).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: m.tunnel_unsaved_confirm() }));
		expect(h.goto).toHaveBeenCalledExactlyOnceWith(new URL('http://router/x/x-bar'), expect.anything());
		expect(go('/tunnels')).toBe(false);
	});

	it('beforeGo: страница сама останавливает переход — и внутри себя', async () => {
		const { ctx } = await opened();
		const off = ctx.beforeGo(({ to, cancel }) => to?.search === '?rule=2' && cancel());
		expect(go('/x/x-foo?rule=2')).toBe(true);
		expect(go('/x/x-foo?rule=1')).toBe(false);
		off();
		expect(go('/x/x-foo?rule=2')).toBe(false);
	});

	it('сохранили или страницу сменила новая версия — вопроса нет', async () => {
		const { ctx } = await opened();
		ctx.unsaved(true);
		ctx.unsaved(false);
		expect(go('/tunnels')).toBe(false);
		ctx.unsaved(true);
		expect(go('/tunnels')).toBe(true);
		await to(row({ entry: entry('2.0') }));
		await waitFor(() => expect(v2).toHaveBeenCalledTimes(1));
		ctx.unsaved(true);
		expect(go('/tunnels')).toBe(false);
	});
});

describe('tp_confirm', () => {
	const question = { title: 'Стереть?', text: 'Список <b>пропадёт</b>.', confirmLabel: 'Стереть', danger: true };

	it('согласие, отказ и второй вопрос поверх первого', async () => {
		const { ctx } = await opened();
		const yes = ctx.confirm(question);
		expect(await screen.findByText(question.text)).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: 'Стереть' }));
		expect(await yes).toBe(true);
		await waitFor(() => expect(screen.queryByText(question.text)).toBeNull());

		const first = ctx.confirm(question);
		const second = ctx.confirm({ ...question, title: 'Второй' });
		expect(await first).toBe(false);
		await fireEvent.click(await screen.findByRole('button', { name: m.common_cancel() }));
		expect(await second).toBe(false);
	});

	it('страницу сняли — ответ «нет», окна не осталось; после снятия вопроса нет вовсе', async () => {
		const { ctx } = await opened();
		const pending = ctx.confirm(question);
		await screen.findByText(question.text);
		await to(row({ entry: entry('2.0') }));
		expect(await pending).toBe(false);
		expect(await ctx.confirm(question)).toBe(false);
		await waitFor(() => expect(screen.queryByText(question.text)).toBeNull());
		expect(() => ctx.confirm({ title: 'a', text: 'b' } as never)).toThrow(TypeError);
	});
});

describe('tp_failure_keeps_shell', () => {
	it.each([
		['файла нет', { entry: entry('missing') }, m.third_page_load, null],
		['нет mount', { entry: entry('no-export') }, m.third_page_export, null],
		['mount бросил', {}, m.third_page_mount, /Error: сломалось/],
	])('%s', async (_, over, reason, details) => {
		let target!: HTMLElement;
		v1.mockImplementation(async (el, ctx) => {
			target = el;
			el.textContent = 'наполовину';
			ctx.onStream('x-foo.log', () => {});
			await Promise.resolve();
			throw new Error('сломалось');
		});
		rows = [row(over)];
		open();
		await waitFor(() => expect(refusal()).toHaveTextContent(reason()));
		if (details) {
			expect(refusal()).toHaveTextContent(details);
			expect(target).toBeEmptyDOMElement();
			expect(stream.get('x-foo.log')?.size).toBe(0);
		}
		expect(screen.getByRole('heading', { name: 'Чужой' })).toBeInTheDocument();
		expect(screen.getByRole('banner')).toBeInTheDocument();
		expect(screen.getByRole('link', { name: /Чужой пункт/ })).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: m.page_reload() }));
		expect(h.reload).toHaveBeenCalledTimes(1);
	});

	it('поставили исправленную версию — страница открывается без перезагрузки', async () => {
		rows = [row({ entry: entry('no-export') })];
		open();
		await waitFor(() => expect(refusal()).toBeInTheDocument());
		await to(row({ entry: entry('2.0') }));
		await waitFor(() => expect(v2).toHaveBeenCalledTimes(1));
		expect(refusal()).toBeNull();
	});
});

describe('tp_remount_on_locale_and_version', () => {
	it('язык', async () => {
		const stop = vi.fn();
		v1.mockReturnValue(stop);
		const { target } = await opened();
		locale.set('en');
		await waitFor(() => expect(v1).toHaveBeenCalledTimes(2));
		expect(stop).toHaveBeenCalledTimes(1);
		const [again, ctx] = v1.mock.calls[1];
		expect(ctx.locale).toBe('en');
		// Новый контейнер: `attachShadow` на прежнем бросил бы.
		expect(again).not.toBe(target);
	});

	it('язык: страница с onLocale остаётся на месте', async () => {
		const { ctx } = await opened();
		const onLocale = vi.fn();
		const off = ctx.onLocale(onLocale);
		expect(ctx.title).toBe('Чужой пункт');
		locale.set('en');
		await waitFor(() => expect(onLocale).toHaveBeenCalledExactlyOnceWith('en'));
		expect([ctx.locale, ctx.title, v1.mock.calls.length]).toEqual(['en', 'Foreign item', 1]);
		off();
		locale.set('ru');
		await waitFor(() => expect(v1).toHaveBeenCalledTimes(2));
	});

	it('версия: прежняя снята, ставится новый бандл', async () => {
		const stop = vi.fn();
		v1.mockReturnValue(stop);
		await opened();
		await to(row({ entry: entry('2.0') }));
		await waitFor(() => expect(v2).toHaveBeenCalledTimes(1));
		expect([stop.mock.calls.length, v1.mock.calls.length]).toEqual([1, 1]);
	});
});

it('tp_unmount_when_not_running', async () => {
	const stop = vi.fn();
	v1.mockReturnValue(stop);
	await opened();
	await to(row({ state: 'failed' }));
	expect(stop).toHaveBeenCalledTimes(1);
	await to(row());
	await waitFor(() => expect(v1).toHaveBeenCalledTimes(2));
});

it('нет entry — «У компонента нет страницы» и ссылка', async () => {
	rows = [row({ entry: undefined })];
	open();
	await waitFor(() => expect(screen.getByText(m.third_page_none())).toBeInTheDocument());
	const links = screen.getAllByRole('link', { name: m.nav_item_updates() });
	expect(links.find((a) => a.closest('main'))).toHaveAttribute('href', '/updates');
});

it('компонент выпуска по адресу /x/ — «Нет такой страницы»', async () => {
	kit.path = '/x/hello';
	rows = [row({ name: 'hello', source: 'catalog', entry: undefined })];
	open();
	await waitFor(() => expect(screen.getByRole('heading', { name: m.page_not_found() })).toBeInTheDocument());
});
