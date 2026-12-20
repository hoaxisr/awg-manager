import { it, expect, vi, afterEach } from 'vitest';
import { render, fireEvent, cleanup } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { api } from '$lib/api/client';
import Panel from './ConnectionDetailsPanel.svelte';
import { patchFilters, emptyFilters, groupConnections } from '$lib/utils/connectionsView';
const conn = {
	flowId: 'a',
	protocol: 'tcp',
	src: '10.0.0.1',
	srcPort: 1234,
	dst: '198.18.0.2',
	dstPort: 443,
	clientKey: '10.0.0.1',
	clientName: 'Phone',
	clientMac: '',
	routeClass: 'tunnel' as const,
	state: 'ESTABLISHED',
	interface: 'nwg5',
	tunnelId: 'awg',
	tunnelName: 'Test',
	bytes: 3,
	bytesIn: 1,
	bytesOut: 2,
	ttl: 1,
	packets: 2,
	engine: 'firc',
	groupId: 'g',
	fircGroup: 'Demo',
	domain: 'example.org',
	fakeIp: '198.18.0.2',
};
const props = { conn, onKill: vi.fn(), onFilterClient: vi.fn(), onClose: vi.fn(), onGroup: vi.fn() };
afterEach(() => {
	cleanup();
	vi.useRealTimers();
	vi.restoreAllMocks();
});
it('shows actual DNAT, leaves other addresses in DNS details and exposes group filter', async () => {
	const apiCall = vi.spyOn(api, 'explainConnection').mockResolvedValue({
		flowId: 'a',
		status: 'snapshot',
		steps: [
			{
				kind: 'dnat',
				source: 'conntrack_nat',
				confidence: 'confirmed',
				value: '198.18.0.2:443',
				detail: '192.0.2.3:443',
			},
			{ kind: 'dns', value: 'example.org', source: 'dns', confidence: 'correlated' },
		],
		addresses: ['192.0.2.4', '192.0.2.3'],
	});
	const ui = render(Panel, { props });
	expect(await ui.findByText('198.18.0.2:443 → 192.0.2.3:443')).toBeTruthy();
	expect(ui.getByText('192.0.2.4')).toBeTruthy();
	expect(ui.queryByText(new RegExp(m.co_ip()))).toBeNull();
	await fireEvent.click(ui.getByText(m.rx_onlygroup()));
	expect(props.onGroup).toHaveBeenCalledOnce();
	expect(apiCall).toHaveBeenCalledOnce();
});
it('aborts pending explanation on close', async () => {
	const call = vi.spyOn(api, 'explainConnection').mockImplementation(() => new Promise(() => {}));
	const ui = render(Panel, { props });
	ui.unmount();
	expect(call.mock.calls[0][1].aborted).toBe(true);
});
it('keeps the timeline without evidence', async () => {
	vi.spyOn(api, 'explainConnection').mockRejectedValue(new Error('offline'));
	const ui = render(Panel, { props });
	expect(await ui.findByText(m.cm_retry())).toBeTruthy();
	expect(ui.getByText(m.rx_why())).toBeTruthy();
});
it('separates groups with equal names and a common egress', () => {
	const rows = [conn, { ...conn, groupId: 'other' }];
	expect(groupConnections(rows, 'fircGroup')).toHaveLength(2);
	expect(groupConnections(rows, 'engine')).toHaveLength(1);
	expect(patchFilters({ ...emptyFilters(), groupId: 'g' }, { engine: 'singbox' }).groupId).toBe('');
});

it('treats explicit proxy dst as a local listener and keeps fallback target unconfirmed', () => {
	const ui = render(Panel, {
		props: {
			...props,
			conn: {
				...conn,
				flowId: '',
				mode: 'socks',
				dst: '127.0.0.1',
				dstPort: 1080,
				domain: 'example.org',
				targetIP: '',
				fakeIp: '',
			},
		},
	});
	expect(ui.container.querySelector('h2')?.textContent).toBe('example.org');
	const timeline = ui.container.querySelector('ol')!;
	const destination = [...timeline.querySelectorAll('li')].find((li) =>
		li.querySelector('small')?.textContent?.includes('example.org'),
	)!;
	expect(destination.getAttribute('title')).toBe(`${m.rx_correlated()} · singbox_clash`);
	const technical = [...ui.container.querySelectorAll('details')].find((d) =>
		d.querySelector('summary')?.textContent?.includes(m.rx_technical()),
	)!;
	expect(technical.textContent).toContain(m.cx_listener());
	expect(technical.textContent).toContain('127.0.0.1:1080');
});

