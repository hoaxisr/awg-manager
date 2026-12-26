// «Туннели» — одна страница разделов: порядок, видимость по движку, общий
// поиск и порядок автопроверок.
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { SingboxTunnel, SystemTunnel, ExternalTunnel, TunnelListItem } from '$lib/types';

const h = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	const polling = <T>(data: T) => {
		const state = writable({ data, status: 'fresh', error: null, lastFetchedAt: 1, consecutiveFailures: 0 });
		return {
			state,
			store: {
				subscribe: state.subscribe,
				refetch: vi.fn(() => Promise.resolve()),
				invalidate: vi.fn(),
				applyMutationResponse: vi.fn(),
				peek: vi.fn(),
			},
		};
	};
	const calls: string[] = [];
	const api: Record<string, unknown> = {
		checkConnectivity: vi.fn((id: string) => {
			calls.push(`awg:${id}`);
			return Promise.resolve({ connected: true, latency: 10 });
		}),
		fircGetRouteTunnels: vi.fn(() => Promise.resolve([{ id: 'f1', description: 'Office', device: 'tunvless1', enable: true }])),
		fircGetRouteStates: vi.fn(() => Promise.resolve([])),
	};
	return {
		page: writable({ url: new URL('http://router/tunnels') }),
		tunnels: polling<unknown>(null),
		system: polling<unknown>(null),
		sbStatus: polling<unknown>(null),
		sbTunnels: polling<unknown>(null),
		subs: polling<unknown>([]),
		connectivity: writable(new Map()),
		unsettled: writable(new Set()),
		fircStatus: writable<unknown>(null),
		goto: vi.fn(),
		importConfig: vi.fn(),
		calls,
		triggerDelayCheck: vi.fn((tag: string) => {
			calls.push(`sb:${tag}`);
			return Promise.resolve();
		}),
		api: new Proxy(api, {
			get: (target, key: string) => (target[key] ??= vi.fn(() => new Promise(() => {}))),
		}),
	};
});

vi.mock('$app/stores', () => ({ page: h.page }));
vi.mock('$app/navigation', () => ({ goto: h.goto }));
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$lib/stores/legacyTunnels', () => ({
	tunnels: {
		...h.tunnels.store,
		connectivityMap: { subscribe: h.connectivity.subscribe },
		unsettled: { subscribe: h.unsettled.subscribe },
		linkGeneration: () => 0,
		updateConnectivity: vi.fn(),
		importConfig: h.importConfig,
		start: vi.fn(() => Promise.resolve()),
	},
}));
vi.mock('$lib/stores/system', () => ({ systemInfo: h.system.store }));
vi.mock('$lib/stores/singbox', async (orig) => ({
	...(await orig<typeof import('$lib/stores/singbox')>()),
	singboxStatus: h.sbStatus.store,
	singboxTunnels: h.sbTunnels.store,
	triggerDelayCheck: h.triggerDelayCheck,
}));
vi.mock('$lib/stores/subscriptions', () => ({ subscriptionsStore: h.subs.store }));
vi.mock('$lib/stores/firc', async (orig) => ({
	...(await orig<typeof import('$lib/stores/firc')>()),
	fircStatus: h.fircStatus,
	watchFircStatus: () => () => {},
	refreshFircStatus: () => Promise.resolve(),
}));
// Модалки и баннер проверяются своими тестами.
vi.mock('$lib/components/tunnels/TunnelPageModals.svelte', () => ({ default: () => {} }));
vi.mock('$lib/components/singbox', () => ({ SingboxInstallBanner: () => {} }));

vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));

import Page from './+page.svelte';

