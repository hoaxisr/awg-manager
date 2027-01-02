// Страницы бандла: какая открыта, что она знает об адресе и как спрашивает об уходе.
import '$lib/test-utils/dom';
import { flushSync, type Component } from 'svelte';
import { get } from 'svelte/store';
import { afterEach, expect, it, vi } from 'vitest';
import { locale, m } from '$lib/i18n';
import { fakeCtx } from './fakeCtx.test-helper';
import { feed, pages } from './index';
import { menuTitle } from './menuTitle';
import { page as state } from './state.svelte';
import { page as store } from './stores';
import List from './testPages/List.svelte';
import One, { hooks } from './testPages/One.svelte';

const url = (path: string) => new URL(path, location.origin);
const list = vi.fn(async () => ({ default: List as Component }));
const mount = pages({ '/foo': list, '/foo/[id]': async () => ({ default: One as Component }) });

async function settled() {
	await new Promise((done) => setTimeout(done));
	flushSync();
}

let close: (() => void) | undefined;
async function open(path: string) {
	const ctx = fakeCtx(path);
	const target = document.createElement('div');
	close = await mount(target, ctx);
	const go = async (to: string) => {
		ctx.onUrl.mock.lastCall![0](url(to));
		await settled();
	};
	return { ctx, go, text: () => target.textContent?.trim() };
}
afterEach(() => close?.());

it('адрес сменился — открылась другая страница, с params и query', async () => {
	const { go, text } = await open('/foo');
	expect(text()).toBe('list');
	await go('/foo/%D1%8F%2F1?tab=b');
	expect(text()).toBe('one я/1 b');
	expect([state.route.id, get(store).params.id]).toEqual(['/foo/[id]', 'я/1']);
	await go('/foo/2');
	expect(text()).toBe('one 2');
	await go('/foo');
	expect(text()).toBe('list');
});

it('адреса, которого у компонента нет, — «нет такой страницы»', async () => {
	const { go, text } = await open('/foo/a/b');
	expect(text()).toContain(m.page_not_found());
	await go('/foo');
	expect(text()).toBe('list');
});

it('ушли, пока прежняя страница грузилась, — открыта последняя', async () => {
	const { go, text } = await open('/foo/1');
	let late = () => {};
	list.mockImplementationOnce(() => new Promise((done) => (late = () => done({ default: List as Component }))));
	await go('/foo');
	await go('/foo/2');
	late();
	await settled();
	expect(text()).toBe('one 2');
});

it('afterNavigate: при открытии и после каждого перехода, пока страница стоит', async () => {
	const arrive = (hooks.arrive = vi.fn());
	const { go } = await open('/foo/1');
	flushSync();
	expect(arrive).toHaveBeenCalledTimes(1);
	await go('/foo/2');
	expect(arrive).toHaveBeenCalledTimes(2);
	await go('/foo');
	expect(arrive).toHaveBeenCalledTimes(3);
	await go('/foo?tab=b');
	expect(arrive).toHaveBeenCalledTimes(3);
});

it('уход: вид перехода, откуда и куда', async () => {
	const { ctx } = await open('/foo/1');
	const [asked, cancel] = [vi.fn(), vi.fn()];
	hooks.leave = asked;
	const leave = ctx.beforeGo.mock.lastCall![0];
	leave({ to: url('/foo/2'), unload: false, cancel });
	leave({ to: url('/else'), delta: -1, unload: false, cancel });
	leave({ to: null, unload: true, cancel });
	expect(asked.mock.calls.map(([n]) => [n.type, n.from.params.id, n.to?.route.id, n.to?.params.id, n.delta, n.willUnload])).toEqual([
		['goto', '1', '/foo/[id]', '2', undefined, false],
		['popstate', '1', null, undefined, -1, false],
		['leave', '1', undefined, undefined, undefined, true],
	]);
	asked.mock.calls[0][0].cancel();
	expect(cancel).toHaveBeenCalledTimes(1);
});

it('язык меняется на месте, вместе с названием', async () => {
	const { ctx } = await open('/foo');
	expect([locale.current, menuTitle()]).toEqual(['ru', 'Foo']);
	ctx.onLocale.mock.lastCall![0]('en');
	expect(locale.current).toBe('en');
	ctx.onLocale.mock.lastCall![0]('ru');
});

it('feed: вход для «Обзора» отдаёт report своему компоненту', async () => {
	const report = vi.fn();
	const stop = await feed<string>(async () => ({ default: One as Component<{ report: (view: string) => void }> }))(document.createElement('div'), fakeCtx(), report);
	flushSync();
	expect(report).toHaveBeenCalledWith('one');
	stop();
});