it('marks explicit proxy fallback destination unknown when no target is known', () => {
	const ui = render(Panel, {
		props: {
			...props,
			conn: {
				...conn,
				flowId: '',
				mode: 'mixed',
				dst: '127.0.0.1',
				dstPort: 7890,
				domain: '',
				targetIP: '',
				fakeIp: '',
			},
		},
	});
	expect(ui.container.querySelector('h2')?.textContent).toBe(m.ce_un());
	const timeline = ui.container.querySelector('ol')!;
	const destination = [...timeline.querySelectorAll('li')].find((li) =>
		li.querySelector('small')?.textContent?.includes(m.ce_un()),
	)!;
	expect(destination.getAttribute('title')).toBe(`${m.rx_missing()} · singbox_clash`);
	expect(destination.className).toContain('soft');
});

it('explains an inferred router exit once and identifies the transport', async () => {
	vi.spyOn(api, 'explainConnection').mockResolvedValue({
		flowId: 'a',
		status: 'snapshot',
		steps: [
			{ kind: 'client', detail: '10.20.0.1:51001', source: 'conntrack', confidence: 'confirmed' },
			{ kind: 'system', source: 'conntrack', confidence: 'inferred' },
			{ kind: 'interface', detail: 'eth3', source: 'router_route', confidence: 'inferred' },
		],
	});
	const ui = render(Panel, {
		props: {
			...props,
			conn: {
				...conn,
				origin: 'transport',
				owner: 'Test VPN',
				engine: 'system',
				interface: 'eth3',
				routeClass: 'direct',
				routeSource: 'router_route',
			},
		},
	});
	expect(await ui.findByText(m.cm_iface() + ' eth3')).toBeTruthy();
	expect(ui.getAllByText(m.co_route(), { exact: false })).toHaveLength(1);
	expect(ui.getByText([m.co_router(), m.co_transport(), 'Test VPN'].join(' · '))).toBeTruthy();
});

it('updates timeline when new flowId brings DNS evidence and skips redundant calls on identical evidence', async () => {
	const base = {
		...conn,
		flowId: 'f1',
		generation: '0:1',
		domain: '',
		fakeIp: '',
		realIp: '192.0.2.3',
		poolRisk: false,
	};
	const call = vi.spyOn(api, 'explainConnection').mockImplementation(async (id) =>
		id === 'f1'
			? {
					flowId: 'f1',
					status: 'snapshot',
					steps: [{ kind: 'pool', value: '198.18.0.0/15', source: 'firc', confidence: 'inferred' }],
				}
			: {
					flowId: 'f3',
					status: 'snapshot',
					steps: [{ kind: 'dns', value: 'late.example', source: 'dns', confidence: 'correlated' }],
				},
	);
	const ui = render(Panel, { props: { ...props, conn: base } });
	expect(await ui.findByText(m.rx_pool())).toBeTruthy();
	expect(call).toHaveBeenCalledTimes(1);

	await ui.rerender({ ...props, conn: { ...base, flowId: 'f2', bytes: 99, bytesIn: 50 } });
	await Promise.resolve();
	expect(call).toHaveBeenCalledTimes(1);
	expect(ui.getByText(m.rx_pool())).toBeTruthy();

	await ui.rerender({
		...props,
		conn: { ...base, flowId: 'f3', domain: 'late.example', fakeIp: '198.18.0.2' },
	});
	expect(await ui.findByText('late.example', { selector: 'li small' })).toBeTruthy();
	expect(call).toHaveBeenCalledTimes(2);
	expect(call).toHaveBeenLastCalledWith('f3', expect.any(AbortSignal));
});