const awg = (id: string, name: string, endpoint: string): TunnelListItem => ({
	id,
	name,
	type: 'awg',
	status: 'running',
	enabled: true,
	endpoint,
	address: '10.0.0.2/32',
	lastHandshake: new Date().toISOString(),
	pingCheck: { status: 'alive', restartCount: 0, failCount: 0, failThreshold: 3 },
});
const sys: SystemTunnel = { id: 'Wireguard0', interfaceName: 'Wireguard0', description: 'Home', status: 'down', connected: false, mtu: 1420 };
const ext: ExternalTunnel = { interfaceName: 'awg9', tunnelNumber: 9, isAWG: true, endpoint: 'x.example:1', rxBytes: 0, txBytes: 0 };
const sb = (over: Partial<SingboxTunnel> = {}): SingboxTunnel => ({
	tag: 'fi-helsinki',
	protocol: 'vless',
	server: 'fi.example',
	port: 443,
	security: 'reality',
	transport: 'tcp',
	listenPort: 1080,
	proxyInterface: 'Proxy0',
	connectivity: { connected: true, latency: null },
	kernelInterface: 't2s0',
	running: true,
	...over,
});

const T = {
	awg: m.tunnels_awg_section_title(),
	sb: m.tunnels_sb_section_title(),
	firc: m.tunnels_firc_section_title(),
	system: m.tunnels_system_section_title(),
	external: m.tunnels_external_section_title(),
};
const order = [T.awg, T.sb, T.firc, T.system, T.external];

function headings(): string[] {
	return screen
		.queryAllByRole('heading', { level: 2 })
		.map((el) => order.find((title) => el.textContent?.trim().startsWith(title)) ?? el.textContent ?? '');
}

function open(href = '/tunnels', opts: { system?: SystemTunnel[]; external?: ExternalTunnel[] } = {}) {
	h.page.set({ url: new URL(href, 'http://router') });
	h.tunnels.state.update((s) => ({
		...s,
		data: {
			tunnels: [awg('awg0', 'NL-Amsterdam', 'nl.example:51820'), awg('awg1', 'DE-Berlin', 'de.example:51820')],
			system: opts.system ?? [sys],
			external: opts.external ?? [ext],
		},
	}));
	return render(Page);
}

beforeEach(() => {
	vi.clearAllMocks();
	h.calls.length = 0;
	h.system.state.update((s) => ({
		...s,
		data: { version: '3.0.0', goArch: 'arm64', kernelModuleExists: true, kernelModuleLoaded: true, backendAvailability: { nativewg: true, kernel: true } },
	}));
	h.sbStatus.state.update((s) => ({ ...s, data: { installed: true, running: false } }));
	h.sbTunnels.state.update((s) => ({ ...s, data: [sb()] }));
	h.fircStatus.set({ state: 'ready', selected: false, running: true });
});

describe('«Туннели»: разделы', () => {
	it('порядок: AWG → Sing-box → AWGM Route → Системные → Найденные', async () => {
		open();
		await waitFor(() => expect(headings()).toEqual(order));
	});

	it('маршрутизацией владеет firc → нет Sing-box', async () => {
		h.fircStatus.set({ state: 'ready', selected: true, running: true });
		open();
		await waitFor(() => expect(headings()).toContain(T.firc));
		expect(headings()).not.toContain(T.sb);
	});

	it('sing-box запущен → нет AWGM Route', async () => {
		h.sbStatus.state.update((s) => ({ ...s, data: { installed: true, running: true } }));
		open();
		await waitFor(() => expect(headings()).toContain(T.sb));
		expect(headings()).not.toContain(T.firc);
	});

	it('пакет firc не установлен → нет AWGM Route', async () => {
		h.fircStatus.set({ state: 'absent', selected: false, running: false });
		open();
		await waitFor(() => expect(headings()).toContain(T.sb));
		expect(headings()).not.toContain(T.firc);
	});

	it('системных и найденных нет — нет и разделов', async () => {
		open('/tunnels', { system: [], external: [] });
		await waitFor(() => expect(headings()).toEqual([T.awg, T.sb, T.firc]));
	});
});

