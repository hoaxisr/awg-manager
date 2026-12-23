// Связь страницы терминала с модулем: одно соединение с сеансом, возврат после обрыва и закрытие
// (B17, B20, B25, B26, B28–B30). О странице и xterm знает только через Deps.
import { m } from '$lib/i18n';
import { CLOSE_URL, phaseForClose, retriesAtOnce, wsUrl, type Phase, type ServerMsg } from './protocol';

const CLIENT_KEY = 'awgm.terminal.client';
/** Кадр ввода, байт: большую вставку модуль засчитывает как знак жизни по частям (B27). */
const INPUT_FRAME = 16_384;
/** Сколько неразобранного вывода скрытая вкладка принимает, байт (B26): предел памяти браузера. */
const HIDDEN_QUEUE = 8 * 1024 * 1024;
/** Меньше этого порция в очереди не стоит, байт: запись в ней занимает память и сама. */
const CHUNK_COST = 32;

export interface Deps {
	socket(url: string): WebSocket;
	beacon(url: string, body: string): boolean;
	/** Отказ — и когда ответа нет, и когда он не 2xx. */
	post(url: string, body: string): Promise<void>;
	/** `sessionStorage`: `client` у каждой вкладки свой (B28). */
	storage: Pick<Storage, 'getItem' | 'setItem'>;
	random(): string;
	on(target: 'window' | 'document', event: 'online' | 'visibilitychange' | 'pagehide', fn: () => void): () => void;
	visible(): boolean;
	screen: {
		write(data: Uint8Array | string, done?: () => void): void;
		size(): { cols: number; rows: number };
	};
}

export interface Link {
	readonly phase: Phase;
	/**
	 * Почему `lost`, иначе пусто. Не текст, а ключ — словами его называет страница:
	 * `noAnswer` | `stopping` | `badMessage` | `inputTooBig` | `notStarted`.
	 */
	readonly reason: string;
	readonly exit: { code?: number; signal?: number } | null;
	subscribe(fn: () => void): () => void;
	connect(opts?: { takeover?: boolean }): void;
	/** Ввод до `connected` не копится: повтор после возврата застал бы другую программу. */
	send(data: string): void;
	resize(cols: number, rows: number): void;
	/** Уход со страницы: закрыть сеанс, сети не ждать. */
	leave(): void;
	/** «Начать заново». Прежний сеанс закрыть не удалось — `lost`, он остаётся. */
	restart(): Promise<void>;
	/** Есть сеанс, который закроется с уходом. */
	hasSession(): boolean;
	/** Снять соединение и подписки; сеанс остаётся. */
	destroy(): void;
}

function lostReason(code: number): string {
	switch (code) {
		case 1001:
			return 'stopping';
		case 1003:
			return 'badMessage';
		case 1009:
			return 'inputTooBig';
		case 1011:
			return 'notStarted';
		default:
			return 'noAnswer';
	}
}

/**
 * Переход экрана к другому сеансу: режимы прежней программы сняты, её текст остался выше. Курсор
 * сохраняется перед выходом с альтернативного экрана: `?1049l` возвращает его к сохранённому, а
 * `CSI ! p` сохранённое сбрасывает в начало экрана — новый вывод лёг бы поверх текста.
 */
function newSessionLine(): string {
	return `\x1b[!p\x1b7\x1b[?1049l\x1b[?1000l\x1b[?1006l\r\n\x1b[33m[${m.m_terminal_previous_ended()}]\x1b[0m\r\n`;
}

