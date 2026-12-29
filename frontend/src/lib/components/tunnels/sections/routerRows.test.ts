import { describe, expect, it } from 'vitest';
import type { RouterTunnel } from '$lib/api/routerTunnels';
import { routerRows, sortFilterRouter } from './routerRows';

const t = (id: string, name = id, over: Partial<RouterTunnel> = {}): RouterTunnel => ({
	id, name, awg: false, endpoint: '', state: 'stopped', ...over,
});

describe('routerRows', () => {
	it('числа в именах сравниваются как числа, в обе стороны', () => {
		const list = [t('Wireguard10'), t('Wireguard2'), t('Wireguard1')];
		expect(sortFilterRouter(list, '', true).map((x) => x.id)).toEqual(['Wireguard1', 'Wireguard2', 'Wireguard10']);
		expect(sortFilterRouter(list, '', false).map((x) => x.id)).toEqual(['Wireguard10', 'Wireguard2', 'Wireguard1']);
	});

	it('одинаковые имена — по id, числом', () => {
		const list = [t('Wireguard10', 'VPN'), t('Wireguard2', 'VPN')];
		expect(sortFilterRouter(list, '', true).map((x) => x.id)).toEqual(['Wireguard2', 'Wireguard10']);
	});

	it('поиск по имени, серверу и id', () => {
		const list = [t('Wireguard0', 'Офис', { endpoint: 'vpn.example.org:1' }), t('Wireguard3', 'Франция')];
		for (const [q, id] of [['офис', 'Wireguard0'], ['example.org', 'Wireguard0'], ['guard3', 'Wireguard3']] as const) {
			expect(sortFilterRouter(list, q, true).map((x) => x.id)).toEqual([id]);
		}
	});

	it('нет чтения — прочерк, ноль — ноль', () => {
		const [none, zero] = routerRows([t('a'), t('b', 'b', { state: 'starting', handshake: 0, rx: 0, tx: 0 })], { visible: {}, toggle: () => {} });
		expect([none.cells?.handshake, none.traffic]).toEqual(['—', '—']);
		expect(zero.traffic).toBe('↓ 0 Б ↑ 0 Б');
		expect(none.server).toBeUndefined();
		expect([none.state?.label, zero.state?.label]).toEqual(['Выключен', 'Подключается']);
	});

	it('сервер скрыт, пока не открыли; тип и id под ним', () => {
		const seen: string[] = [];
		const [a] = routerRows([t('Wireguard3', 'x', { awg: true, endpoint: '203.0.113.20:443' })], { visible: {}, toggle: (id) => seen.push(id) });
		expect([a.type, a.typeSub, a.href]).toEqual(['AmneziaWG', 'Wireguard3', '/tunnels/router/Wireguard3']);
		expect(a.server).toMatchObject({ host: '203.0.113.20', port: '443', hidden: true });
		a.server!.ontoggle();
		expect(seen).toEqual(['Wireguard3']);
	});
});