describe('«Туннели»: поиск', () => {
	it('«nl» оставляет NL-Amsterdam, «zzz» — «Ничего не найдено», очистка всё возвращает', async () => {
		open();
		await waitFor(() => expect(headings()).toEqual(order));
		const search = screen.getByRole('searchbox');

		await fireEvent.input(search, { target: { value: 'nl' } });
		await waitFor(() => expect(headings()).toEqual([T.awg]));
		expect(screen.getByText('NL-Amsterdam')).toBeTruthy();
		expect(screen.queryByText('DE-Berlin')).toBeNull();

		await fireEvent.input(search, { target: { value: 'zzz' } });
		await waitFor(() => expect(headings()).toEqual([]));
		expect(screen.getByText(m.tunnels_search_nothing())).toBeTruthy();

		await fireEvent.input(search, { target: { value: '' } });
		await waitFor(() => expect(headings()).toEqual(order));
		expect(screen.queryByText(m.tunnels_search_nothing())).toBeNull();
	});

	it('поиск находит туннель AWGM Route по описанию', async () => {
		open();
		await waitFor(() => expect(headings()).toEqual(order));
		await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'office' } });
		await waitFor(() => expect(headings()).toEqual([T.firc]));
	});
});

describe('«Туннели»: опрос активного у подписок в авторежиме', () => {
	it('перечитанный список с тем же набором не перезапускает опрос', async () => {
		const api = h.api;
		const now = vi.fn(() => Promise.resolve({ now: 'a' }));
		api.getSubscriptionActiveNow = now;
		const auto = () => ({ id: 's1', label: 'S', mode: 'urltest', enabled: true, activeMember: 'a', members: [{ tag: 'a' }], memberTags: ['a'] });
		h.subs.state.update((s) => ({ ...s, data: [auto()] }));
		try {
			open();
			await waitFor(() => expect(now).toHaveBeenCalledTimes(1));
			h.subs.state.update((s) => ({ ...s, data: [auto()] }));
			await new Promise((r) => setTimeout(r, 50));
			expect(now).toHaveBeenCalledTimes(1);
		} finally {
			h.subs.state.update((s) => ({ ...s, data: [] }));
			delete api.getSubscriptionActiveNow;
		}
	});
});

describe('«Туннели»: импорт перетаскиванием', () => {
	const drop = async () => {
		let added!: (t: { id: string; name: string }) => void;
		h.importConfig.mockReturnValueOnce(new Promise((r) => (added = r)));
		const view = open();
		const file = { name: 'nl.conf', text: () => Promise.resolve('[Interface]') };
		await fireEvent.drop(screen.getByTestId('awg-import-drop'), { dataTransfer: { files: [file] } });
		await waitFor(() => expect(h.importConfig).toHaveBeenCalled());
		return { ...view, added: () => added({ id: 'awg9', name: 'nl' }) };
	};

	it('добавлен — открывается карточка', async () => {
		const { added } = await drop();
		added();
		await waitFor(() => expect(h.goto).toHaveBeenCalledWith('/tunnels/awg9'));
	});

	it('ушли со страницы, пока шёл импорт, — обратно не тащим', async () => {
		const { added, unmount } = await drop();
		unmount();
		added();
		await new Promise((r) => setTimeout(r, 20));
		expect(h.goto).not.toHaveBeenCalled();
	});
});