it('schedules bounded late-DNS refresh (max 2) and cancels on pause, dnsReason, missing, or unmount', async () => {
	vi.useFakeTimers();
	const onNeedRefresh = vi.fn();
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
	const poolConn = { ...conn, generation: '0:7', domain: '', fakeIp: '', poolRisk: true };
	vi.spyOn(api, 'explainConnection').mockResolvedValue({
		flowId: 'a',
		status: 'snapshot',
		steps: [{ kind: 'pool', value: '198.18.0.0/15', source: 'firc', confidence: 'inferred' }],
	});

	const ui = render(Panel, { props: { ...props, conn: poolConn, routing: fircRouting, onNeedRefresh } });
	await vi.advanceTimersByTimeAsync(0);
	expect(onNeedRefresh).toHaveBeenCalledTimes(0);

	await vi.advanceTimersByTimeAsync(3500);
	expect(onNeedRefresh).toHaveBeenCalledTimes(1);
	await vi.advanceTimersByTimeAsync(3500);
	expect(onNeedRefresh).toHaveBeenCalledTimes(2);
	await vi.advanceTimersByTimeAsync(10000);
	expect(onNeedRefresh).toHaveBeenCalledTimes(2);
	ui.unmount();

	onNeedRefresh.mockClear();
	const pausedUi = render(Panel, {
		props: { ...props, conn: poolConn, routing: fircRouting, paused: true, onNeedRefresh },
	});
	await vi.advanceTimersByTimeAsync(10000);
	expect(onNeedRefresh).not.toHaveBeenCalled();
	pausedUi.unmount();

	const gapUi = render(Panel, {
		props: { ...props, conn: poolConn, routing: { ...fircRouting, dnsReason: 'gap' }, onNeedRefresh },
	});
	await vi.advanceTimersByTimeAsync(10000);
	expect(onNeedRefresh).not.toHaveBeenCalled();
	gapUi.unmount();

	const missUi = render(Panel, {
		props: { ...props, conn: poolConn, routing: fircRouting, missing: true, onNeedRefresh },
	});
	await vi.advanceTimersByTimeAsync(10000);
	expect(onNeedRefresh).not.toHaveBeenCalled();
	missUi.unmount();

	const abortUi = render(Panel, { props: { ...props, conn: poolConn, routing: fircRouting, onNeedRefresh } });
	await vi.advanceTimersByTimeAsync(1000);
	abortUi.unmount();
	await vi.advanceTimersByTimeAsync(10000);
	expect(onNeedRefresh).not.toHaveBeenCalled();
});

it('ignores out-of-order stale explainConnection response', async () => {
	let resolveFirst!: (v: Awaited<ReturnType<typeof api.explainConnection>>) => void;
	let resolveSecond!: (v: Awaited<ReturnType<typeof api.explainConnection>>) => void;
	vi.spyOn(api, 'explainConnection')
		.mockImplementationOnce(() => new Promise((r) => (resolveFirst = r)))
		.mockImplementationOnce(() => new Promise((r) => (resolveSecond = r)));
	const base = { ...conn, flowId: 'r1', generation: '0:9', domain: '', fakeIp: '' };
	const ui = render(Panel, { props: { ...props, conn: base } });
	await ui.rerender({ ...props, conn: { ...base, flowId: 'r2', domain: 'fresh.example' } });

	resolveSecond({
		flowId: 'r2',
		status: 'snapshot',
		steps: [{ kind: 'dns', value: 'fresh.example', source: 'dns', confidence: 'correlated' }],
	});
	expect(await ui.findByText('fresh.example', { selector: 'li small' })).toBeTruthy();

	resolveFirst({
		flowId: 'r1',
		status: 'snapshot',
		steps: [{ kind: 'pool', value: 'stale-pool', source: 'firc', confidence: 'inferred' }],
	});
	await Promise.resolve();
	expect(ui.queryByText(/stale-pool/)).toBeNull();
	expect(ui.getByText('fresh.example', { selector: 'li small' })).toBeTruthy();
});

it('separates confirmed DNAT realIp inspect with cx_pool_dns from unverified poolRisk with cx_pool', async () => {
	vi.spyOn(api, 'inspectIp').mockResolvedValue({
		ip: '192.0.2.3',
		family: 'ipv4',
		scope: 'public',
		asn: 64500,
		organization: 'Example ISP',
	});
	vi.spyOn(api, 'explainConnection').mockResolvedValue({
		flowId: 'a',
		status: 'snapshot',
		steps: [{ kind: 'pool', value: '198.18.0.0/15', source: 'firc', confidence: 'inferred' }],
	});
	const confirmed = render(Panel, {
		props: {
			...props,
			conn: { ...conn, domain: '', fakeIp: '', realIp: '192.0.2.3', poolRisk: false },
		},
	});
	expect(await confirmed.findByText(new RegExp(`${m.co_ip()} · 192.0.2.3`))).toBeTruthy();
	expect(confirmed.getByText(m.cx_pool_dns())).toBeTruthy();
	expect(confirmed.queryByText(m.cx_pool())).toBeNull();
	confirmed.unmount();

	const risky = render(Panel, {
		props: {
			...props,
			conn: { ...conn, domain: '', fakeIp: '', realIp: '192.0.2.3', poolRisk: true },
		},
	});
	expect(await risky.findByText(m.cx_pool())).toBeTruthy();
	expect(risky.queryByText(new RegExp(m.co_ip()))).toBeNull();
	expect(risky.queryByText(m.cx_pool_dns())).toBeNull();
});

