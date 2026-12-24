import { Terminal } from '@xterm/xterm';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { browserDeps, createLink, type Deps, type Link } from './link';
import type { Phase } from './protocol';

// xterm при загрузке пробует холст; у jsdom его нет, о чём тот пишет в журнал прогона.
vi.hoisted(() => {
	HTMLCanvasElement.prototype.getContext = () => null;
});

const SID = 'a'.repeat(32);
const SID2 = 'b'.repeat(32);
const RESET_MODES = '\x1b[!p\x1b7\x1b[?1049l\x1b[?1000l\x1b[?1006l';

/** Сторона модуля у одного соединения. */
class FakeSocket {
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
		return Object.fromEntries(new URL(this.url).searchParams);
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

function memory() {
	const map = new Map<string, string>();
	return { getItem: (k: string) => map.get(k) ?? null, setItem: (k: string, v: string) => void map.set(k, v) };
}

function rig(storage: Deps['storage'] = memory(), onSocket: (s: FakeSocket) => void = () => {}) {
	const sockets: FakeSocket[] = [];
	const beacons: [string, string][] = [];
	const writes: (string | Uint8Array)[] = [];
	const dones: ((() => void) | undefined)[] = [];
	const listeners = new Map<string, Set<() => void>>();
	const page = { visible: true, size: { cols: 80, rows: 24 } };
	const post = vi.fn<Deps['post']>(async () => {});
	const link = createLink({
		socket(url) {
			const s = new FakeSocket(url);
			sockets.push(s);
			onSocket(s);
			return s as unknown as WebSocket;
		},
		beacon(url, body) {
			beacons.push([url, body]);
			return true;
		},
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
	const fire = (key: 'window:online' | 'document:visibilitychange' | 'window:pagehide') => {
		for (const fn of listeners.get(key) ?? []) fn();
	};
	return { link, sockets, beacons, writes, dones, listeners, page, post, fire, last: () => sockets[sockets.length - 1] };
}

type Rig = ReturnType<typeof rig>;

function connected(storage?: Deps['storage']): Rig {
	const r = rig(storage);
	r.link.connect();
	r.last().hello();
	expect(r.link.phase).toBe('connected');
	return r;
}

/** Терминал обработал всё, что ему отдано. */
function processed(r: Rig) {
	for (const done of r.dones.splice(0)) done?.();
}

/** Окно в каждом из состояний, где сеанса у него нет. */
const WITHOUT_SESSION: [Phase, (r: Rig) => void][] = [
	['taken', (r) => r.last().drop(4001)],
	[
		'elsewhere',
		(r) => {
			r.last().drop(1006);
			r.last().drop(4003);
		},
	],
	[
		'closed',
		(r) => {
			r.last().drop(4002);
			r.last().hello({ sid: SID2 });
			r.last().drop(4002);
		},
	],
	[
		'ended',
		(r) => {
			r.last().exit({ code: 0 });
			r.last().drop(1000);
		},
	],
	[
		'noLogin',
		(r) => {
			r.last().drop(1006);
			r.last().drop(4004);
		},
	],
];

describe('terminal link: подключение', () => {
	it('link_first_connect_b28', () => {
		const r = rig();
		const seen: Phase[] = [];
		const off = r.link.subscribe(() => seen.push(r.link.phase));
		r.link.connect();
		const { client, ...rest } = r.last().query();
		expect(client).toMatch(/^client-/);
		expect(rest).toEqual({ cols: '80', rows: '24', takeover: '0' });
		expect(r.last().binaryType).toBe('arraybuffer');
		expect(r.link.hasSession()).toBe(false);
		r.last().hello();
		expect(r.link.hasSession()).toBe(true);
		expect(seen).toEqual(['connecting', 'connected']);
		off();
		r.last().drop(4001);
		expect(seen).toEqual(['connecting', 'connected']);
	});

	it('link_client_id_persists_b28', () => {
		const storage = memory();
		const a = connected(storage);
		a.last().drop(1006);
		const b = rig(storage);
		b.link.connect();
		const other = rig();
		other.link.connect();
		const ids = [a.sockets[0], a.sockets[1], b.last(), other.last()].map((s) => s.query().client);
		expect(ids[1]).toBe(ids[0]);
		expect(ids[2]).toBe(ids[0]);
		expect(ids[3]).not.toBe(ids[0]);
	});

	it('link_reset_rules_p2', () => {
		const r = rig();
		r.link.connect();
		r.last().hello({ pre: 'P1' });
		expect(r.writes).toEqual(['P1']);

		// Продолжение с места — на экране ничего.
		r.last().drop(1006);
		r.last().hello({ reset: false });
		expect(r.writes).toEqual(['P1']);

		// Тот же сеанс, но байт уже вытеснен.
		r.last().drop(1006);
		r.last().hello({ from: 500, pre: 'P2' });
		expect(r.writes.slice(1)).toEqual(['\x1bc\x1b[?25hP2']);

		// Другой сеанс: режимы сняты, затем строка словами, затем `pre`.
		r.last().drop(1006);
		r.last().hello({ sid: SID2, pre: 'P3' });
		expect(r.writes).toHaveLength(3);
		const text = r.writes[2] as string;
		expect(text.startsWith(`${RESET_MODES}\r\n`)).toBe(true);
		expect(text.endsWith('\r\nP3')).toBe(true);
		expect(text.slice(RESET_MODES.length, -2)).toMatch(/\p{L}{3}/u);
		expect(text).not.toContain('\x1bc');
	});

	it('link_first_connect_without_pre_writes_nothing', () => {
		expect(connected().writes).toEqual([]);
	});

	// Настоящий xterm: прежний текст не затёрт, строка видна и после полноэкранной программы (B18).
	it.each([
		['оболочка', 'old1\r\nold2\r\n$ ls'],
		['полноэкранная программа', 'old1\r\nold2\r\n$ vi\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b[2;3HVI'],
	])('link_new_session_keeps_old_text: %s', async (_, before) => {
		const r = connected();
		r.last().drop(1006);
		r.last().hello({ sid: SID2, pre: '\x1b[0m' });
		const term = new Terminal({ cols: 80, rows: 10, allowProposedApi: true });
		await new Promise<void>((done) => term.write(`${before}${r.writes[0] as string}login:`, done));
		const lines = Array.from({ length: 10 }, (_, i) => term.buffer.active.getLine(i)?.translateToString(true) ?? '');
		expect(lines.slice(0, 2)).toEqual(['old1', 'old2']);
		expect(lines[2]).toMatch(/^\$ /);
		expect(lines[3]).toMatch(/^\[.*\p{L}{3}.*\]$/u);
		expect(lines[4]).toBe('login:');
		expect(term.modes.mouseTrackingMode).toBe('none');
		term.dispose();
	});

	it('link_close_codes_b29', () => {
		const r = connected();
		r.last().bytes(10);
		r.last().drop(4001);
		expect(r.link.phase).toBe('taken');
		r.link.connect({ takeover: true });
		expect(r.last().query()).toMatchObject({ sid: SID, have: '10', takeover: '1' });
		expect(r.link.phase).toBe('connecting');
		r.last().drop(4003);
		expect(r.link.phase).toBe('elsewhere');
		r.link.connect();
		expect(r.last().query().takeover).toBe('0');
		r.last().drop(4004);
		expect(r.link.phase).toBe('noLogin');
		expect(r.sockets).toHaveLength(3);
	});

	it('link_exit_ends_session_b13', () => {
		for (const [exit, code] of [
			[{ code: 3 }, 1000],
			[{ signal: 9 }, 1006],
		] as const) {
			const r = connected();
			r.last().exit(exit);
			// Кадр `exit` пришёл, сокет ещё не закрыт.
			r.fire('window:online');
			r.last().drop(code);
			r.fire('window:online');
			r.fire('document:visibilitychange');
			expect(r.link.phase).toBe('ended');
			expect(r.link.exit).toEqual(exit);
			expect(r.sockets).toHaveLength(1);
			r.link.connect();
			expect(r.link.exit).toBeNull();
			// Кончившийся сеанс не называется: его уже нет.
			expect(r.last().query()).not.toHaveProperty('sid');
		}
	});
});

describe('terminal link: вывод и ввод', () => {
	it('link_counts_only_binary_frames', () => {
		const r = rig();
		r.link.connect();
		r.last().hello({ from: 100, pre: 'X' });
		r.last().bytes(10);
		r.last().drop(1006);
		expect(r.last().query()).toMatchObject({ sid: SID, have: '110' });
	});

	it('link_ack_fixed_at_write', () => {
		const r = rig();
		r.link.connect();
		r.last().hello({ from: 100 });
		r.last().bytes(10);
		r.last().bytes(10);
		expect(r.writes.map((w) => w.length)).toEqual([10, 10]);
		expect(r.sockets[0].sent).toEqual([]);
		r.dones[0]?.();
		expect(r.sockets[0].texts()).toEqual(['{"t":"ack","n":110}']);

		r.last().drop(1006);
		r.last().hello({ from: 120, reset: false });
		r.dones[1]?.();
		expect(r.sockets).toHaveLength(2);
		expect(r.sockets.flatMap((s) => s.sent)).toEqual(['{"t":"ack","n":110}']);
	});

	it('link_splits_input_16k', () => {
		// Перед каждой границей кадра — символ в 2 и в 4 байта, со сдвигом.
		for (const shift of ['', 'x', 'xx', 'xxx']) {
			const text = `${shift}${'😀я'.repeat(6900)}`;
			const r = connected();
			r.link.send(text);
			const frames = r.last().input();
			expect(r.last().texts()).toEqual([]);
			expect(frames.length).toBeGreaterThan(2);
			expect(Math.max(...frames.map((f) => f.length))).toBeLessThanOrEqual(16_384);
			// Каждый кадр — целые символы.
			const parts = frames.map((f) => new TextDecoder('utf-8', { fatal: true }).decode(f));
			expect(parts.join('') === text).toBe(true);
		}
	});

	it('link_input_is_bytes_b24', () => {
		const r = connected();
		r.link.send('привет\r');
		expect(r.last().texts()).toEqual([]);
		expect(r.last().input().map((f) => new TextDecoder().decode(f))).toEqual(['привет\r']);
	});

	it('link_input_without_connection_is_dropped', () => {
		const r = connected();
		r.link.send('a');
		r.last().drop(1006);
		r.link.send('b');
		r.link.resize(100, 30);
		r.last().hello({ reset: false });
		r.link.send('c');
		expect(r.sockets[0].input()).toHaveLength(1);
		// Ни прежний ввод, ни набранный без связи не повторяются.
		expect(r.last().sent.map((f) => new TextDecoder().decode(f as Uint8Array))).toEqual(['c']);
	});

	it('link_resize_b11', () => {
		const r = rig();
		r.link.connect();
		// Окно изменилось, пока шло подключение.
		r.page.size = { cols: 100, rows: 30 };
		r.link.resize(100, 30);
		expect(r.last().sent).toEqual([]);
		r.last().hello();
		r.link.resize(120, 40);
		expect(r.last().texts()).toEqual(['{"t":"resize","cols":100,"rows":30}', '{"t":"resize","cols":120,"rows":40}']);
	});
});

describe('terminal link: подтверждения скрытой вкладки (B26)', () => {
	const LIMIT = 8 * 1024 * 1024;
	const acks = (s: FakeSocket) => s.texts().map((t) => JSON.parse(t).n as number);

	function hidden(): Rig {
		const r = connected();
		r.page.visible = false;
		return r;
	}

	it('link_hidden_acks_received_once', () => {
		const r = hidden();
		r.last().bytes(10);
		r.last().bytes(10);
		expect(acks(r.last())).toEqual([10, 20]);
		processed(r);
		expect(acks(r.last())).toEqual([10, 20]);
		r.page.visible = true;
		r.last().bytes(10);
		expect(acks(r.last())).toEqual([10, 20]);
		processed(r);
		expect(acks(r.last())).toEqual([10, 20, 30]);
	});

	it('link_hidden_acks_up_to_8mib_unprocessed', () => {
		const r = hidden();
		r.last().bytes(1);
		r.last().bytes(LIMIT - 32);
		r.last().bytes(33);
		expect(acks(r.last())).toEqual([1, LIMIT - 31]);
		// Разобрана первая порция: очередь — всё ещё больше предела.
		r.dones.shift()?.();
		expect(acks(r.last())).toEqual([1, LIMIT - 31]);
		r.dones.shift()?.();
		expect(acks(r.last())).toEqual([1, LIMIT - 31, LIMIT + 2]);
	});

	it('link_hidden_small_chunk_counts_as_32_bytes', () => {
		const r = hidden();
		r.last().bytes(1);
		r.last().bytes(LIMIT - 32);
		r.last().bytes(1);
		expect(acks(r.last())).toEqual([1, LIMIT - 31]);
		r.dones.shift()?.();
		expect(acks(r.last())).toEqual([1, LIMIT - 31, LIMIT - 30]);
	});

	it('link_hidden_over_limit_acks_processed', () => {
		const r = connected();
		r.last().bytes(1);
		r.last().bytes(LIMIT + 1);
		r.page.visible = false;
		r.fire('document:visibilitychange');
		expect(acks(r.last())).toEqual([]);
		r.dones.shift()?.();
		expect(acks(r.last())).toEqual([1]);
	});

	it('link_hiding_acks_received', () => {
		const r = connected();
		r.last().bytes(10);
		r.fire('document:visibilitychange');
		expect(acks(r.last())).toEqual([]);
		r.page.visible = false;
		r.fire('document:visibilitychange');
		expect(acks(r.last())).toEqual([10]);
	});

	it('link_hidden_queue_outlives_connection', () => {
		const r = connected();
		r.last().bytes(LIMIT);
		r.last().drop(1006);
		r.page.visible = false;
		// До `hello` подтверждать нечего.
		r.fire('document:visibilitychange');
		r.last().hello({ from: LIMIT, reset: false });
		r.last().bytes(5);
		expect(r.sockets.flatMap((s) => s.sent)).toEqual([]);
		// Прежний вывод разобран — место есть.
		r.dones.shift()?.();
		expect(acks(r.last())).toEqual([LIMIT + 5]);
	});

	it('link_hidden_acks_start_over_with_new_session', () => {
		const r = hidden();
		r.last().bytes(100);
		r.last().drop(1006);
		r.last().hello({ sid: SID2 });
		r.last().bytes(10);
		expect(r.sockets.map(acks)).toEqual([[100], [10]]);
	});

	it('link_hidden_replay_still_holds_input_b36', () => {
		const r = rig();
		r.page.visible = false;
		r.link.connect();
		r.last().hello({ from: 100, to: 120 });
		r.last().bytes(20);
		expect(acks(r.last())).toEqual([120]);
		expect(r.link.phase).toBe('connecting');
		processed(r);
		expect(r.link.phase).toBe('connected');
	});
});

describe('terminal link: возврат после обрыва (B30)', () => {
	it('link_reconnects_once_then_waits_b30', () => {
		const r = connected();
		r.link.send('ввод');
		r.last().drop(1006);
		expect(r.link.phase).toBe('connecting');
		expect(r.sockets).toHaveLength(2);
		r.last().drop(1006);
		expect(r.link.phase).toBe('lost');
		expect(r.link.reason).toBe('noAnswer');
		expect(r.sockets).toHaveLength(2);

		r.fire('window:online');
		expect(r.sockets).toHaveLength(3);
		expect(r.link.reason).toBe('');
		r.last().drop(1006);
		expect(r.sockets).toHaveLength(3);

		r.page.visible = false;
		r.fire('document:visibilitychange');
		expect(r.sockets).toHaveLength(3);
		r.page.visible = true;
		r.fire('document:visibilitychange');
		expect(r.sockets).toHaveLength(4);
		r.last().hello({ reset: false });
		// Живое соединение возврат вкладки не меняет.
		r.fire('document:visibilitychange');
		expect(r.sockets).toHaveLength(4);
		expect(r.sockets.slice(1).flatMap((s) => s.sent)).toEqual([]);
	});

	it.each([
		[1001, 'stopping'],
		[1003, 'badMessage'],
		[1009, 'inputTooBig'],
		[1011, 'notStarted'],
	])('link_no_instant_retry_after_server_codes: %i', (code, reason) => {
		const r = connected();
		r.last().drop(code);
		expect(r.link.phase).toBe('lost');
		expect(r.link.reason).toBe(reason);
		expect(r.sockets).toHaveLength(1);
	});

	it('link_failed_attempt_waits_for_cause', () => {
		const r = rig();
		r.link.connect();
		r.last().drop(1006);
		expect(r.link.phase).toBe('lost');
		expect(r.link.reason).toBe('noAnswer');
		expect(r.sockets).toHaveLength(1);
		r.link.connect();
		expect(r.sockets).toHaveLength(2);
	});

	it('link_online_replaces_connected_socket', () => {
		const r = connected();
		r.last().bytes(7);
		r.fire('window:online');
		expect(r.sockets).toHaveLength(2);
		expect(r.sockets[0].closed).toBe(true);
		expect(r.last().query()).toMatchObject({ sid: SID, have: '7', takeover: '0' });
		r.last().hello({ from: 7, reset: false });
		r.sockets[0].drop(1005);
		expect(r.link.phase).toBe('connected');
		expect(r.sockets).toHaveLength(2);
	});

	it('link_online_keeps_takeover_of_pending_attempt', () => {
		const r = connected();
		r.last().drop(4001);
		r.link.connect({ takeover: true });
		r.fire('window:online');
		expect(r.sockets).toHaveLength(3);
		expect(r.last().query().takeover).toBe('1');
		r.last().hello({ reset: false });
		r.fire('window:online');
		expect(r.last().query().takeover).toBe('0');
	});

	it('link_ignores_stale_socket_events', () => {
		for (const code of [1006, 4001, 4002]) {
			const r = connected();
			r.fire('window:online');
			r.last().hello({ from: 5, reset: false });
			// Опоздавший вывод прежнего сокета уже пришёл по новому.
			r.sockets[0].bytes(3);
			r.sockets[0].drop(code);
			expect(r.writes).toEqual([]);
			expect(r.link.phase).toBe('connected');
			expect(r.sockets).toHaveLength(2);
			r.fire('window:online');
			expect(r.last().query().have).toBe('5');
		}
	});

	it('link_duplicated_tab_takes_once', async () => {
		const storage = memory();
		// Модуль: у сеанса одно соединение, прежнее того же `client` получает 4001 (B28). После
		// четвёртого он молчит: вкладки, отбирающие сеанс друг у друга, не зациклят тест.
		const all: FakeSocket[] = [];
		const attach = (s: FakeSocket) => {
			all.push(s);
			if (all.length > 4) return;
			const old = all[all.length - 2];
			queueMicrotask(() => {
				old?.drop(4001);
				s.hello();
			});
		};
		const [a, b] = [rig(storage, attach), rig(storage, attach)];
		a.link.connect();
		await Promise.resolve();
		expect(a.link.phase).toBe('connected');
		b.link.connect();
		await Promise.resolve();
		expect(b.last().query().client).toBe(a.last().query().client);
		a.fire('document:visibilitychange');
		a.fire('window:online');
		await Promise.resolve();
		expect(b.link.phase).toBe('connected');
		expect(a.link.phase).toBe('taken');
		expect([a.sockets.length, b.sockets.length]).toEqual([1, 1]);
	});

	it('link_unasked_4002_reconnects_once', () => {
		const r = connected();
		r.last().drop(4002);
		expect(r.sockets).toHaveLength(2);
		expect(r.last().query()).not.toHaveProperty('sid');
		expect(r.last().query()).not.toHaveProperty('have');
		r.last().hello({ sid: SID2 });
		processed(r);
		expect(r.link.phase).toBe('connected');
		// Сеанс другой, и экран об этом говорит, хотя `sid` прежнего уже забыт.
		expect(r.writes).toHaveLength(1);
		expect(r.writes[0]).toContain(RESET_MODES);
		r.last().drop(4002);
		expect(r.link.phase).toBe('closed');
		expect(r.sockets).toHaveLength(2);
		// Новая причина — новая попытка.
		r.link.connect();
		r.last().hello({ sid: SID });
		r.last().drop(4002);
		expect(r.sockets).toHaveLength(4);
	});
});

describe('terminal link: повтор буфера (B36)', () => {
	/** Идёт повтор байтов 100…120. */
	function replaying(): Rig {
		const r = rig();
		r.link.connect();
		r.last().hello({ from: 100, to: 120, pre: 'P' });
		return r;
	}

	it('link_replay_holds_input_b36', () => {
		const r = replaying();
		r.last().bytes(10);
		r.last().bytes(10);
		// `pre` и первая порция. Принято всё, но не обработано: ответ терминала ещё впереди.
		for (const done of r.dones.splice(0, 2)) done?.();
		expect(r.link.phase).toBe('connecting');
		expect(r.link.hasSession()).toBe(true);
		r.link.send('\x1b[?1;2c');
		expect(r.last().input()).toEqual([]);
		processed(r);
		expect(r.link.phase).toBe('connected');
		// Отброшено, а не отложено.
		expect(r.last().input()).toEqual([]);
		r.link.send('x');
		expect(r.last().input()).toHaveLength(1);
	});

	it('link_replay_lets_ack_and_resize_through', () => {
		const r = replaying();
		r.last().bytes(10);
		processed(r);
		r.link.resize(100, 30);
		expect(r.link.phase).toBe('connecting');
		expect(r.last().texts()).toEqual(['{"t":"ack","n":110}', '{"t":"resize","cols":100,"rows":30}']);
	});

	it('link_replay_ends_inside_chunk', () => {
		const r = replaying();
		r.last().bytes(19);
		processed(r);
		expect(r.link.phase).toBe('connecting');
		r.last().bytes(50);
		processed(r);
		expect(r.link.phase).toBe('connected');
	});

	it('link_nothing_to_replay_opens_at_once', () => {
		const fresh = rig();
		fresh.link.connect();
		fresh.last().hello({ from: 100, to: 100 });
		expect(fresh.link.phase).toBe('connected');

		// Продолжение: пропущенное за обрыв — новый вывод, его программа ждёт ответа.
		const r = connected();
		r.last().drop(1006);
		r.last().hello({ from: 0, to: 50, reset: false });
		expect(r.link.phase).toBe('connected');
	});

	it.each([
		['другой сеанс', SID2],
		['тот же сеанс', SID],
	])('link_clearing_screen_holds_input: %s', (_, sid) => {
		const r = connected();
		// Вывод прежнего соединения терминал ещё не разобрал.
		r.last().bytes(10);
		r.last().drop(1006);
		r.last().hello({ sid, from: 30 });
		r.dones.shift()?.();
		expect(r.link.phase).toBe('connecting');
		r.link.send('\x1b[?1;2c');
		expect(r.last().input()).toEqual([]);
		processed(r);
		expect(r.link.phase).toBe('connected');
		r.link.send('x');
		expect(r.last().input()).toHaveLength(1);
	});

	it('link_clearing_of_replaced_connection_does_not_open', () => {
		const r = connected();
		r.last().drop(1006);
		r.last().hello({ from: 30 });
		r.last().drop(1006);
		r.last().hello({ sid: SID2, from: 30 });
		r.dones.shift()?.();
		expect(r.link.phase).toBe('connecting');
		processed(r);
		expect(r.link.phase).toBe('connected');
	});

	it('link_clearing_unfinished_at_break_holds_next', () => {
		const r = connected();
		r.last().drop(1006);
		r.last().hello({ from: 30 });
		r.last().drop(1006);
		r.last().hello({ from: 30, reset: false });
		expect(r.link.phase).toBe('connecting');
		processed(r);
		expect(r.link.phase).toBe('connected');
	});

	it('link_break_during_replay_keeps_input_held', () => {
		const r = replaying();
		r.last().bytes(10);
		r.last().drop(1006);
		expect(r.sockets).toHaveLength(2);
		expect(r.last().query()).toMatchObject({ sid: SID, have: '110' });
		r.last().hello({ from: 110, to: 130, reset: false });
		expect(r.link.phase).toBe('connecting');
		// Прежняя порция дошла до терминала уже при новом соединении.
		processed(r);
		expect(r.link.phase).toBe('connecting');
		expect(r.sockets.flatMap((s) => s.sent)).toEqual([]);
		r.last().bytes(10);
		processed(r);
		expect(r.link.phase).toBe('connected');
	});

	it('link_replay_received_before_break_opens_on_processed', () => {
		const r = replaying();
		r.last().bytes(20);
		r.last().drop(1006);
		processed(r);
		// Обработано, пока соединения не было.
		expect(r.link.phase).toBe('connecting');
		r.last().hello({ from: 120, reset: false });
		expect(r.link.phase).toBe('connected');
	});

	it('link_late_processing_does_not_reopen', () => {
		const ended = replaying();
		ended.last().bytes(20);
		ended.last().exit({ code: 0 });
		processed(ended);
		expect(ended.link.phase).toBe('ended');

		const lost = replaying();
		lost.last().bytes(20);
		lost.last().drop(1001);
		processed(lost);
		expect(lost.link.phase).toBe('lost');

		const again = replaying();
		again.last().bytes(20);
		again.post.mockImplementationOnce(() => new Promise<void>(() => {}));
		void again.link.restart();
		processed(again);
		expect(again.link.phase).toBe('connecting');
	});

	it('link_online_during_replay_does_not_take_over', () => {
		const r = connected();
		r.last().drop(4001);
		r.link.connect({ takeover: true });
		r.last().hello({ to: 20 });
		r.fire('window:online');
		expect(r.last().query().takeover).toBe('0');
	});

	it.each([undefined, 99, 100.5])('link_bad_hello_to: %s', (to) => {
		const r = rig();
		r.link.connect();
		r.last().hello({ from: 100, to });
		expect(r.link.phase).toBe('lost');
		expect(r.link.reason).toBe('badMessage');
		expect(r.last().closed).toBe(true);
		expect(r.writes).toEqual([]);
		expect(r.sockets).toHaveLength(1);
	});
});

describe('terminal link: Deps страницы', () => {
	afterEach(() => {
		vi.unstubAllGlobals();
	});

	it('browser_post_outlives_page', async () => {
		const fetchMock = vi.fn().mockResolvedValueOnce(new Response(null, { status: 204 })).mockResolvedValueOnce(new Response('{}', { status: 502 }));
		vi.stubGlobal('fetch', fetchMock);
		const deps = browserDeps({ write: () => {}, size: () => ({ cols: 80, rows: 24 }) });
		await deps.post('/x', 'тело');
		expect(fetchMock.mock.calls).toEqual([['/x', { method: 'POST', body: 'тело', keepalive: true }]]);
		await expect(deps.post('/x', '')).rejects.toThrow();
	});
});

describe('terminal link: закрытие (B17)', () => {
	it.each(WITHOUT_SESSION)('link_taken_page_sends_no_close: %s', async (phase, into) => {
		const r = connected();
		into(r);
		expect(r.link.phase).toBe(phase);
		expect(r.link.hasSession()).toBe(false);
		r.fire('window:pagehide');
		r.link.leave();
		expect(r.link.phase).toBe(phase);
		expect(r.beacons).toEqual([]);
		const before = r.sockets.length;
		r.fire('window:online');
		r.fire('document:visibilitychange');
		expect(r.sockets).toHaveLength(before);
		// «Начать новый» закрывать тоже нечего.
		await r.link.restart();
		expect(r.post).not.toHaveBeenCalled();
		expect(r.sockets).toHaveLength(before + 1);
	});

	it.each<[string, (r: Rig) => void]>([
		['connected', () => {}],
		['connecting', (r) => r.last().drop(1006)],
		['lost', (r) => r.last().drop(1001)],
	])('link_leave_closes_once_n4: %s', (phase, into) => {
		for (const leave of [(r: Rig) => r.link.leave(), (r: Rig) => r.fire('window:pagehide')]) {
			const r = connected();
			into(r);
			expect(r.link.phase).toBe(phase);
			expect(r.link.hasSession()).toBe(true);
			const client = r.last().query().client;
			const before = r.sockets.length;
			leave(r);
			expect(r.beacons).toEqual([['/api/m/terminal/close', JSON.stringify({ sid: SID, client })]]);
			expect(r.link.hasSession()).toBe(false);
			if (phase !== 'lost') expect(r.last().closed).toBe(true);
			r.link.leave();
			r.fire('window:pagehide');
			// Ответ модуля на свой же запрос.
			r.last().drop(4002);
			r.fire('window:online');
			expect(r.beacons).toHaveLength(1);
			expect(r.sockets).toHaveLength(before);
			// Закрытый сеанс забыт.
			r.link.connect();
			expect(r.last().query()).not.toHaveProperty('sid');
		}
	});

	it('link_no_session_before_hello', () => {
		const r = rig();
		r.link.connect();
		r.link.leave();
		r.fire('window:pagehide');
		expect(r.beacons).toEqual([]);
		// Ушедшая страница сеанса не берёт.
		expect(r.last().closed).toBe(true);
		r.last().hello({ pre: 'P' });
		expect(r.link.phase).toBe('closed');
		expect(r.link.hasSession()).toBe(false);
		expect(r.writes).toEqual([]);
	});

	it('link_restart_closes_then_connects', async () => {
		const r = connected();
		const client = r.last().query().client;
		let closed = () => {};
		r.post.mockImplementationOnce(() => new Promise<void>((done) => (closed = done)));
		const restarted = r.link.restart();
		expect(r.post.mock.calls).toEqual([['/api/m/terminal/close', JSON.stringify({ sid: SID, client })]]);
		expect(r.link.phase).toBe('connecting');
		// Ответ на своё закрытие — не чужой 4002.
		r.sockets[0].drop(4002);
		r.fire('window:online');
		expect(r.sockets).toHaveLength(1);
		closed();
		await restarted;
		expect(r.sockets).toHaveLength(2);
		expect(r.last().query()).not.toHaveProperty('sid');
		r.last().hello({ sid: SID2 });
		expect(r.writes[0]).toContain(RESET_MODES);
	});

	it('link_restart_failed_close_keeps_session', async () => {
		const r = connected();
		r.last().bytes(4);
		r.post.mockRejectedValueOnce(new Error('нет ответа'));
		await r.link.restart();
		expect(r.link.phase).toBe('lost');
		expect(r.link.reason).toBe('noAnswer');
		expect(r.link.hasSession()).toBe(true);
		expect(r.sockets).toHaveLength(1);
		r.link.connect();
		expect(r.last().query()).toMatchObject({ sid: SID, have: '4' });
	});

	it('link_leaving_during_restart_stops_it', async () => {
		const leave = (l: Link) => l.leave();
		for (const gone of [leave, (l: Link) => l.destroy()]) {
			const r = connected();
			let closed = () => {};
			r.post.mockImplementationOnce(() => new Promise<void>((done) => (closed = done)));
			const restarted = r.link.restart();
			gone(r.link);
			closed();
			await restarted;
			expect(r.beacons).toEqual([]);
			expect(r.sockets).toHaveLength(1);
			if (gone === leave) expect(r.link.phase).toBe('closed');
		}
	});

	it('link_destroy_is_not_leaving', () => {
		const r = connected();
		let calls = 0;
		r.link.subscribe(() => calls++);
		r.link.destroy();
		expect(r.last().closed).toBe(true);
		expect([...r.listeners.values()].every((set) => set.size === 0)).toBe(true);
		r.last().drop(1006);
		expect(r.beacons).toEqual([]);
		expect(r.sockets).toHaveLength(1);
		expect(calls).toBe(0);
	});
});