describe('«Туннели»: автопроверки', () => {
	it('проверка связи AWG при открытии, задержки sing-box — после запуска всех AWG', async () => {
		open();
		await waitFor(() => expect(h.calls).toContain('sb:fi-helsinki'), { timeout: 2000 });
		const firstSb = h.calls.indexOf('sb:fi-helsinki');
		expect(h.calls.slice(0, firstSb).sort()).toEqual(['awg:awg0', 'awg:awg1']);
	});

	it('туннель с идущей операцией не проверяется, пока не придёт свежий снимок', async () => {
		h.unsettled.set(new Set(['awg0']));
		try {
			open();
			await waitFor(() => expect(h.calls).toContain('sb:fi-helsinki'), { timeout: 2000 });
			expect(h.calls).not.toContain('awg:awg0');
			h.unsettled.set(new Set());
			await waitFor(() => expect(h.calls).toContain('awg:awg0'), { timeout: 2000 });
		} finally {
			h.unsettled.set(new Set());
		}
	});

	it('волна задержек — по всем запущенным выходам, поиск её не повторяет', async () => {
		h.sbTunnels.state.update((st) => ({ ...st, data: [sb(), sb({ tag: 'se-stockholm', server: 'se.example' }), sb({ tag: 'off', running: false })] }));
		open();
		await waitFor(() => expect(h.triggerDelayCheck).toHaveBeenCalledTimes(2), { timeout: 2000 });
		expect(h.triggerDelayCheck.mock.calls.map((c) => c[0]).sort()).toEqual(['fi-helsinki', 'se-stockholm']);

		const search = screen.getByRole('searchbox');
		await fireEvent.input(search, { target: { value: 'zzz' } });
		await waitFor(() => expect(headings()).toEqual([]));
		await fireEvent.input(search, { target: { value: 'helsinki' } });
		await waitFor(() => expect(headings()).toEqual([T.sb]));
		await fireEvent.input(search, { target: { value: '' } });
		await waitFor(() => expect(headings()).toEqual(order));
		await new Promise((r) => setTimeout(r, 500));
		expect(h.triggerDelayCheck).toHaveBeenCalledTimes(2);
	});
});

describe('«Туннели»: поиск и фоновые проверки', () => {
	it('поиск не перезапускает проверки связи системных туннелей', async () => {
		const check = h.api.checkSystemTunnelConnectivity as ReturnType<typeof vi.fn>;
		check.mockImplementation(() => Promise.resolve({ connected: true, latency: 5 }));
		open('/tunnels', { system: [{ ...sys, status: 'up' }], external: [] });
		await waitFor(() => expect(check).toHaveBeenCalledTimes(1));
		const search = screen.getByRole('searchbox');
		for (const q of ['n', 'nl', 'zzz', 'nl', '']) {
			await fireEvent.input(search, { target: { value: q } });
			await waitFor(() => expect(screen.queryAllByRole('heading', { level: 2 }).length).toBeGreaterThanOrEqual(0));
		}
		await new Promise((r) => setTimeout(r, 300));
		expect(check).toHaveBeenCalledTimes(1);
	});

	it('маршрутизацией владеет firc — задержки sing-box не запрашиваются', async () => {
		h.fircStatus.set({ state: 'ready', selected: true, running: true });
		open();
		await waitFor(() => expect(h.calls).toContain('awg:awg0'));
		await new Promise((r) => setTimeout(r, 600));
		expect(h.triggerDelayCheck).not.toHaveBeenCalled();
	});
});

describe('«Туннели»: скорость', () => {
	// Без истории до второго опроса стоял бы ноль, а прореженный ряд графика показал бы максимум минуты.
	it('последняя точка загруженной истории', async () => {
		const points = Array.from({ length: 120 }, (_, t) => ({ t, rx: 1_000_000, tx: 1_000_000 }));
		points.push({ t: 120, rx: 125_000, tx: 12_500 });
		(h.api.getTraffic as ReturnType<typeof vi.fn>).mockResolvedValue({ points, stats: {} });
		open('/tunnels', { system: [], external: [] });
		h.tunnels.state.update((s) => ({ ...s, data: { tunnels: [awg('rate1', 'Speedy', 'x.example:1')], system: [], external: [] } }));
		expect(await screen.findByText('↓ 1 Мбит/с')).toBeTruthy();
		expect(screen.getByText('↑ 100 Кбит/с')).toBeTruthy();
	});
});

describe('«Туннели»: без элементов вида', () => {
	it('нет переключателя вида, плашек и мини-графиков', () => {
		const src = readFileSync(resolve(process.cwd(), 'src/routes/tunnels/+page.svelte'), 'utf8');
		expect(src).not.toMatch(/LayoutViewToggle|StatStrip|TrafficSparkline/);
	});
});