it('displays cx_udp_unmatched once for unmatched Sing-box UDP without guessing outbound or rule', async () => {
	vi.spyOn(api, 'explainConnection').mockResolvedValue({
		flowId: 'u1',
		status: 'snapshot',
		steps: [
			{
				kind: 'unknownExit',
				detail: 'udp_unmatched',
				source: 'singbox_clash',
				confidence: 'unknown',
			},
		],
	});
	const ui = render(Panel, {
		props: {
			...props,
			routing: {
				configured: 'singbox',
				active: 'singbox',
				state: 'active',
				mode: 'tproxy',
				clash: 'available',
				firc: false,
				singbox: true,
				selection: false,
			},
			conn: {
				...conn,
				flowId: 'u1',
				protocol: 'UDP',
				engine: 'singbox',
				mode: 'tproxy',
				outbound: '',
				ruleLabel: '',
				routeClass: 'singbox',
				tunnelName: '',
			},
		},
	});
	expect(await ui.findAllByText(m.cx_udp_unmatched())).toHaveLength(1);
});

it('shows ce_miss (not cx_udp_unmatched) for Sing-box UDP without unknownExit detail and honors clash_missing detail', async () => {
	const sbRouting = {
		configured: 'singbox',
		active: 'singbox',
		state: 'active',
		mode: 'tproxy',
		clash: 'available',
		firc: false,
		singbox: true,
		selection: false,
	};
	const udpConn = {
		...conn,
		flowId: 'u2',
		protocol: 'UDP',
		engine: 'singbox',
		mode: 'tproxy',
		outbound: '',
		ruleLabel: '',
		routeClass: 'singbox' as const,
		tunnelName: '',
	};
	vi.spyOn(api, 'explainConnection')
		.mockResolvedValueOnce({ flowId: 'u2', status: 'snapshot', steps: [] })
		.mockResolvedValueOnce({
			flowId: 'u3',
			status: 'snapshot',
			steps: [{ kind: 'unknownExit', detail: 'clash_missing', source: 'singbox_clash', confidence: 'unknown' }],
		});

	const noDetail = render(Panel, { props: { ...props, routing: sbRouting, conn: udpConn } });
	expect(await noDetail.findByText(m.ce_miss())).toBeTruthy();
	expect(noDetail.queryByText(m.cx_udp_unmatched())).toBeNull();
	noDetail.unmount();

	const missingDetail = render(Panel, {
		props: { ...props, routing: sbRouting, conn: { ...udpConn, flowId: 'u3' } },
	});
	expect(await missingDetail.findAllByText(m.ce_miss())).toHaveLength(1);
	expect(missingDetail.queryByText(m.cx_udp_unmatched())).toBeNull();
	missingDetail.unmount();
});

it('hides Reset button and shows cx_identity when flowId has no generation', () => {
	const ui = render(Panel, {
		props: {
			...props,
			conn: { ...conn, flowId: 'no-gen', generation: '', protocol: 'TCP' },
		},
	});
	expect(ui.queryByText(m.rx_reset())).toBeNull();
	expect(ui.getByText(m.cx_identity())).toBeTruthy();
});

it('invalidates old steps and writable immediately when evSig changes and refetch fails', async () => {
	const activeRouting = {
		configured: 'firc',
		active: 'firc',
		state: 'active',
		mode: 'fakeip',
		clash: '',
		firc: true,
		singbox: false,
		selection: false,
	};
	const base = { ...conn, flowId: 'e1', generation: '0:21', domain: 'one.example', fakeIp: '198.18.0.2', realIp: '' };
	vi.spyOn(api, 'explainConnection')
		.mockResolvedValueOnce({
			flowId: 'e1',
			status: 'snapshot',
			steps: [{ kind: 'dns', value: 'old-step.example', source: 'dns', confidence: 'correlated' }],
		})
		.mockRejectedValueOnce(new Error('network'));
	const ui = render(Panel, { props: { ...props, conn: base, routing: activeRouting } });
	expect(await ui.findByText('old-step.example', { selector: 'li small' })).toBeTruthy();
	expect(ui.getByText(`${m.ce_add()} · AWGM Route`)).toBeTruthy();

	await ui.rerender({
		...props,
		conn: { ...base, flowId: 'e2', domain: 'two.example' },
		routing: activeRouting,
	});
	expect(await ui.findByText(m.cm_retry())).toBeTruthy();
	expect(ui.queryByText('old-step.example', { selector: 'li small' })).toBeNull();
	expect(ui.queryByText(`${m.ce_add()} · AWGM Route`)).toBeNull();
});

