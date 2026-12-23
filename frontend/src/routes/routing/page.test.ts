// Адрес страницы «Маршрутизация» всегда называет открытую вкладку: по нему
// живут F5, заголовок и подсветка меню.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { get } from 'svelte/store';

const h = await vi.hoisted(async () => {
	const { writable, readable } = await import('svelte/store');
	const page = writable({ url: new URL('http://router/routing') });
	return {
		page,
		readable,
		fresh: (data: unknown) => readable({ data, status: 'fresh', error: null, lastFetchedAt: 1 }),
		goto: (to: string | URL) => page.set({ url: new URL(to, 'http://router') }),
		staging: writable<{ hasDraft: boolean } | null>(null),
		modeSwitch: writable({ phase: 'idle' }),
		policies: writable<{ data: unknown[] | null }>({ data: null }),
		clients: writable<{ data: unknown[] | null }>({ data: null }),
		blank: { default: () => {} },
	};
});

vi.mock('$app/stores', () => ({ page: h.page }));
vi.mock('$app/navigation', () => ({ goto: h.goto }));
vi.mock('$lib/api/client', () => ({ api: { getGeoFiles: async () => [], refreshRouting: async () => ({ missing: [] }) } }));
vi.mock('$lib/stores/routing', () => ({
	routing: h.readable({ accessPolicies: [], policyDevices: [], policyInterfaces: [], clientRoutes: [], tunnels: [], missing: [] }),
	accessPoliciesStore: h.policies,
	clientRoutesStore: h.clients,
	subscribeRouting: () => () => {},
	invalidateAllRouting: () => {},
	routingClientVpnTabReady: h.readable(true),
}));
vi.mock('$lib/stores/singboxRouter', () => ({
	singboxRouter: {
		reloadStatus: async () => {}, reloadSettings: async () => {}, staging: h.staging,
		status: h.readable({ ruleCount: 1 }), settings: h.readable({ routingMode: 'tproxy', routingEngine: 'singbox' }),
	},
}));
vi.mock('$lib/stores/system', () => ({ systemInfo: h.fresh({ singbox: { installed: true } }) }));
vi.mock('$lib/stores/autolist', () => ({ autolistStatus: h.fresh(null) }));
vi.mock('$lib/stores/settings', () => ({ settings: h.readable({}) }));
vi.mock('$lib/stores/firc', () => ({ fircOwnsRouting: () => false, fircStatus: h.readable({ state: 'absent' }), fircStatusError: h.readable(null), watchFircStatus: () => () => {} }));
vi.mock('$lib/stores/modeSwitch', () => ({ modeSwitch: h.modeSwitch, modeSwitchBusy: (s: { phase: string }) => s.phase !== 'idle' }));
vi.mock('$lib/firc-ui/FircUiRoot.svelte', () => ({ hasUnsavedFircUi: () => false }));
vi.mock('$lib/components/sb-router', () => ({ SingboxRouterRedesignPage: () => {} }));
vi.mock('$lib/components/autolist', () => ({ AutolistTab: () => {} }));
vi.mock('$lib/components/fakeip/FakeIPTab.svelte', () => h.blank);
vi.mock('$lib/components/routing/ModeSwitchHost.svelte', () => h.blank);
vi.mock('./AccessPoliciesTab.svelte', () => h.blank);
vi.mock('./ClientRoutesTab.svelte', () => h.blank);
vi.mock('./GeoDataTab.svelte', () => h.blank);
vi.mock('./FircRouterPanel.svelte', () => h.blank);

// jsdom не знает ResizeObserver, а он нужен ряду вкладок.
vi.stubGlobal('ResizeObserver', class {
	observe() {}
	unobserve() {}
	disconnect() {}
});

import { m } from '$lib/i18n';
import Page from './+page.svelte';

const tab = () => get(h.page).url.searchParams.get('tab');
const heading = () => screen.getByRole('heading', { level: 1 }).textContent?.trim();

