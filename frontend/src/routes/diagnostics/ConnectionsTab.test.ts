import { it, expect, vi, afterEach } from 'vitest';
import { render, fireEvent, waitFor, cleanup } from '@testing-library/svelte';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import type { ConnectionsResponse } from '$lib/types';
import Tab from './ConnectionsTab.svelte';
import {
	hasDimension,
	normalizeView,
	patchFilters,
	emptyFilters,
	endpoint,
	defaults,
} from '$lib/utils/connectionsView';
const flow = {
	protocol: 'tcp',
	src: '10.0.0.1',
	srcPort: 1234,
	dst: '1.1.1.1',
	dstPort: 443,
	clientKey: '10.0.0.1',
	clientName: 'Phone',
	clientMac: '',
	routeClass: 'direct' as const,
	state: 'ESTABLISHED',
	interface: 'wan',
	tunnelId: '',
	tunnelName: '',
	bytes: 3,
	bytesIn: 1,
	bytesOut: 2,
	ttl: 1,
	packets: 2,
};
function fixture(n = 1): ConnectionsResponse {
	const b = { key: flow.clientKey, label: 'Phone', count: n, bytesIn: n, bytesOut: 2 * n };
	return {
		stats: { total: n, protocols: { tcp: n, udp: 0, icmp: 0 }, direct: n, local: 0, singbox: 0, tunneled: 0 },
		monitor: {
			clients: [b],
			routes: [{ ...b, key: '@direct' }],
			interval: 0,
			accounting: true,
			sources: 1,
			matches: 1,
			panel: true,
		},
		byTunnel: [],
		byClient: [b],
		byDst: [],
		tunnels: {},
		connections: Array.from({ length: n }, (_, i) => ({ ...flow, srcPort: 1234 + i })),
		pagination: { total: n, offset: 0, limit: 200, returned: n },
		fetchedAt: new Date().toISOString(),
	};
}
afterEach(() => {
	cleanup();
	vi.useRealTimers();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
	localStorage.clear();
});
function setup(n = 1) {
	vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
	const get = vi.spyOn(api, 'getConnections').mockResolvedValue(fixture(n));
	const ui = render(Tab, { props: { title: 'Connections' } });
	return { get, ui };
}
it('sanitizes stored settings and exclusive flags', () => {
	expect(normalizeView({ cols: ['proto'], sort: 'bogus' })).toEqual(defaults());
	expect(
		patchFilters({ ...emptyFilters(), hideWait: true, vpn: true }, { state: 'TIME_WAIT', tunnel: 'wg' }),
	).toMatchObject({ vpn: false, hideWait: false });
	expect(endpoint('2001:db8::1', 80)).toBe('[2001:db8::1]:80');
});
it('combines source and route, preserves them when hiding devices', async () => {
	const { ui, get } = setup();
	await fireEvent.click(await ui.findByText('Phone', { selector: '.device span' }));
	await fireEvent.click(ui.container.querySelector('.cm-route-legend button')!);
	expect(get.mock.calls.at(-1)?.[0]).toMatchObject({ clientKey: flow.src, tunnel: 'direct', offset: 0 });
	await fireEvent.click(ui.getByLabelText(m.cm_devices()));
	expect(ui.container.querySelector('aside')).toBeNull();
	expect(ui.container.querySelectorAll('.cm-filter-chip')).toHaveLength(2);
	expect(localStorage.getItem('awgm.connections.view.v1.legacy')).not.toContain(flow.src);
});
it('cancel does not kill, duplicate confirmation sends one DELETE', async () => {
	const kill = vi.spyOn(api, 'killConnection').mockImplementation(() => new Promise(() => {}));
	const { ui } = setup();
	await waitFor(() => expect(ui.container.querySelector('.kill-btn')).toBeTruthy());
	const open = () => fireEvent.click(ui.container.querySelector('.kill-btn')!);
	await open();
	await fireEvent.click(ui.getByText(m.common_cancel()));
	expect(kill).not.toHaveBeenCalled();
	await open();
	const confirm = ui.getByText(m.connections_kill());
	confirm.click();
	confirm.click();
	expect(kill).toHaveBeenCalledTimes(1);
});
it('renders a full 200 row page', async () => {
	const { ui, get } = setup(200);
	await waitFor(() => expect(ui.container.querySelectorAll('.row')).toHaveLength(200), { timeout: 5000 });
	expect(get).toHaveBeenCalledTimes(1);
});