it('invalidates old steps and writable immediately when routing signature changes even with incomplete=false', async () => {
	const r1 = {
		configured: 'firc',
		active: 'firc',
		state: 'active',
		mode: 'fakeip',
		clash: '',
		firc: true,
		singbox: false,
		selection: false,
	};
	const r2 = { ...r1, dnsReason: 'gap' };
	const base = { ...conn, flowId: 'rt1', generation: '0:22', domain: 'rt.example', fakeIp: '198.18.0.2', realIp: '' };
	const call = vi
		.spyOn(api, 'explainConnection')
		.mockResolvedValueOnce({
			flowId: 'rt1',
			status: 'snapshot',
			incomplete: false,
			steps: [{ kind: 'dns', value: 'cached-rt.example', source: 'dns', confidence: 'correlated' }],
		})
		.mockRejectedValueOnce(new Error('offline'));
	const ui = render(Panel, { props: { ...props, conn: base, routing: r1 } });
	expect(await ui.findByText('cached-rt.example', { selector: 'li small' })).toBeTruthy();
	expect(ui.getByText(`${m.ce_add()} · AWGM Route`)).toBeTruthy();

	await ui.rerender({ ...props, conn: base, routing: r2 });
	expect(await ui.findByText(m.cm_retry())).toBeTruthy();
	expect(call).toHaveBeenCalledTimes(2);
	expect(ui.queryByText('cached-rt.example', { selector: 'li small' })).toBeNull();
	expect(ui.queryByText(`${m.ce_add()} · AWGM Route`)).toBeNull();
});

it('clears loading when returning to cached signature after abort and skips duplicate calls on equivalent snapshots', async () => {
	const r1 = {
		configured: 'firc',
		active: 'firc',
		state: 'active',
		mode: 'fakeip',
		clash: '',
		firc: true,
		singbox: false,
		selection: false,
	};
	const base = { ...conn, flowId: 'c1', generation: '0:23', domain: 'cache.example', fakeIp: '198.18.0.2', realIp: '' };
	const call = vi
		.spyOn(api, 'explainConnection')
		.mockResolvedValueOnce({
			flowId: 'c1',
			status: 'snapshot',
			steps: [{ kind: 'dns', value: 'stable-cache.example', source: 'dns', confidence: 'correlated' }],
		})
		.mockImplementationOnce(() => new Promise(() => {}));
	const ui = render(Panel, { props: { ...props, conn: base, routing: r1 } });
	expect(await ui.findByText('stable-cache.example', { selector: 'li small' })).toBeTruthy();
	expect(call).toHaveBeenCalledTimes(1);

	// Equivalent snapshot with new flowId: zero extra requests and steps preserved.
	await ui.rerender({ ...props, conn: { ...base, flowId: 'c2', bytes: 42 }, routing: r1 });
	await Promise.resolve();
	expect(call).toHaveBeenCalledTimes(1);
	expect(ui.getByText('stable-cache.example', { selector: 'li small' })).toBeTruthy();

	// Mark missing while cached (no refetch), then return to same cached signature -> loading must stay false.
	await ui.rerender({ ...props, conn: { ...base, flowId: 'c2', bytes: 42 }, routing: r1, missing: true });
	await ui.rerender({ ...props, conn: { ...base, flowId: 'c2', bytes: 42 }, routing: r1, missing: false });
	await Promise.resolve();
	expect(call).toHaveBeenCalledTimes(1);
	expect(ui.queryByText(m.rx_loading())).toBeNull();
	expect(ui.getByText('stable-cache.example', { selector: 'li small' })).toBeTruthy();

	// Change evSig -> starts pending request (aborted when unmounted/changed back), old steps immediately cleared.
	await ui.rerender({ ...props, conn: { ...base, flowId: 'c3', domain: 'other.example' }, routing: r1 });
	expect(call).toHaveBeenCalledTimes(2);
	expect(ui.queryByText('stable-cache.example', { selector: 'li small' })).toBeNull();
	expect(ui.getByText(m.rx_loading())).toBeTruthy();
});

