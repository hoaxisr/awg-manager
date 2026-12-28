// Замер: фазы идут по потоку, итог не теряется и чужое не считается своим.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { stream } from '$lib/test-utils/coreStream';

const h = vi.hoisted(() => ({ ping: vi.fn(), get: vi.fn(), start: vi.fn(), cancel: vi.fn() }));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));
vi.mock('$lib/api/tunnels', () => ({ testConnectivity: h.ping }));
vi.mock('$lib/api/speedtest', () => ({ getSpeedtest: h.get, startSpeedtest: h.start, cancelSpeedtest: h.cancel }));

import { SpeedRun } from './run.svelte';

const SERVER = { host: 's.example', port: 5201 };
const emit = (name: string, data: unknown) => stream.get(name)!.forEach((fn) => fn(data));
const speed = (data: object) => emit('speedtest', { id: 't1', ...data });

async function started() {
	const run = new SpeedRun('t1');
	const off = run.watch();
	const over = run.start(SERVER);
	await vi.waitFor(() => expect(run.phase).toBe('download'));
	return { run, off, over };
}

beforeEach(() => {
	vi.resetAllMocks();
	stream.clear();
	h.ping.mockResolvedValue({ ok: true, latencyMs: 41 });
	h.start.mockResolvedValue(undefined);
	h.cancel.mockResolvedValue(undefined);
});

describe('SpeedRun', () => {
	it('задержка, приём, отдача; чужие события мимо', async () => {
		const { run, over } = await started();
		expect(run.latency).toBe(41);
		expect(h.ping).toHaveBeenLastCalledWith('t1', 'tunnels');
		expect(h.start).toHaveBeenLastCalledWith('t1', SERVER, 'download', 'tunnels');
		speed({ direction: 'download', second: 1, mbps: 50 });
		speed({ id: 't2', direction: 'download', second: 1, mbps: 7 });
		speed({ direction: 'upload', second: 1, mbps: 7 });
		expect(run.rates).toEqual({ download: 50 });
		speed({ direction: 'download', done: true, mbps: 91.2 });
		await vi.waitFor(() => expect(run.phase).toBe('upload'));
		speed({ direction: 'upload', done: true, mbps: 14 });
		await over;
		expect(run.rates).toEqual({ download: 91.2, upload: 14 });
		expect(run.phase).toBe('idle');
		expect(run.finishedAt).not.toBeNull();
	});

	it('туннель роутера: проба и замер — по его адресам', async () => {
		const run = new SpeedRun('Wireguard3', 'router-tunnels');
		void run.start(SERVER);
		await vi.waitFor(() => expect(h.start).toHaveBeenLastCalledWith('Wireguard3', SERVER, 'download', 'router-tunnels'));
		expect(h.ping).toHaveBeenLastCalledWith('Wireguard3', 'router-tunnels');
	});

	it('нет ответа на проверку связи — скорость всё равно меряется', async () => {
		h.ping.mockResolvedValue({ ok: false, reason: 'timeout' });
		const { run } = await started();
		expect(run.latency).toBeUndefined();
	});

	it('отказ запуска и ошибка замера: дальше не идёт', async () => {
		h.start.mockRejectedValueOnce(new Error('замер скорости уже идёт'));
		const run = new SpeedRun('t1');
		await run.start(SERVER);
		expect(run.error).toMatchObject({ message: 'замер скорости уже идёт' });
		expect(run.phase).toBe('idle');

		const next = await started();
		speed({ direction: 'download', second: 1, mbps: 50 });
		speed({ direction: 'download', done: true, error: 'Сервер занят' });
		await next.over;
		expect(next.run.error).toMatchObject({ message: 'Сервер занят' });
		expect(h.start).toHaveBeenCalledTimes(2);
		expect(next.run.finishedAt).toBeNull();
		expect(next.run.rates.download).toBeUndefined();
	});

	it('«Остановить»: недомеренное не показано, отдачи нет', async () => {
		const { run, over } = await started();
		speed({ direction: 'download', second: 1, mbps: 50 });
		h.cancel.mockImplementation(async () => speed({ direction: 'download', done: true, cancelled: true }));
		await run.stop();
		await over;
		expect(run.rates.download).toBeUndefined();
		expect(run.error).toBeNull();
		expect(h.start).toHaveBeenCalledTimes(1);
	});

	it('прервали из другого окна: отдачи нет; начать можно снова', async () => {
		const { run, over } = await started();
		speed({ direction: 'download', done: true, cancelled: true });
		await over;
		expect(run.error).toBeNull();
		expect(h.start).toHaveBeenCalledTimes(1);

		void run.start(SERVER);
		await vi.waitFor(() => expect(run.phase).toBe('download'));
		h.cancel.mockImplementation(async () => speed({ direction: 'download', done: true, cancelled: true }));
		await run.stop();
		await vi.waitFor(() => expect(run.phase).toBe('idle'));
		void run.start(SERVER);
		await vi.waitFor(() => expect(h.start).toHaveBeenCalledTimes(3));
	});

	it('остановили, когда приём уже кончился: отдача не начинается', async () => {
		const { run, over } = await started();
		h.cancel.mockImplementation(async () => speed({ direction: 'download', done: true, mbps: 91 }));
		await run.stop();
		await over;
		expect(h.start).toHaveBeenCalledTimes(1);
		expect(run.finishedAt).toBeNull();
	});

	it('остановка во время проверки задержки: замер не начинается; прошлый отказ не мешает', async () => {
		h.start.mockRejectedValueOnce(new Error('отказ'));
		const run = new SpeedRun('t1');
		await run.start(SERVER);
		h.start.mockClear();
		let ping!: (r: object) => void;
		h.ping.mockReturnValue(new Promise((ok) => (ping = ok)));
		const over = run.start(SERVER);
		await run.stop();
		ping({ ok: true, latencyMs: 1 });
		await over;
		expect(run.error).toBeNull();
		expect(h.start).not.toHaveBeenCalled();
	});

	it('окно закрыли, пока запуск в пути: прерывание — после ответа', async () => {
		let accept!: () => void;
		h.start.mockReturnValue(new Promise<void>((ok) => (accept = ok)));
		const { off } = await started();
		off();
		await Promise.resolve();
		expect(h.cancel).not.toHaveBeenCalled();
		accept();
		await vi.waitFor(() => expect(h.cancel).toHaveBeenCalledTimes(1));
		expect(stream.get('speedtest')!.size).toBe(0);
	});

	it('связь прерывалась: замера уже нет — итог потерян, ещё идёт — ждём', async () => {
		const { run, over } = await started();
		h.get.mockResolvedValueOnce({ available: true, running: { id: 't1', direction: 'download' } });
		emit('connected', {});
		await vi.waitFor(() => expect(h.get).toHaveBeenCalledTimes(1));
		await Promise.resolve();
		expect(run.phase).toBe('download');
		h.get.mockResolvedValue({ available: true });
		emit('connected', {});
		await over;
		expect(String(run.error)).toContain('итог замера не дошёл');
	});
});