it('ignores a superseded response, and manual filtering works on pause', async () => {
	const { get, ui } = setup();
	await waitFor(() => expect(ui.container.querySelector('.row')).toBeTruthy());
	await fireEvent.click(ui.getByLabelText(m.cm_pause()));
	let finish!: (v: ConnectionsResponse) => void;
	get.mockImplementationOnce(
		() =>
			new Promise((resolve) => {
				finish = resolve;
			}),
	);
	await fireEvent.click(ui.getByText(/^UDP/));
	await fireEvent.click(ui.getByText(/^TCP/, { selector: 'button' }));
	expect(get.mock.calls[1][1]?.aborted).toBe(true);
	finish(fixture(3));
	await new Promise((resolve) => setTimeout(resolve, 10));
	expect(ui.container.querySelectorAll('.row')).toHaveLength(1);
	expect(get).toHaveBeenCalledTimes(3);
});
it('recovers after the last page disappears', async () => {
	const { get, ui } = setup();
	await waitFor(() => expect(ui.container.querySelector('.row')).toBeTruthy());
	const page = fixture();
	page.pagination.total = 201;
	get.mockResolvedValueOnce(page);
	await fireEvent.click(ui.getByLabelText(m.connections_refresh_aria()));
	await fireEvent.click(ui.getAllByText(new RegExp(m.connections_next()))[0]);
	await waitFor(() => expect(get).toHaveBeenCalledTimes(4));
	expect(get.mock.calls.slice(-2).map(([p]) => p?.offset)).toEqual([200, 0]);
});
it('keeps stale rows protected and permits retry', async () => {
	const { get, ui } = setup();
	await waitFor(() => expect(ui.container.querySelector('.row')).toBeTruthy());
	get.mockRejectedValueOnce(new Error('offline'));
	await fireEvent.click(ui.getByLabelText(m.connections_refresh_aria()));
	await ui.findByText(m.cm_retry());
	expect(ui.container.querySelector<HTMLButtonElement>('.kill-btn')?.disabled).toBe(true);
	await fireEvent.click(ui.getByText(m.cm_retry()));
	await waitFor(() => expect(ui.container.querySelector<HTMLButtonElement>('.kill-btn')?.disabled).toBe(false));
});

it('preserves search and applies an exact destination on drill-down while paused', async () => {
	vi.stubGlobal('scrollTo', vi.fn());
	localStorage.setItem(
		'awgm.connections.view.v1',
		JSON.stringify({ stats: true, dimension: 'destination', metric: 'bytesIn' }),
	);
	const { get, ui } = setup();
	const result = fixture();
	const totals = { count: 1, counted: 1, bytesIn: 12, bytesOut: 7 };
	result.monitor!.scope = { ...totals, sources: 1, routes: [{ ...totals, key: '@direct' }] };
	const ranked = structuredClone(result);
	ranked.monitor!.analytics = {
		...totals,
		dimension: 'destination',
		metric: 'bytesIn',
		offset: 0,
		unique: 1,
		items: [{ ...totals, key: 'dns:example.org' }],
	};
	get.mockImplementation(async (p) => (p?.presentation === 'analytics' ? ranked : result));
	await waitFor(() => expect(ui.container.querySelector('.row')).toBeTruthy());
	await fireEvent.click(ui.getByLabelText(m.cm_pause()));
	await fireEvent.click(ui.getByLabelText(m.connections_refresh_aria()));
	await waitFor(() => expect((ui.getByText(m.ca_analysis()) as HTMLButtonElement).disabled).toBe(false));
	await fireEvent.input(ui.getByLabelText(m.cm_search()), { target: { value: 'example' } });
	await fireEvent.click(ui.getByText(m.ca_analysis()));
	await waitFor(() => expect(ui.container.querySelector('button.rank')).toBeTruthy());
	expect(get.mock.calls.at(-1)?.[0]).toMatchObject({
		presentation: 'analytics',
		dimension: 'destination',
		metric: 'bytesIn',
		clients: false,
		search: 'example',
	});
	await fireEvent.click(ui.container.querySelector('button.rank')!);
	await waitFor(() => expect(ui.container.querySelector('.row')).toBeTruthy());
	expect(get.mock.calls.at(-1)?.[0]).toMatchObject({
		presentation: 'monitor',
		destinationKey: 'dns:example.org',
		offset: 0,
		search: 'example',
	});
	expect(ui.getByLabelText(m.cm_resume())).toBeTruthy();
	expect(localStorage.getItem('awgm.connections.view.v1.legacy')).not.toContain('example');
});
it('keeps compatible filters and discards obsolete preferences', () => {
	expect(normalizeView({ stats: true, dimension: 'bad', metric: 'bogus' })).toEqual(defaults());
	const vpn = patchFilters(emptyFilters(), { vpn: true });
	expect(patchFilters(vpn, { routeKey: 't:all' }).vpn).toBe(true);
	expect(patchFilters(vpn, { routeKey: '@local' }).vpn).toBe(false);
	expect(patchFilters({ ...vpn, routeKey: 't:a' }, { onlyDirect: true }).routeKey).toBe('');
});