it('keeps IpInspectSection hidden for poolRisk=true even when realIp is set (unknownPool)', async () => {
	vi.spyOn(api, 'inspectIp').mockResolvedValue({
		ip: '192.0.2.1',
		family: 'ipv4',
		scope: 'public',
		asn: 64501,
		organization: 'Should Not Render',
	});
	vi.spyOn(api, 'explainConnection').mockResolvedValue({
		flowId: 'up1',
		status: 'snapshot',
		steps: [{ kind: 'pool', value: '198.18.0.0/15', source: 'firc', confidence: 'inferred' }],
	});
	const ui = render(Panel, {
		props: {
			...props,
			conn: { ...conn, flowId: 'up1', domain: '', fakeIp: '', realIp: '192.0.2.1', poolRisk: true },
		},
	});
	expect(await ui.findByText(m.cx_pool())).toBeTruthy();
	expect(ui.queryByText(new RegExp(m.co_ip()))).toBeNull();
	expect(ui.queryByText(m.cx_pool_dns())).toBeNull();
});

it('polls read-only explainConnection for no-generation flow without calling onNeedRefresh, hides pool warnings and quick-add after late DNS, and stops', async () => {
	vi.useFakeTimers();
	const onNeedRefresh = vi.fn();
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
	const noGen = {
		...conn,
		flowId: 'no-gen',
		generation: '',
		engine: 'firc',
		poolRisk: true,
		domain: '',
		fakeIp: '',
		realIp: '',
	};
	const explain = vi
		.spyOn(api, 'explainConnection')
		.mockResolvedValueOnce({
			flowId: 'no-gen',
			status: 'snapshot',
			steps: [{ kind: 'pool', value: '198.18.0.0/15', source: 'firc', confidence: 'inferred' }],
		})
		.mockResolvedValueOnce({
			flowId: 'no-gen',
			status: 'snapshot',
			steps: [
				{ kind: 'dns', value: 'example.org', source: 'dns', confidence: 'correlated' },
				{ kind: 'fake', value: '198.18.0.5', source: 'dns', confidence: 'correlated' },
			],
		});

	const ui = render(Panel, { props: { ...props, conn: noGen, routing: fircRouting, onNeedRefresh } });
	await vi.advanceTimersByTimeAsync(0);
	expect(explain).toHaveBeenCalledTimes(1);
	expect(ui.getByText(m.cx_pool())).toBeTruthy();

	await vi.advanceTimersByTimeAsync(3500);
	expect(onNeedRefresh).not.toHaveBeenCalled();
	expect(explain).toHaveBeenCalledTimes(2);
	expect(explain).toHaveBeenLastCalledWith('no-gen', expect.any(AbortSignal));
	expect(ui.getByText('example.org', { selector: 'li small' })).toBeTruthy();
	expect(ui.queryByText(m.cx_pool())).toBeNull();
	expect(ui.queryByText(m.cx_pool_dns())).toBeNull();
	expect(ui.queryByText(new RegExp(m.ce_add()))).toBeNull();
	expect(ui.queryByText(new RegExp(m.co_ip()))).toBeNull();

	await vi.advanceTimersByTimeAsync(10000);
	expect(explain).toHaveBeenCalledTimes(2);
	expect(onNeedRefresh).not.toHaveBeenCalled();
	ui.unmount();
});

