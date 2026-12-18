import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';

const s = vi.hoisted((): Record<string, { set: (v: unknown) => void }> => ({}));
vi.mock('$lib/stores/firc', async () => {
	const { writable } = await import('svelte/store');
	const fircStatus = writable<unknown>(null);
	s.firc = fircStatus;
	return { fircStatus, watchFircStatus: () => () => {} };
});
vi.mock('$lib/stores/singbox', async () => {
	const { writable } = await import('svelte/store');
	const singboxStatus = writable<unknown>({ data: null, loading: false, error: null });
	s.singbox = singboxStatus;
	return { singboxStatus };
});
vi.mock('$lib/stores/deviceproxy', async () => {
	const { writable } = await import('svelte/store');
	const deviceProxyRuntime = writable<unknown>({ data: null, loading: false, error: null });
	s.proxy = deviceProxyRuntime;
	return { deviceProxyRuntime };
});

import RoutingCard from './RoutingCard.svelte';

const row = (name: string) => screen.getByRole('link', { name: new RegExp(name) });
const pill = (name: string) => row(name).querySelector('.badge')!;
const firc = (over: Record<string, unknown>) => ({ state: 'ready', minVersion: '0.9.0', selected: true, running: true, version: '0.9.1', webUi: { enabled: false }, op: {}, ...over });
const data = (d: unknown) => ({ data: d, loading: false, error: null });

beforeEach(() => {
	s.firc.set(null);
	s.singbox.set(data(null));
	s.proxy.set(data(null));
});

describe('RoutingCard', () => {
	it('работает: версия и активный выход; ссылки на свои разделы', () => {
		s.firc.set(firc({}));
		s.singbox.set(data({ installed: true, running: true, version: '1.12.0', tunnelCount: 0, proxyComponent: true, ndmsProxyEnabled: false }));
		s.proxy.set(data({ alive: true, activeTag: 'warp', defaultTag: 'direct' }));
		render(RoutingCard);
		expect(row('AWGM Route').textContent).toMatch(/работает/);
		expect(row('AWGM Route').textContent).toMatch(/Маршрутизация по доменам и спискам · v0\.9\.1/);
		expect(row('AWGM Route').getAttribute('href')).toBe('/routing?tab=firc');
		expect(row('Sing-box').textContent).toMatch(/работает/);
		expect(row('Sing-box').textContent).toMatch(/Подписки и прокси-выходы · v1\.12\.0/);
		expect(row('Sing-box').getAttribute('href')).toBe('/routing?tab=singbox');
		expect(row('Прокси для устройств').textContent).toMatch(/работает/);
		expect(row('Прокси для устройств').textContent).toMatch(/выбранный туннель · warp/);
		expect(screen.getByRole('link', { name: 'Вся маршрутизация' }).getAttribute('href')).toBe('/routing');
		expect(row('Прокси для устройств').getAttribute('href')).toBe('/routing?tab=fakeip&chip=inbounds');
	});

	it('есть обновление — через i18n, без литералов в коде', () => {
		s.firc.set(firc({ updateAvailable: true }));
		render(RoutingCard);
		expect(row('AWGM Route').textContent).toContain('Маршрутизация по доменам и спискам · v0.9.1 · есть обновление');
	});

	it('остановлено', () => {
		s.firc.set(firc({ running: false }));
		s.singbox.set(data({ installed: true, running: false, tunnelCount: 0, proxyComponent: true, ndmsProxyEnabled: false }));
		s.proxy.set(data({ alive: false, activeTag: '', defaultTag: '' }));
		render(RoutingCard);
		expect(row('AWGM Route').textContent).toMatch(/остановлен/);
		expect(row('Sing-box').textContent).toMatch(/остановлен/);
		expect(row('Прокси для устройств').textContent).toMatch(/выключен/);
	});

	it('не установлено', () => {
		s.firc.set(firc({ state: 'absent', running: false, version: undefined }));
		s.singbox.set(data({ installed: false, running: false, tunnelCount: 0, proxyComponent: false, ndmsProxyEnabled: false }));
		render(RoutingCard);
		expect(row('AWGM Route').textContent).toMatch(/не установлен/);
		expect(row('Sing-box').textContent).toMatch(/не установлен/);
		expect(pill('AWGM Route').classList.contains('state-off')).toBe(true);
	});
});
