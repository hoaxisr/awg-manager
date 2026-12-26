import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { modules } from '$lib/stores/modules';
import { overviewOrder } from '$lib/components/overview';
import { get } from 'svelte/store';
import Page from './+page.svelte';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/') }) };
});
vi.mock('$lib/api/tunnels', () => ({ list: () => new Promise(() => {}), system: () => new Promise(() => {}) }));
vi.mock('$lib/api/system', () => ({ getSystemStats: () => new Promise(() => {}), getTraffic: () => new Promise(() => {}) }));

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
			if (url === '/api/m/shoes/card') return new Response('{"code":"unavailable","message":"нет ответа"}', { status: 503 });
			return new Response('{"rows":[{"label":"Замена сервера","value":"Включена"}]}');
		}),
	);
});
afterEach(() => vi.unstubAllGlobals());

describe('«Обзор»', () => {
	// Мутации: карточка каждому модулю; отказ одного убирает остальные; сброс ничего не делает.
	it('карточки ядра и модулей с `card`, сброс порядка', async () => {
		modules.invalidate();
		render(Page);
		expect(await screen.findByText('Замена сервера')).toBeTruthy();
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