it('caps no-generation read-only late-DNS probes at 2 attempts, continues on unrelated incomplete, and stops on expired, paused, dnsReason, missing, or unmount', async () => {
	vi.useFakeTimers();
	const onNeedRefresh = vi.fn();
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
	const noGen = {
		...conn,
		flowId: 'no-gen-cap',
		generation: '',
		engine: 'firc',
		poolRisk: true,
		domain: '',
		fakeIp: '',
		realIp: '',
	};
	const poolResp = {
		flowId: 'no-gen-cap',
		status: 'snapshot',
		steps: [{ kind: 'pool', value: '198.18.0.0/15', source: 'firc', confidence: 'inferred' }],
	};

	// Max 2 probes (total 3 calls)
	const capSpy = vi.spyOn(api, 'explainConnection').mockResolvedValue(poolResp);
	const capUi = render(Panel, { props: { ...props, conn: noGen, routing: fircRouting, onNeedRefresh } });
	await vi.advanceTimersByTimeAsync(0);
	expect(capSpy).toHaveBeenCalledTimes(1);
	await vi.advanceTimersByTimeAsync(3500);
	expect(capSpy).toHaveBeenCalledTimes(2);
	await vi.advanceTimersByTimeAsync(3500);
	expect(capSpy).toHaveBeenCalledTimes(3);
	await vi.advanceTimersByTimeAsync(10000);
	expect(capSpy).toHaveBeenCalledTimes(3);
	expect(onNeedRefresh).not.toHaveBeenCalled();
	capUi.unmount();

	// Does NOT block on unrelated incomplete: true when dnsReason is absent
	capSpy.mockClear().mockResolvedValue({ ...poolResp, incomplete: true });
	const incUi = render(Panel, { props: { ...props, conn: noGen, routing: fircRouting, onNeedRefresh } });
	await vi.advanceTimersByTimeAsync(0);
	expect(capSpy).toHaveBeenCalledTimes(1);
	await vi.advanceTimersByTimeAsync(3500);
	expect(capSpy).toHaveBeenCalledTimes(2);
	incUi.unmount();

	// Stops on status: 'expired'
	capSpy.mockClear().mockResolvedValue({ ...poolResp, status: 'expired' });
	const expUi = render(Panel, { props: { ...props, conn: noGen, routing: fircRouting, onNeedRefresh } });
	await vi.advanceTimersByTimeAsync(10000);
	expect(capSpy).toHaveBeenCalledTimes(1);
	expUi.unmount();

	// Stops on paused, dnsReason, missing
	capSpy.mockClear().mockResolvedValue(poolResp);
	const pausedUi = render(Panel, { props: { ...props, conn: noGen, routing: fircRouting, paused: true, onNeedRefresh } });
	await vi.advanceTimersByTimeAsync(10000);
	expect(capSpy).toHaveBeenCalledTimes(1);
	pausedUi.unmount();

	capSpy.mockClear().mockResolvedValue(poolResp);
	const gapUi = render(Panel, {
		props: { ...props, conn: noGen, routing: { ...fircRouting, dnsReason: 'gap' }, onNeedRefresh },
	});
	await vi.advanceTimersByTimeAsync(10000);
	expect(capSpy).toHaveBeenCalledTimes(1);
	gapUi.unmount();

	capSpy.mockClear().mockResolvedValue(poolResp);
	const missUi = render(Panel, { props: { ...props, conn: noGen, routing: fircRouting, missing: true, onNeedRefresh } });
	await vi.advanceTimersByTimeAsync(10000);
	expect(capSpy).toHaveBeenCalledTimes(0);
	missUi.unmount();

	// Aborts in-flight late-DNS probe on pause and stops on unmount
	let probeSignal!: AbortSignal;
	capSpy
		.mockClear()
		.mockResolvedValueOnce(poolResp)
		.mockImplementationOnce((_id, signal) => {
			probeSignal = signal;
			return new Promise(() => {});
		});
	const abortUi = render(Panel, { props: { ...props, conn: noGen, routing: fircRouting, onNeedRefresh } });
	await vi.advanceTimersByTimeAsync(0);
	await vi.advanceTimersByTimeAsync(3500);
	expect(capSpy).toHaveBeenCalledTimes(2);
	expect(probeSignal.aborted).toBe(false);
	await abortUi.rerender({ ...props, conn: noGen, routing: fircRouting, paused: true, onNeedRefresh });
	expect(probeSignal.aborted).toBe(true);
	abortUi.unmount();
	await vi.advanceTimersByTimeAsync(10000);
	expect(capSpy).toHaveBeenCalledTimes(2);

	// Keeps generation path calling onNeedRefresh instead of direct explain probe
	capSpy.mockClear().mockResolvedValue({ ...poolResp, flowId: 'with-gen' });
	const genUi = render(Panel, {
		props: { ...props, conn: { ...noGen, flowId: 'with-gen', generation: '0:11' }, routing: fircRouting, onNeedRefresh },
	});
	await vi.advanceTimersByTimeAsync(0);
	await vi.advanceTimersByTimeAsync(3500);
	expect(onNeedRefresh).toHaveBeenCalledTimes(1);
	expect(capSpy).toHaveBeenCalledTimes(1);
	genUi.unmount();
});