it('separates active management from observed engine capabilities', () => {
	const r = {
		configured: 'singbox',
		active: 'singbox',
		mode: 'fakeip-tun',
		state: 'active',
		clash: 'available',
		selection: false,
		firc: false,
		singbox: true,
	};
	expect(hasDimension(r, 'fircGroup')).toBe(false);
	expect(hasDimension(r, 'rule')).toBe(true);
	expect(hasDimension(r, 'selection')).toBe(false);
	expect(hasDimension({ ...r, selection: true }, 'selection')).toBe(true);
	expect(hasDimension({ ...r, firc: true }, 'group')).toBe(true);
	expect(hasDimension({ ...r, active: '', singbox: false }, 'outbound')).toBe(false);
	expect(hasDimension(undefined, 'selection')).toBe(false);
	const f = patchFilters({ ...emptyFilters(), groupId: 'prev', search: 'phone' }, { selectionKey: 'choice:demo' });
	expect(f).toMatchObject({ engine: 'singbox', groupId: '', search: 'phone' });
	expect(patchFilters(f, { engine: 'firc' })).toMatchObject({ selectionKey: '', search: 'phone' });
});

it('late DNS refresh updates open panel when unpaused, skips when paused, and stops on disappear or reuse', async () => {
	vi.useFakeTimers();
	vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
	const fircRouting = {
		configured: 'firc',
		active: 'firc',
		state: 'active',
		mode: 'fakeip',
		clash: '',
		firc: true,
		singbox: false,
		selection: false,
	};
	const makeResp = (row: Partial<typeof flow> & { flowId?: string; generation?: string; engine?: string; poolRisk?: boolean; domain?: string; fakeIp?: string } | null): ConnectionsResponse => {
		const rows = row ? [{ ...flow, ...row }] : [];
		return {
			stats: { total: rows.length, protocols: { tcp: rows.length, udp: 0, icmp: 0 }, direct: 0, local: 0, singbox: 0, tunneled: rows.length },
			monitor: {
				clients: [],
				routes: [],
				routing: fircRouting,
				interval: 0,
				accounting: true,
				sources: rows.length,
				matches: rows.length,
				panel: true,
			},
			byTunnel: [],
			byClient: [],
			byDst: [],
			tunnels: {},
			connections: rows,
			pagination: { total: rows.length, offset: 0, limit: 200, returned: rows.length },
			fetchedAt: new Date().toISOString(),
		};
	};

	const poolRow = {
		flowId: 'f1',
		generation: '0:1',
		engine: 'firc',
		poolRisk: true,
		domain: '',
		fakeIp: '',
		bytesIn: 100,
		bytesOut: 50,
	};
	const lateRow = {
		...poolRow,
		flowId: 'f2',
		poolRisk: false,
		domain: 'late.example',
		fakeIp: '198.18.0.2',
		bytesIn: 150,
		bytesOut: 70,
	};
	const explain = vi.spyOn(api, 'explainConnection').mockImplementation(async (id) =>
		id === 'f2'
			? {
					flowId: 'f2',
					status: 'snapshot',
					steps: [{ kind: 'dns', value: 'late.example', source: 'dns', confidence: 'correlated' }],
				}
			: {
					flowId: id,
					status: 'snapshot',
					steps: [{ kind: 'pool', value: '198.18.0.0/15', source: 'firc', confidence: 'inferred' }],
				},
	);

	// 1. Unpaused: late DNS refresh updates open panel
	const get = vi
		.spyOn(api, 'getConnections')
		.mockResolvedValueOnce(makeResp(poolRow))
		.mockResolvedValueOnce(makeResp(lateRow));
	const ui = render(Tab, { props: { title: 'Connections' } });
	await vi.advanceTimersByTimeAsync(0);
	await fireEvent.click(ui.container.querySelector('button.open-flow')!);
	await vi.advanceTimersByTimeAsync(0);
	expect(ui.getByText(m.rx_pool())).toBeTruthy();

	await vi.advanceTimersByTimeAsync(3500);
	expect(get).toHaveBeenCalledTimes(2);
	expect(explain).toHaveBeenLastCalledWith('f2', expect.any(AbortSignal));
	expect(ui.getByText('late.example', { selector: 'li small' })).toBeTruthy();
	ui.unmount();
	localStorage.clear();

	// 2. Paused: no auto-refresh
	get.mockReset().mockResolvedValue(makeResp(poolRow));
	const pausedUi = render(Tab, { props: { title: 'Connections' } });
	await vi.advanceTimersByTimeAsync(0);
	await fireEvent.click(pausedUi.container.querySelector('button.open-flow')!);
	await vi.advanceTimersByTimeAsync(0);
	await fireEvent.click(pausedUi.getByLabelText(m.cm_pause()));
	await vi.advanceTimersByTimeAsync(10000);
	expect(get).toHaveBeenCalledTimes(1);
	pausedUi.unmount();
	localStorage.clear();

	// 3. Disappeared flow: stops after missing
	get
		.mockReset()
		.mockResolvedValueOnce(makeResp(poolRow))
		.mockResolvedValueOnce(makeResp(null));
	const goneUi = render(Tab, { props: { title: 'Connections' } });
	await vi.advanceTimersByTimeAsync(0);
	await fireEvent.click(goneUi.container.querySelector('button.open-flow')!);
	await vi.advanceTimersByTimeAsync(0);
	await vi.advanceTimersByTimeAsync(3500);
	expect(get).toHaveBeenCalledTimes(2);
	expect(goneUi.getByText(m.cm_missing())).toBeTruthy();
	await vi.advanceTimersByTimeAsync(10000);
	expect(get).toHaveBeenCalledTimes(2);
	goneUi.unmount();
	localStorage.clear();

	// 4. Reused flow (changed generation or decreased bytes): marked missing and stops
	get
		.mockReset()
		.mockResolvedValueOnce(makeResp(poolRow))
		.mockResolvedValueOnce(makeResp({ ...poolRow, flowId: 'f9', generation: '0:2', bytesIn: 10, bytesOut: 5 }));
	const reusedUi = render(Tab, { props: { title: 'Connections' } });
	await vi.advanceTimersByTimeAsync(0);
	await fireEvent.click(reusedUi.container.querySelector('button.open-flow')!);
	await vi.advanceTimersByTimeAsync(0);
	await vi.advanceTimersByTimeAsync(3500);
	expect(get).toHaveBeenCalledTimes(2);
	expect(reusedUi.getByText(m.cm_missing())).toBeTruthy();
	await vi.advanceTimersByTimeAsync(10000);
	expect(get).toHaveBeenCalledTimes(2);
	reusedUi.unmount();
});

