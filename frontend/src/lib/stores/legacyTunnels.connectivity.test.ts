// Итог проверки связи относится к тому туннелю, который проверяли: включение и
// выключение меняют его, и запоздалый ответ новый красить не должен.
import { beforeEach, afterEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import type { MonitoringSnapshot } from '$lib/types';

const h = vi.hoisted(() => ({
	api: { getTunnelsAll: vi.fn(), startTunnel: vi.fn(), stopTunnel: vi.fn(), checkConnectivity: vi.fn() },
}));
vi.mock('$lib/api/client', () => ({ api: h.api }));

import { checkTunnelLink } from '$lib/utils/tunnelActions';
import { tunnels } from './legacyTunnels';

const NOW = Date.parse('2026-12-22T12:00:00Z');
const link = (id: string) => get(tunnels.connectivityMap).get(id);
const matrix = (cells: { id: string; ok: boolean; ms?: number }[], at = Date.now()) =>
	tunnels.applyMatrixSnapshot({
		targets: [],
		tunnels: [],
		updatedAt: '',
		cells: cells.map((c) => ({
			targetId: 'x', tunnelId: c.id, ok: c.ok, latencyMs: c.ms ?? null, activeForRestart: false, isSelf: true, ts: new Date(at).toISOString(),
		})),
	} satisfies MonitoringSnapshot);

function later<T>() {
	let resolve!: (v: T) => void;
	const promise = new Promise<T>((r) => (resolve = r));
	return { promise, resolve };
}

let unsub = () => {};
// Поколения и итоги живут в модуле — у каждого теста свой туннель.
let n = 0;
let id = '';

beforeEach(async () => {
	vi.useFakeTimers({ now: NOW });
	vi.resetAllMocks();
	h.api.getTunnelsAll.mockResolvedValue({ tunnels: [], external: [], system: [] });
	h.api.startTunnel.mockResolvedValue(undefined);
	h.api.stopTunnel.mockResolvedValue(undefined);
	tunnels.clearConnectivity();
	id = `t${++n}`;
	unsub = tunnels.subscribe(() => {});
	await vi.advanceTimersByTimeAsync(0);
});
afterEach(() => {
	unsub();
	vi.useRealTimers();
});

describe('запоздалая проверка связи', () => {
	it('начата до включения — её отказ не красит уже работающий туннель', async () => {
		const answer = later<{ connected: boolean; latency: null }>();
		h.api.checkConnectivity.mockReturnValue(answer.promise);
		const check = checkTunnelLink(id);
		await tunnels.start(id);
		answer.resolve({ connected: false, latency: null });
		await check;
		expect(link(id)).toBeUndefined();
	});

	it('начата после операции — принимается', async () => {
		await tunnels.start(id);
		h.api.checkConnectivity.mockResolvedValue({ connected: true, latency: 12 });
		await checkTunnelLink(id);
		expect(link(id)).toEqual({ connected: true, latency: 12 });
	});

	it('операция стирает прежний итог', async () => {
		matrix([{ id, ok: true, ms: 10 }]);
		expect(link(id)?.connected).toBe(true);
		await tunnels.stop(id);
		expect(link(id)).toBeUndefined();
	});
});

describe('unsettled', () => {
	it('держится от начала операции до снимка, запрошенного после неё', async () => {
		const op = later<void>();
		const snap = later<unknown>();
		h.api.startTunnel.mockReturnValue(op.promise);
		const start = tunnels.start(id);
		expect(get(tunnels.unsettled).has(id)).toBe(true);
		// Снимок, снятый посреди операции, о её итоге не знает.
		await tunnels.refetch();
		expect(get(tunnels.unsettled).has(id)).toBe(true);
		h.api.getTunnelsAll.mockReturnValue(snap.promise);
		op.resolve();
		await vi.advanceTimersByTimeAsync(0);
		expect(get(tunnels.unsettled).has(id)).toBe(true);
		snap.resolve({ tunnels: [], external: [], system: [] });
		await start;
		expect(get(tunnels.unsettled).has(id)).toBe(false);
	});

	it('операция не удалась — снимок перечитан, туннель не застревает', async () => {
		h.api.startTunnel.mockRejectedValue(new Error('нет'));
		const before = h.api.getTunnelsAll.mock.calls.length;
		await expect(tunnels.start(id)).rejects.toThrow('нет');
		await vi.advanceTimersByTimeAsync(0);
		expect(h.api.getTunnelsAll.mock.calls.length).toBe(before + 1);
		expect(get(tunnels.unsettled).has(id)).toBe(false);
	});
});

describe('фоновый обход', () => {
	it('замер, начатый до конца операции, не принимается, следующий — принимается', async () => {
		await tunnels.start(id);
		await vi.advanceTimersByTimeAsync(0);
		matrix([{ id, ok: false }], NOW + 2_000);
		expect(link(id)).toBeUndefined();
		matrix([{ id, ok: true, ms: 30 }], NOW + 60_000);
		expect(link(id)).toEqual({ connected: true, latency: 30 });
	});

	it('пока идёт операция, итог обхода пропускается', async () => {
		const op = later<void>();
		h.api.stopTunnel.mockReturnValue(op.promise);
		const stop = tunnels.stop(id);
		matrix([{ id, ok: true, ms: 5 }], NOW + 60_000);
		expect(link(id)).toBeUndefined();
		op.resolve();
		await stop;
	});

	it('исключённый из обхода: удачный итог живёт три минуты, а не вечно', async () => {
		tunnels.updateConnectivity(id, tunnels.linkGeneration(id), true, 20);
		await vi.advanceTimersByTimeAsync(170_000);
		matrix([]);
		expect(link(id)?.connected).toBe(true);
		await vi.advanceTimersByTimeAsync(11_000);
		matrix([]);
		expect(link(id)).toBeUndefined();
	});

	it('туннель из обхода не устаревает: каждый обход подтверждает его', async () => {
		for (let i = 0; i < 5; i++) {
			await vi.advanceTimersByTimeAsync(60_000);
			matrix([{ id, ok: true, ms: 9 }]);
		}
		expect(link(id)?.latency).toBe(9);
	});
});
