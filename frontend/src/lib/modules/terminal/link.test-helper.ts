// Заготовки тестов связи с модулем: сторона модуля у соединения и страница с подменными зависимостями.
import { expect, vi } from 'vitest';
import { createLink, type Deps, type Link } from './link';
import type { Phase } from './protocol';

export const SID = 'a'.repeat(32);
export const SID2 = 'b'.repeat(32);
export const RESET_MODES = '\x1b[!p\x1b7\x1b[?1049l\x1b[?1000l\x1b[?1006l';

/** Ответы ядра дошли: билет, «вошёл ли», закрытие. */
export function settle() {
	return new Promise<void>((done) => setTimeout(done));
}

/** Сторона модуля у одного соединения. */
export class FakeSocket {
	binaryType = 'blob';
	onmessage: ((ev: { data: unknown }) => void) | null = null;
	onclose: ((ev: { code: number }) => void) | null = null;
	sent: (string | Uint8Array)[] = [];
	closed = false;

	constructor(readonly url: string) {}

	send(data: string | Uint8Array) {
		this.sent.push(typeof data === 'string' ? data : data.slice());
	}

	close() {
		this.closed = true;
	}

	query() {
		return Object.fromEntries(new URL(this.url, 'http://h').searchParams);
	}

	hello(over: { sid?: string; from?: number; to?: number; reset?: boolean; pre?: string } = {}) {
		const from = over.from ?? 0;
		this.onmessage?.({ data: JSON.stringify({ t: 'hello', sid: SID, from, to: from, reset: true, ...over }) });
	}

	exit(over: { code?: number; signal?: number }) {
		this.onmessage?.({ data: JSON.stringify({ t: 'exit', ...over }) });
	}

	bytes(n: number) {
		this.onmessage?.({ data: new Uint8Array(n).fill(0x78).buffer });
	}

	drop(code: number) {
		this.onclose?.({ code });
	}

	texts() {
		return this.sent.filter((d) => typeof d === 'string');
	}

	input() {
		return this.sent.filter((d) => typeof d !== 'string');
	}
}

export function memory() {
	const map = new Map<string, string>();
	return { getItem: (k: string) => map.get(k) ?? null, setItem: (k: string, v: string) => void map.set(k, v) };
}

export function rig(storage: Deps['storage'] = memory(), onSocket: (s: FakeSocket) => void = () => {}) {
	const sockets: FakeSocket[] = [];
	const beacons: [string, string][] = [];
	const writes: (string | Uint8Array)[] = [];
	const dones: ((() => void) | undefined)[] = [];
	const listeners = new Map<string, Set<() => void>>();
	const page = { visible: true, size: { cols: 80, rows: 24 } };
	const post = vi.fn<Deps['post']>(async () => {});
	const signedIn = vi.fn<Deps['signedIn']>(async () => true);
	const socket = vi.fn<Deps['socket']>(async (path) => {
		const s = new FakeSocket(path);
		sockets.push(s);
		onSocket(s);
		return s as unknown as WebSocket;
	});
	const link = createLink({
		socket,
		beacon(url, body) {
			beacons.push([url, body]);
			return true;
		},
		signedIn,
		post,
		storage,
		random: () => `client-${Math.random().toString(36).slice(2)}`,
		on(target, event, fn) {
			const key = `${target}:${event}`;
			const set = listeners.get(key) ?? new Set();
			listeners.set(key, set.add(fn));
			return () => set.delete(fn);
		},
		visible: () => page.visible,
		screen: {
			write(data, done) {
				writes.push(data);
				dones.push(done);
			},
			size: () => page.size,
		},
	});
	const last = () => sockets[sockets.length - 1];
	return {
		link,
		sockets,
		beacons,
		writes,
		dones,
		listeners,
		page,
		socket,
		post,
		signedIn,
		last,
		async connect(opts?: { takeover?: boolean }) {
			link.connect(opts);
			await settle();
		},
		/** Соединение закрыто с той стороны. */
		async drop(code: number) {
			last().drop(code);
			await settle();
		},
		async fire(key: 'window:online' | 'document:visibilitychange' | 'window:pagehide') {
			for (const fn of listeners.get(key) ?? []) fn();
			await settle();
		},
	};
}

export type Rig = ReturnType<typeof rig>;

export async function connected(storage?: Deps['storage']): Promise<Rig> {
	const r = rig(storage);
	await r.connect();
	r.last().hello();
	expect(r.link.phase).toBe('connected');
	return r;
}

/** Терминал обработал всё, что ему отдано. */
export function processed(r: Rig) {
	for (const done of r.dones.splice(0)) done?.();
}

/** Окно в каждом из состояний, где сеанса у него нет. */
export const WITHOUT_SESSION: [Phase, (r: Rig) => void | Promise<void>][] = [
	['taken', (r) => r.drop(4001)],
	[
		'elsewhere',
		async (r) => {
			await r.drop(1006);
			await r.drop(4003);
		},
	],
	[
		'closed',
		async (r) => {
			await r.drop(4002);
			r.last().hello({ sid: SID2 });
			await r.drop(4002);
		},
	],
	[
		'ended',
		async (r) => {
			r.last().exit({ code: 0 });
			await r.drop(1000);
		},
	],
	[
		'noLogin',
		async (r) => {
			await r.drop(1006);
			await r.drop(4004);
		},
	],
];
