import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { modules } from '$lib/stores/modules';
import { overviewOrder } from '$lib/components/overview';
import { get } from 'svelte/store';
import { proxy, shoesState } from '$lib/modules/shoes/fixtures.test-helper';
import Page from './+page.svelte';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/') }) };
});
vi.mock('$lib/api/tunnels', () => ({ list: () => new Promise(() => {}), system: () => new Promise(() => {}) }));
vi.mock('$lib/api/system', () => ({ getSystemStats: () => new Promise(() => {}), getTraffic: () => new Promise(() => {}) }));
vi.mock('$lib/api/moduleTunnels', () => ({ listModuleTunnels: () => new Promise(() => {}) }));

// Бандл компонента здесь не собран: его вход `overview` — настоящим компонентом из исходников.
vi.mock('/_x/shoes/1/index.js', async () => {
	const { mount, unmount } = await import('svelte');
	const { default: Feed } = await import('$lib/modules/shoes/OverviewProxies.svelte');
	return {
		overview: (target: HTMLElement, _: unknown, report: () => void) => {
			const app = mount(Feed, { target, props: { report } });
			return () => void unmount(app);
		},
	};
});

const module = (name: string, title?: string) => ({
	name,
	source: 'catalog',
	title: { ru: name, en: name },
	description: { ru: '', en: '' },
	state: 'running',
	actions: [],
	menu: [],
	...(title ? { card: { title: { ru: title, en: title }, href: `/${name}` } } : {}),
});

const headings = () => screen.getAllByRole('heading', { level: 2 }).map((e) => e.textContent!.trim());

beforeEach(() => {
	vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }));
	vi.stubGlobal(
		'fetch',
		vi.fn(async (url: string) => {
			if (url === '/api/modules') {
				return new Response(JSON.stringify([module('shoes', 'Маршрутизация'), module('freevpn', 'Бесплатные VPN'), module('hello')]));
			}
			if (url.startsWith('/api/m/shoes/') && url !== '/api/m/shoes/card') return new Response('[]', { status: 503 });
			if (url === '/api/m/shoes/card') return new Response('{"code":"unavailable","message":"нет ответа"}', { status: 503 });
			return new Response('{"rows":[{"label":"Смена сервера","value":"Включена"}]}');
		}),
	);
});
afterEach(() => vi.unstubAllGlobals());

describe('«Обзор»', () => {
	// Мутации: карточка каждому модулю; отказ одного убирает остальные; сброс ничего не делает.
	it('карточки ядра и модулей с `card`, сброс порядка', async () => {
		modules.invalidate();
		render(Page);
		expect(await screen.findByText('Смена сервера')).toBeTruthy();
		expect(await screen.findByText(/нет ответа/)).toBeTruthy();
		const all = ['Туннели', 'Трафик туннелей', 'Система', 'Маршрутизация', 'Бесплатные VPN'];
		expect(headings().sort()).toEqual([...all].sort());
		// И пустой ячейки модулю без карточки.
		expect(document.querySelectorAll('[data-card-id]')).toHaveLength(all.length);
		expect(screen.getByRole('link', { name: 'Бесплатные VPN' }).getAttribute('href')).toBe('/freevpn');

		const initial = headings();
		overviewOrder.drop('tunnels', 'right', 'after', ['tunnels', 'traffic', 'system', 'shoes', 'freevpn']);
		await vi.waitFor(() => expect(headings()).not.toEqual(initial));
		await fireEvent.click(screen.getByRole('button', { name: 'Сбросить порядок карточек' }));
		expect(headings()).toEqual(initial);
		expect(get(overviewOrder).right[0]).toBe('system');
	});
});

describe('«Обзор»: прокси движка', () => {
	const serve = (state: string, proxies: unknown[]) =>
		vi.stubGlobal(
			'fetch',
			vi.fn(async (url: string) => {
				const json = (v: unknown) => new Response(JSON.stringify(v));
				if (url === '/api/modules') return json([{ ...module('shoes'), state, entry: '/_x/shoes/1/index.js' }]);
				if (url === '/api/m/shoes/state') return json(shoesState());
				if (url === '/api/m/shoes/proxies') return json(proxies);
				return new Response('{"code":"unavailable","message":"x"}', { status: 503 });
			}),
		);

	// Мутации: карточка не появляется у сохранённого порядка; есть без прокси или у стоящего модуля.
	it('adds the card to a saved order only while the engine has proxies', async () => {
		overviewOrder.drop('system', 'left', 'after', ['tunnels', 'traffic', 'system']);
		serve('running', [proxy()]);
		modules.invalidate();
		const first = render(Page);
		await vi.waitFor(() => expect(headings()).toContain('Прокси'));
		expect(screen.getByRole('link', { name: 'Все прокси' })).toHaveAttribute('href', '/engine/shoes/proxy');
		first.unmount();

		for (const [state, proxies] of [['running', []], ['stopped', [proxy()]]] as const) {
			serve(state, [...proxies]);
			modules.invalidate();
			const page = render(Page);
			await vi.waitFor(() => expect(fetch).toHaveBeenCalledWith('/api/modules', expect.anything()));
			await new Promise((done) => setTimeout(done, 50));
			expect(headings()).not.toContain('Прокси');
			page.unmount();
		}
	});
});
