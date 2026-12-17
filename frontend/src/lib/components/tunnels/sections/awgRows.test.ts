import { describe, it, expect, vi } from 'vitest';
import { awgRows, awgMenuFlags, systemRows, externalRows, type AwgRowHandlers, type AwgRowView } from './awgRows';
import { formatDuration } from '$lib/utils/format';
import type { TunnelListItem, SystemTunnel, ExternalTunnel } from '$lib/types';

function tunnel(over: Partial<TunnelListItem> = {}): TunnelListItem {
	return {
		id: 'awg0',
		name: 'NL',
		type: 'awg',
		status: 'running',
		enabled: true,
		endpoint: 'nl.example:51820',
		address: '10.0.0.2/32',
		lastHandshake: new Date().toISOString(),
		startedAt: new Date(Date.now() - 7200_000).toISOString(),
		awgVersion: 'awg2.0',
		backend: 'kernel',
		pingCheck: { status: 'alive', restartCount: 0, failCount: 0, failThreshold: 3 },
		...over,
	};
}

function handlers(): AwgRowHandlers {
	return {
		openDetail: vi.fn(),
		handleToggleOnOff: vi.fn(),
		toggleEndpointVisible: vi.fn(),
		checkPing: vi.fn(),
		openAwgDiagnostics: vi.fn(),
		openConnectivitySettings: vi.fn(),
		handleLockClick: vi.fn(),
		requestDelete: vi.fn(),
	};
}

function view(over: Partial<AwgRowView> = {}): AwgRowView {
	return {
		endpointVisible: () => false,
		connectivity: new Map([['awg0', { connected: true, latency: 42 }]]),
		pingChecking: {},
		toggleLoading: {},
		deleteLoading: {},
		latestRate: () => ({ rx: 0, tx: 0 }),
		...over,
	};
}

describe('awgRows', () => {
	it('подключённый: success, длительность, тип, сервер скрыт', () => {
		const [r] = awgRows([tunnel()], handlers(), view());
		expect(r.state.tone).toBe('success');
		expect(r.state.label).toContain(formatDuration(7200));
		expect(r.state.title).toContain('42');
		expect(r.type).toBe('AmneziaWG 2.0');
		expect(r.typeSub).toBe('ядро · Маршрут не установлен');
		expect(r.server).toMatchObject({ host: 'nl.example', port: '51820', hidden: true });
		expect(r.toggle).toMatchObject({ checked: true, disabled: false });
	});

	it('маршрут: WAN в typeSub, «not default» и автопилот WARP — полями строки', () => {
		const [a] = awgRows([tunnel({ ispInterface: 'ISP', ispInterfaceLabel: 'Провайдер', defaultRoute: true })], handlers(), view());
		expect(a.typeSub).toBe('ядро · Провайдер (ISP)');
		expect(a.notDefaultRoute).toBe(false);
		expect(a.warpAutopilot).toBeUndefined();
		const warp = { state: 'degraded' } as TunnelListItem['warpAutopilot'];
		const [b] = awgRows([tunnel({ defaultRoute: false, warpAutopilot: warp })], handlers(), view());
		expect(b.notDefaultRoute).toBe(true);
		expect(b.warpAutopilot).toBe(warp);
	});

	it('без рукопожатия -> warning', () => {
		const [r] = awgRows([tunnel({ lastHandshake: undefined })], handlers(), view());
		expect(r.state.tone).toBe('warning');
		expect(r.state.label).toBe('Без handshake');
	});

	it('выключен -> muted, переключатель снят', () => {
		const [r] = awgRows([tunnel({ status: 'disabled', enabled: false })], handlers(), view());
		expect(r.state.tone).toBe('muted');
		expect(r.toggle?.checked).toBe(false);
	});

	it('идёт проверка связи -> «проверка…»', () => {
		const [r] = awgRows([tunnel()], handlers(), view({ pingChecking: { awg0: true } }));
		expect(r.state.label).toBe('Проверка связи...');
		const [r2] = awgRows([tunnel()], handlers(), view({ connectivity: new Map() }));
		expect(r2.state.label).toBe('Проверка связи...');
	});

	it('восстановление -> «восстановление…» жёлтым', () => {
		const [r] = awgRows(
			[tunnel({ pingCheck: { status: 'recovering', restartCount: 2, failCount: 3, failThreshold: 3 } })],
			handlers(),
			view(),
		);
		expect(r.state.label).toMatch(/^Восстановление/);
		expect(r.state.tone).toBe('warning');
	});

	it('нет связи -> danger', () => {
		const [r] = awgRows([tunnel()], handlers(), view({ connectivity: new Map([['awg0', { connected: false, latency: null }]]) }));
		expect(r.state.tone).toBe('danger');
	});

	it('locked: переключатель заблокирован, замок', () => {
		const [r] = awgRows([tunnel({ locked: true })], handlers(), view());
		expect(r.locked).toBe(true);
		expect(r.toggle?.disabled).toBe(true);
	});

	it('имя, переключатель и глаз вызывают обработчики', () => {
		const h = handlers();
		const [r] = awgRows([tunnel()], h, view({ endpointVisible: () => true }));
		r.onopen?.();
		r.toggle?.onchange();
		r.server?.ontoggle();
		expect(h.openDetail).toHaveBeenCalledWith('awg0');
		expect(h.handleToggleOnOff).toHaveBeenCalledWith('awg0');
		expect(h.toggleEndpointVisible).toHaveBeenCalledWith('managed', 'awg0');
		expect(r.server?.hidden).toBe(false);
	});

	it('трафик — скорость текстом', () => {
		const [r] = awgRows([tunnel()], handlers(), view({ latestRate: () => ({ rx: 125_000, tx: 0 }) }));
		expect(r.traffic).toMatch(/^↓ .+ ↑ .+$/);
	});
});

