import { describe, it, expect, vi } from 'vitest';
import { fircStateView, fircRouteRows, setFircRouteEnable } from './fircRouteRows';
import type { FircRouteState, FircRouteTunnel } from '$lib/types/firc';

const st = (over: Partial<FircRouteState>): FircRouteState => ({
	id: 'a', status: 'off', since: 0, active: [], nodes: [], rxBps: 0, txBps: 0, ...over,
});
const NOW = 100000;

describe('fircStateView', () => {
	it('up: длительность и success', () => {
		const v = fircStateView(st({ status: 'up', since: NOW - 7800 }), NOW);
		expect(v.tone).toBe('success');
		expect(v.label).toContain('2');
	});
	it.each(['starting', 'waiting', 'backoff', 'no_node', 'uplink_down'] as const)('%s -> warning', (s) => {
		expect(fircStateView(st({ status: s }), NOW).tone).toBe('warning');
	});
	it('bad_config -> danger, off -> muted', () => {
		expect(fircStateView(st({ status: 'bad_config' }), NOW).tone).toBe('danger');
		expect(fircStateView(st({ status: 'off' }), NOW).tone).toBe('muted');
	});
	it('router', () => {
		expect(fircStateView(st({ status: 'router', router: { name: 'x', state: 'ready' } }), NOW).tone).toBe('success');
		expect(fircStateView(st({ status: 'router', router: { name: 'x', state: 'failed' } }), NOW).tone).toBe('danger');
	});
	it('undefined -> нет данных', () => {
		const v = fircStateView(undefined, NOW);
		expect(v.tone).toBe('muted');
		expect(v.label).toBe('Нет данных');
	});
});

const tun = (id: string, description: string, device: string, enable = true): FircRouteTunnel => ({ id, description, device, enable });
const opts = (over = {}) => ({ now: NOW, query: '', busy: false, ontoggle: vi.fn(), onopen: vi.fn(), ...over });

describe('fircRouteRows', () => {
	const tunnels = [tun('1', 'Обход', 'opkgtun2'), tun('2', '', 'tun5', false)];
	const states = [st({ id: '1', status: 'up', since: NOW - 10, rxBps: 125000, txBps: 0, active: ['B'], nodes: [{ name: 'A' }, { name: 'B' }, { name: 'C' }], router: { name: 'OpkgTun2', state: 'ready' } })];

	it('имя, тип, typeSub, трафик', () => {
		const rows = fircRouteRows(tunnels, states, opts());
		expect(rows[0].name).toBe('Обход');
		expect(rows[1].name).toBe('tun5');
		expect(rows[0].type).toBe('opkgtun2');
		expect(rows[1].type).toBe('tun5');
		expect(rows[0].typeSub).toBe('OpkgTun2 · в роутере');
		expect(rows[1].typeSub).toBeUndefined();
		expect(rows[0].traffic).toContain('1');
		expect(rows[0].toggle?.checked).toBe(true);
		expect(rows[1].toggle?.checked).toBe(false);
	});
	it('узел: активный, N из M; нет активного — прочерк', () => {
		const rows = fircRouteRows(tunnels, states, opts());
		expect(rows[0].node).toBe('B · 2 из 3');
		expect(rows[1].node).toBe('—');
		const lone = fircRouteRows(tunnels, [st({ id: '1', active: ['X'], nodes: [{ name: 'A' }] })], opts());
		expect(lone[0].node).toBe('X');
	});
	it('busy блокирует переключатели', () => {
		const rows = fircRouteRows(tunnels, states, opts({ busy: true }));
		expect(rows.every((r) => r.toggle?.disabled === true)).toBe(true);
	});
	it('query фильтрует без учёта регистра', () => {
		expect(fircRouteRows(tunnels, states, opts({ query: 'ОБХ' })).map((r) => r.key)).toEqual(['1']);
		expect(fircRouteRows(tunnels, states, opts({ query: 'TUN5' })).map((r) => r.key)).toEqual(['2']);
	});
	it('колбэки получают id', () => {
		const o = opts();
		const rows = fircRouteRows(tunnels, states, o);
		rows[0].toggle?.onchange();
		rows[0].onopen?.();
		expect(o.ontoggle).toHaveBeenCalledWith('1');
		expect(o.onopen).toHaveBeenCalledWith('1');
	});
});

describe('setFircRouteEnable', () => {
	const list = (): FircRouteTunnel[] => [
		{ id: '1', device: 'a', description: 'A', enable: true, sources: [{ x: 1 }], advanced: { k: 1 }, order: ['q'] },
		{ id: '2', device: 'b', description: 'B', enable: true, sources: [], advanced: null, order: [] },
	];
	it('сохраняет чужие поля', async () => {
		const put = vi.fn().mockResolvedValue(undefined);
		const api = { fircGetRouteTunnels: vi.fn().mockResolvedValue(list()), fircPutRouteTunnels: put };
		await setFircRouteEnable(api, '2', false);
		const expected = list();
		expected[1].enable = false;
		expect(put).toHaveBeenCalledWith(expected);
	});
	it('нет туннеля -> ошибка, PUT не вызван', async () => {
		const put = vi.fn();
		const api = { fircGetRouteTunnels: vi.fn().mockResolvedValue(list()), fircPutRouteTunnels: put };
		await expect(setFircRouteEnable(api, '9', true)).rejects.toThrow('Туннель изменился, список обновлён');
		expect(put).not.toHaveBeenCalled();
	});
});