it('uses read-only explainConnection probe for no-generation flow without reloading list or marking missing', async () => {
	vi.useFakeTimers();
	vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
	const fircRouting = {
		configured: 'firc',
		active: 'firc',
		state: 'active',
		mode: 'fakeip',
		clash: '',
		firc: true,
		singbox: false,
		selection: false,
	};
	const noGenRow = {
		...flow,
		flowId: 'ng1',
		generation: '',
		engine: 'firc',
		poolRisk: true,
		domain: '',
		fakeIp: '',
		realIp: '',
		bytesIn: 100,
		bytesOut: 50,
	};
	const get = vi.spyOn(api, 'getConnections').mockResolvedValue({
		stats: { total: 1, protocols: { tcp: 1, udp: 0, icmp: 0 }, direct: 0, local: 0, singbox: 0, tunneled: 1 },
		monitor: {
			clients: [],
			routes: [],
			routing: fircRouting,
			interval: 0,
			accounting: true,
			sources: 1,
			matches: 1,
			panel: true,
		},
		byTunnel: [],
		byClient: [],
		byDst: [],
		tunnels: {},
		connections: [noGenRow],
		pagination: { total: 1, offset: 0, limit: 200, returned: 1 },
		fetchedAt: new Date().toISOString(),
	});
	const explain = vi
		.spyOn(api, 'explainConnection')
		.mockResolvedValueOnce({
			flowId: 'ng1',
			status: 'snapshot',
			steps: [{ kind: 'pool', value: '198.18.0.0/15', source: 'firc', confidence: 'inferred' }],
		})
		.mockResolvedValueOnce({
			flowId: 'ng1',
			status: 'snapshot',
			steps: [
				{ kind: 'dns', value: 'late-nogen.example', source: 'dns', confidence: 'correlated' },
				{ kind: 'fake', value: '198.18.0.5', source: 'dns', confidence: 'correlated' },
			],
		});

	const ui = render(Tab, { props: { title: 'Connections' } });
	await vi.advanceTimersByTimeAsync(0);
	await fireEvent.click(ui.container.querySelector('button.open-flow')!);
	await vi.advanceTimersByTimeAsync(0);
	expect(get).toHaveBeenCalledTimes(1);
	expect(explain).toHaveBeenCalledTimes(1);
	expect(ui.getByText(m.cx_pool())).toBeTruthy();

	await vi.advanceTimersByTimeAsync(3500);
	expect(get).toHaveBeenCalledTimes(1);
	expect(explain).toHaveBeenCalledTimes(2);
	expect(explain).toHaveBeenLastCalledWith('ng1', expect.any(AbortSignal));
	expect(ui.queryByText(m.cm_missing())).toBeNull();
	expect(ui.getByText('late-nogen.example', { selector: 'li small' })).toBeTruthy();
	expect(ui.queryByText(m.cx_pool())).toBeNull();
	expect(ui.queryByText(new RegExp(m.ce_add()))).toBeNull();
	ui.unmount();
});