describe('awgMenuFlags', () => {
	it('проверка выключена — пунктов проверки нет', () => {
		const f = awgMenuFlags(tunnel({ connectivityCheck: { method: 'disabled' } }), view());
		expect(f.check).toBe(false);
		expect(f.checkSettings).toBe(true);
	});
	it('выключенный туннель — без проверки и настроек', () => {
		const f = awgMenuFlags(tunnel({ status: 'disabled' }), view());
		expect(f.check).toBe(false);
		expect(f.checkSettings).toBe(false);
	});
});

function sys(over: Partial<SystemTunnel> = {}): SystemTunnel {
	return {
		id: 'Wireguard0',
		interfaceName: 'Wireguard0',
		description: 'Office',
		status: 'up',
		connected: true,
		mtu: 1420,
		peer: { publicKey: 'k', endpoint: 'vpn.example:51820', rxBytes: 0, txBytes: 0, lastHandshake: '', online: true },
		...over,
	};
}

describe('systemRows', () => {
	const h = { openDetail: vi.fn(), toggleEndpointVisible: vi.fn(), openAwgDiagnostics: vi.fn(), markAsServer: vi.fn() };
	it('имя, интерфейс, состояние, без переключателя', () => {
		const [r] = systemRows([sys()], h, view({ connectivity: new Map() }));
		expect(r.name).toBe('Office');
		expect(r.type).toBe('Wireguard0');
		expect(r.toggle).toBeUndefined();
		expect(r.state.tone).toBe('success');
		r.server?.ontoggle();
		expect(h.toggleEndpointVisible).toHaveBeenCalledWith('system', 'Wireguard0');
	});
	it('без рукопожатия -> warning, выключен -> muted', () => {
		expect(systemRows([sys({ peer: { ...sys().peer!, online: false } })], h, view()).at(0)?.state.tone).toBe('warning');
		expect(systemRows([sys({ status: 'down' })], h, view()).at(0)?.state.tone).toBe('muted');
	});
});

function ext(over: Partial<ExternalTunnel> = {}): ExternalTunnel {
	return { interfaceName: 'opkgtun9', tunnelNumber: 9, isAWG: true, endpoint: '1.2.3.4:51820', lastHandshake: '1 minute ago', rxBytes: 0, txBytes: 0, ...over };
}

describe('externalRows', () => {
	const h = { toggleEndpointVisible: vi.fn(), handleAdoptClick: vi.fn(), handleForeignUnmark: vi.fn(), handleExternalDelete: vi.fn() };
	it('без переключателя и ссылки, состояние по рукопожатию', () => {
		const [r] = externalRows([ext()], h, view());
		expect(r.toggle).toBeUndefined();
		expect(r.onopen).toBeUndefined();
		expect(r.name).toBe('opkgtun9');
		expect(r.state.tone).toBe('success');
		expect(externalRows([ext({ lastHandshake: '' })], h, view())[0].state.tone).toBe('muted');
	});
});
