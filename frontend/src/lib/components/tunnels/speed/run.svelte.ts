// Замер скорости туннеля от «Начать» до итога: задержка, приём, отдача. Ход и итог приносит поток `speedtest`.
import * as api from '$lib/api/speedtest';
import type { Direction, SpeedEnd, SpeedEvent, SpeedServer } from '$lib/api/speedtest';
import { onStream } from '$lib/api/events';
import { testConnectivity, type TunnelOwner } from '$lib/api/tunnels';
import { m } from '$lib/i18n';

export class SpeedRun {
	phase = $state<'idle' | 'ping' | Direction>('idle');
	/** Мс; нет — адрес проверки не ответил. */
	latency = $state<number>();
	/** Мбит/с: идущей фазы — за последнюю секунду, пройденной — итог. */
	rates = $state<Partial<Record<Direction, number>>>({});
	error = $state.raw<unknown>(null);
	finishedAt = $state.raw<Date | null>(null);
	#id: string;
	#owner: TunnelOwner;
	#stopped = false;
	#posted: Promise<void> | null = null;
	#end: ((end: SpeedEnd) => void) | null = null;

	constructor(id: string, owner: TunnelOwner = 'tunnels') {
		this.#id = id;
		this.#owner = owner;
	}

	/** Возвращает остановку: вместе с окном кончается и замер. */
	watch(): () => void {
		const offs = [
			onStream('speedtest', (data) => {
				const e = data as SpeedEvent;
				if (e.id !== this.#id || e.direction !== this.phase) return;
				if (e.done) this.#end?.(e);
				else if (e.mbps !== undefined) this.rates[e.direction] = e.mbps;
			}),
			onStream('connected', () => void this.#resync()),
		];
		return () => {
			offs.forEach((off) => off());
			void this.stop();
		};
	}

	/** Итог мог пройти мимо, пока связи с ядром не было. */
	async #resync(): Promise<void> {
		const end = this.#end;
		if (!end) return;
		try {
			await this.#posted;
			if (!(await api.getSpeedtest()).running) end({ error: m.tunnel_speed_lost() });
		} catch {
			// Отказ запуска покажет сам замер; связи снова нет — будет новое `connected`.
		}
	}

	async start(server: SpeedServer): Promise<void> {
		this.#stopped = false;
		this.#posted = null;
		this.latency = undefined;
		this.rates = {};
		this.error = null;
		this.finishedAt = null;
		try {
			this.phase = 'ping';
			this.latency = (await testConnectivity(this.#id, this.#owner)).latencyMs;
			// Удачный порт остаётся и для отдачи.
			let port = server.port;
			const ports = (server.last ?? server.port) - server.port + 1;
			for (const direction of ['download', 'upload'] as const) {
				if (this.#stopped) return;
				this.phase = direction;
				let end = await this.#measure({ host: server.host, port }, direction);
				// Занят — следующий порт диапазона, по кругу, без пауз.
				for (let left = ports - 1; end.busy && left > 0 && !this.#stopped; left--) {
					port = port === server.last ? server.port : port + 1;
					end = await this.#measure({ host: server.host, port }, direction);
				}
				if (end.busy && this.#stopped) return;
				// Без итога скорость последней секунды за него не выдавать.
				this.rates[direction] = end.mbps;
				if (end.error !== undefined) throw new Error(end.error);
				if (end.mbps === undefined) return;
			}
			this.finishedAt = new Date();
		} catch (e) {
			this.error = e;
		} finally {
			this.phase = 'idle';
		}
	}

	#measure(server: SpeedServer, direction: Direction): Promise<SpeedEnd> {
		return new Promise<SpeedEnd>((resolve, reject) => {
			// Раньше запроса: итог может обогнать ответ на него.
			this.#end = resolve;
			this.#posted = api.startSpeedtest(this.#id, server, direction, this.#owner);
			this.#posted.catch(reject);
		}).finally(() => (this.#end = null));
	}

	async stop(): Promise<void> {
		if (this.phase === 'idle') return;
		this.#stopped = true;
		try {
			// До ответа на запуск прерывать нечего.
			await this.#posted;
			await api.cancelSpeedtest();
		} catch (e) {
			this.error = e;
		}
	}
}