it('renders PageHeader and toolbar actions when no page header context is provided', async () => {
	vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
	vi.spyOn(api, 'getConnections').mockResolvedValue(fixture());
	const ui = render(Tab);
	await waitFor(() => expect(ui.container.querySelector('.row')).toBeTruthy());
	const header = ui.container.querySelector('.page-header');
	expect(header).toBeTruthy();
	expect(ui.container.querySelectorAll('h1')).toHaveLength(1);
	expect(header?.querySelector('h1')?.textContent).toBe(m.diag_tab_connections());
	expect(header?.querySelector('.actions')).toBeTruthy();
	expect(ui.container.querySelector('.cm-toolbar-row')).toBeNull();
	expect(ui.getByText(m.ca_monitor())).toBeTruthy();
	expect(ui.getByText(m.ca_analysis())).toBeTruthy();
	expect(ui.getByLabelText(m.cm_pause())).toBeTruthy();
	expect(ui.getByLabelText(m.connections_refresh_aria())).toBeTruthy();
});

it('renders only toolbar without duplicate h1 when diagnostics page header context is present', async () => {
	vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
	vi.spyOn(api, 'getConnections').mockResolvedValue(fixture());
	const ctx = new Map<string, unknown>([['awgm:diagnostics-page-header', true]]);
	const ui = render(Tab, { props: { title: 'Connections' }, context: ctx });
	await waitFor(() => expect(ui.container.querySelector('.row')).toBeTruthy());
	expect(ui.container.querySelector('.page-header')).toBeNull();
	expect(ui.container.querySelectorAll('h1')).toHaveLength(0);
	const toolbar = ui.container.querySelector('.cm-toolbar-row');
	expect(toolbar).toBeTruthy();
	expect(toolbar?.textContent).toContain(m.ca_monitor());
	expect(toolbar?.textContent).toContain(m.ca_analysis());
	expect(ui.getByLabelText(m.cm_pause())).toBeTruthy();
	expect(ui.getByLabelText(m.connections_refresh_aria())).toBeTruthy();
});