export function createLink(deps: Deps): Link {
	const client = deps.storage.getItem(CLIENT_KEY) ?? deps.random();
	deps.storage.setItem(CLIENT_KEY, client);
	const subscribers = new Set<() => void>();

	let phase: Phase = 'connecting';
	let reason = '';
	let exit: Link['exit'] = null;

	let ws: WebSocket | null = null;
	/** Номер поколения: события и подтверждения прежних сокетов узнаются по нему. */
	let gen = 0;
	let takeover = false;
	/** `hello` этого соединения пришёл, сеанс не кончился. */
	let greeted = false;
	/** Размер, который модулю уже назван. */
	let told = { cols: 0, rows: 0 };

	let sid: string | undefined;
	/** Принято байт вывода от начала сеанса. */
	let have = 0;
	/** Подтверждено этому соединению. */
	let acked = 0;
	/** Отдано терминалу и ещё не разобрано, в счёт `HIDDEN_QUEUE`; вместе с выводом прежних соединений. */
	let queued = 0;
	/** Чей вывод на экране. */
	let shown: string | undefined;
	/**
	 * Вывод на экране: терминал обработал до `seen` (-1 — ещё и не очистил экран), до `to` — повтор
	 * (B36). Переживает замену соединения: недоигранный повтор продолжается на новом.
	 */
	let view = { seen: 0, to: 0 };
	/** Подключение заново после непрошеного 4002 — одно на причину. */
	let reopened = false;

	function set(next: Phase, why = '') {
		phase = next;
		reason = why;
		for (const fn of [...subscribers]) fn();
	}

	function live(): boolean {
		return phase === 'connecting' || phase === 'connected' || phase === 'lost';
	}

	function drop() {
		gen++;
		greeted = false;
		ws?.close();
		ws = null;
	}

	function open(take: boolean) {
		drop();
		const mine = gen;
		takeover = take;
		told = deps.screen.size();
		exit = null;
		const s = deps.socket(wsUrl(location, { client, sid, have: sid === undefined ? undefined : have, ...told, takeover }));
		ws = s;
		s.binaryType = 'arraybuffer';
		s.onmessage = (ev: MessageEvent<string | ArrayBuffer>) => {
			if (mine !== gen) return;
			if (typeof ev.data === 'string') onText(JSON.parse(ev.data));
			else onBytes(new Uint8Array(ev.data));
		};
		s.onclose = (ev) => {
			if (mine === gen) onClose(ev.code);
		};
		set('connecting');
	}

	/** Подключение по причине: `connect()`, `online`, возврат вкладки (B30). */
	function cause(take = false) {
		reopened = false;
		open(take);
	}

	function onText(msg: ServerMsg) {
		if (msg.t === 'hello') {
			if (!Number.isInteger(msg.to) || msg.to < msg.from) {
				drop();
				set('lost', 'badMessage');
				return;
			}
			if (msg.reset) {
				// `ESC c` курсор у xterm.js не открывает.
				const clear = shown === undefined ? '' : shown === msg.sid ? '\x1bc\x1b[?25h' : newSessionLine();
				const text = clear + (msg.pre ?? '');
				// Перед своей записью в очереди терминала может стоять вывод прежнего сеанса.
				const at = { seen: clear ? -1 : msg.from, to: msg.to };
				view = at;
				if (text) {
					deps.screen.write(text, () => {
						at.seen = msg.from;
						ready();
					});
				}
			}
			sid = shown = msg.sid;
			have = acked = msg.from;
			greeted = true;
			ready();
			// Окно могло измениться, пока шло подключение.
			const now = deps.screen.size();
			if (now.cols !== told.cols || now.rows !== told.rows) resize(now.cols, now.rows);
		} else if (msg.t === 'exit') {
			// Сеанса уже нет: до закрытия сокета новый не создаст ни `online`, ни обрыв (B13).
			exit = { code: msg.code, signal: msg.signal };
			sid = undefined;
			greeted = false;
			set('ended');
		}
	}

	/**
	 * Ввод открыт, когда терминал обработал повтор и всё, что было до него: на старые запросы он
	 * отвечает так же, как на новые, а спрашивавшей программы уже нет (B36).
	 */
	function ready() {
		if (greeted && phase === 'connecting' && view.seen >= view.to) set('connected');
	}

	function ack(n: number) {
		if (n <= acked) return;
		acked = n;
		ws?.send(JSON.stringify({ t: 'ack', n }));
	}

	/**
	 * Разбор в скрытой вкладке браузер прореживает: подтверждать по нему — остановить программу на
	 * роутере. Поэтому принятое подтверждается сразу, пока очередь терминала не больше предела (B26).
	 */
	function ackHidden() {
		if (greeted && !deps.visible() && queued <= HIDDEN_QUEUE) ack(have);
	}

	function onBytes(data: Uint8Array) {
		have += data.length;
		const cost = Math.max(data.length, CHUNK_COST);
		queued += cost;
		const n = have;
		const mine = gen;
		const at = view;
		deps.screen.write(data, () => {
			queued -= cost;
			at.seen = n;
			if (mine === gen) ack(n);
			ackHidden();
			ready();
		});
		ackHidden();
	}

	function onClose(code: number) {
		const wasConnected = greeted;
		drop();
		const next = phaseForClose(code, exit !== null);
		if (next === 'closed' && !reopened) {
			// Свой `close` снял бы поколение: этот — запоздавший, от прежней страницы вкладки (B17).
			reopened = true;
			sid = undefined;
			open(false);
		} else if (next === 'lost' && wasConnected && retriesAtOnce(code)) {
			open(false);
		} else {
			set(next, next === 'lost' ? lostReason(code) : '');
		}
	}

	function resize(cols: number, rows: number) {
		if (!greeted) return;
		told = { cols, rows };
		ws?.send(JSON.stringify({ t: 'resize', cols, rows }));
	}

	function hasSession(): boolean {
		return sid !== undefined && live();
	}

	function leave() {
		if (!live()) return;
		if (sid !== undefined) deps.beacon(CLOSE_URL, JSON.stringify({ sid, client }));
		sid = undefined;
		drop();
		set('closed');
	}

	const off = [
		// Соединение, пережившее смену сети, может оказаться мёртвым; замена вывода не теряет (B20).
		deps.on('window', 'online', () => {
			if (phase === 'lost' || (ws && live())) cause(phase === 'connecting' && !greeted && takeover);
		}),
		deps.on('document', 'visibilitychange', () => {
			if (phase === 'lost' && deps.visible()) cause();
			ackHidden();
		}),
		deps.on('window', 'pagehide', leave),
	];

	return {
		get phase() {
			return phase;
		},
		get reason() {
			return reason;
		},
		get exit() {
			return exit;
		},
		subscribe(fn) {
			subscribers.add(fn);
			return () => subscribers.delete(fn);
		},
		connect(opts) {
			cause(opts?.takeover);
		},
		send(data) {
			if (phase !== 'connected') return;
			// `encodeInto` пишет только целые символы.
			for (let rest = data; rest; ) {
				const frame = new Uint8Array(Math.min(INPUT_FRAME, rest.length * 3));
				const { read, written } = new TextEncoder().encodeInto(rest, frame);
				ws?.send(frame.subarray(0, written));
				rest = rest.slice(read);
			}
		},
		resize,
		leave,
		async restart() {
			if (hasSession()) {
				const old = sid;
				// Забыт до ответа: уход в это время закрыл бы его второй раз.
				sid = undefined;
				drop();
				const mine = gen;
				set('connecting');
				const closed = await deps.post(CLOSE_URL, JSON.stringify({ sid: old, client })).then(
					() => true,
					() => false,
				);
				// Пока ждали, страница ушла или подключилась сама.
				if (mine !== gen) return;
				if (!closed) {
					sid = old;
					set('lost', 'noAnswer');
					return;
				}
			}
			cause();
		},
		hasSession,
		destroy() {
			for (const fn of off) fn();
			subscribers.clear();
			drop();
		},
	};
}

/** Deps страницы: `WebSocket` и `sendBeacon` зовутся только здесь. */
export function browserDeps(screen: Deps['screen']): Deps {
	return {
		socket: (url) => new WebSocket(url),
		beacon: (url, body) => navigator.sendBeacon(url, body),
		async post(url, body) {
			// `keepalive`: уход во время «Начать заново» не отменит закрытие.
			const res = await fetch(url, { method: 'POST', body, keepalive: true });
			if (!res.ok) throw new Error(res.statusText);
		},
		storage: sessionStorage,
		// `crypto.randomUUID` по plain HTTP нет.
		random: () => Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, '0')).join(''),
		on(target, event, fn) {
			const t = target === 'window' ? window : document;
			t.addEventListener(event, fn);
			return () => t.removeEventListener(event, fn);
		},
		visible: () => document.visibilityState === 'visible',
		screen,
	};
}