/** Страница читает адрес и из стора, и из window.location. */
function open(path: string) {
	window.history.replaceState(null, '', path);
	h.goto(path);
	return render(Page);
}

beforeEach(() => {
	localStorage.clear();
	h.staging.set(null);
	h.modeSwitch.set({ phase: 'idle' });
});

describe('любимая вкладка', () => {
	it('AWGM Route остаётся в адресе: после F5 открывается он, а не любимая', async () => {
		localStorage.setItem('awgm.routing.favoriteTab', 'clientvpn');
		const first = open('/routing');
		await waitFor(() => expect(tab()).toBe('clientvpn'));

		h.goto('/routing?tab=firc');
		await waitFor(() => expect(heading()).toBe('AWGM Route'));
		expect(tab()).toBe('firc');

		first.unmount();
		open(get(h.page).url.pathname + get(h.page).url.search);
		await waitFor(() => expect(heading()).toBe('AWGM Route'));
		expect(tab()).toBe('firc');
	});

	it('без любимой адрес AWGM Route — голый путь', async () => {
		open('/routing?tab=firc');
		await waitFor(() => expect(tab()).toBeNull());
	});
});

describe('счётчики вкладок', () => {
	/** Подпись вкладки вместе с числом (строка замера рисует все вкладки всегда). */
	const label = (name: string) =>
		[...document.querySelectorAll('button.tab')].map((b) => b.textContent!.replace(/\s+/g, ' ').trim()).find((s) => s.startsWith(name));

	it('данных нет — нет и числа; пришли — число на месте', async () => {
		open('/routing');
		expect(label('VPN для устройств')).toBe('VPN для устройств');
		expect(label('Политики доступа')).toBe('Политики доступа');

		h.clients.set({ data: [{ enabled: true }, { enabled: false }] });
		h.policies.set({ data: [{}, {}, {}] });
		await waitFor(() => expect(label('VPN для устройств')).toMatch(/^VPN для устройств ?1$/));
		expect(label('Политики доступа')).toMatch(/^Политики доступа ?3$/);
	});
});

describe('отказ сменить вкладку', () => {
	it('«Остаться»: адрес и заголовок — открытой вкладки', async () => {
		h.staging.set({ hasDraft: true });
		open('/routing?tab=singbox');
		await waitFor(() => expect(heading()).toBe('Sing-box'));

		h.goto('/routing?tab=policy');
		await fireEvent.click(await screen.findByRole('button', { name: 'Остаться' }));
		await waitFor(() => expect(tab()).toBe('singbox'));
		expect(heading()).toBe('Sing-box');
	});

	it('идёт смена режима: переход не сработал, и адрес это показывает', async () => {
		open('/routing?tab=singbox');
		await waitFor(() => expect(heading()).toBe('Sing-box'));
		h.modeSwitch.set({ phase: 'running' });

		h.goto('/routing?tab=policy');
		await waitFor(() => expect(tab()).toBe('singbox'));
		expect(heading()).toBe('Sing-box');
	});

	it('раздел FakeIP из ссылки меню: «Остаться» убирает его из адреса, «Уйти» — сохраняет', async () => {
		const chip = () => get(h.page).url.searchParams.get('chip');
		h.staging.set({ hasDraft: true });
		open('/routing?tab=singbox');
		await waitFor(() => expect(heading()).toBe('Sing-box'));

		h.goto('/routing?tab=fakeip&chip=inbounds');
		await fireEvent.click(await screen.findByRole('button', { name: 'Остаться' }));
		await waitFor(() => expect(chip()).toBeNull());
		expect(tab()).toBe('singbox');

		h.goto('/routing?tab=fakeip&chip=inbounds');
		await fireEvent.click(await screen.findByRole('button', { name: m.routing_page_leave() }));
		await waitFor(() => expect(tab()).toBe('fakeip'));
		expect(chip()).toBe('inbounds');
	});
});
