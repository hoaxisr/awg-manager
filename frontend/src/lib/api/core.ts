// Транспорт к ядру 3.0 (panel.md B16, B17): успех — голое тело, ошибка — плоское {code,message,details?}
// (ADR-0008). Клиент 2.x (client.ts) со своим конвертом живёт отдельно.
import { m } from '$lib/i18n';
import { noteServerDate } from '$lib/utils/serverClock';
import { readCapped } from './readCapped';

export class ApiError extends Error {
	constructor(
		public code: string,
		message: string,
		public status: number,
		public details?: Record<string, unknown>,
	) {
		super(message);
		this.name = 'ApiError';
	}
}

export type AuthLoss = 'auth_required' | 'session_expired';

const authLossListeners = new Set<(why: AuthLoss) => void>();

/** Ядро ответило, что входа нет. Возвращает отписку. */
export function onAuthLoss(fn: (why: AuthLoss) => void): () => void {
	authLossListeners.add(fn);
	return () => {
		authLossListeners.delete(fn);
	};
}

/** Номер входа: 401 на запрос, отправленный до нового входа, — о прежней сессии. */
let generation = 0;

export const authGeneration = () => generation;

export function authRenewed() {
	generation++;
}

let inFlight = new AbortController();

/** Вход кончился: ответы на отправленное уже никому не нужны (B17, B18). */
export function abortInFlight() {
	inFlight.abort();
	inFlight = new AbortController();
}

export interface CoreInit {
	method?: string;
	body?: unknown;
	signal?: AbortSignal;
	keepalive?: boolean;
	/** Тело длиннее — `bad_response`, чтение обрывается. */
	maxBytes?: number;
	/** Ответ — не JSON: тело возвращается строкой. Отказы — прежние. */
	text?: boolean;
}

export async function coreFetch<T>(path: string, init: CoreInit = {}): Promise<T> {
	const { method = 'GET', body, signal, keepalive, maxBytes } = init;
	const sentIn = generation;
	// Вопросы о самом входе его конец не отменяет: по ним форма узнаёт, что показать.
	const life = path.startsWith('/api/auth/') ? undefined : inFlight.signal;
	const payload =
		body === undefined
			? {}
			: body instanceof Blob
				? { headers: { 'Content-Type': 'application/octet-stream' }, body }
				: { headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) };
	const res = await fetch(path, {
		method,
		credentials: 'same-origin',
		signal: signal && life ? AbortSignal.any([signal, life]) : (signal ?? life),
		keepalive,
		...payload,
	});
	// «Сколько прошло» считается по часам роутера.
	noteServerDate(res.headers.get('date'));
	// Чтение и разбор порознь: отмена и обрыв на чтении — не «ответ не разобрался».
	const text = maxBytes === undefined ? await res.text() : await readCapped(res, maxBytes);
	if (text === null) throw badResponse(res.status);
	if (!res.ok) {
		const err = errorOf(res.status, text);
		if (err.status === 401 && sentIn === generation && (err.code === 'auth_required' || err.code === 'session_expired')) {
			abortInFlight();
			for (const fn of authLossListeners) fn(err.code);
		}
		throw err;
	}
	if (init.text) return text as T;
	// Без тела ядро отвечает не только 204, но и 202 (операции над модулями).
	if (text === '') return undefined as T;
	try {
		return JSON.parse(text) as T;
	} catch {
		throw badResponse(res.status);
	}
}

function errorOf(status: number, text: string): ApiError {
	let body: unknown;
	try {
		body = JSON.parse(text);
	} catch {
		return badResponse(status);
	}
	if (!isRecord(body) || typeof body.code !== 'string' || typeof body.message !== 'string') return badResponse(status);
	return new ApiError(body.code, body.message, status, isRecord(body.details) ? body.details : undefined);
}

function badResponse(status: number): ApiError {
	return new ApiError('bad_response', m.api_server_error({ status }), status);
}

function isRecord(v: unknown): v is Record<string, unknown> {
	return typeof v === 'object' && v !== null && !Array.isArray(v);
}

/** Запросы к ядру: `send` их шлёт, `at` превращает путь вызова в адрес. */
export function client(send: typeof coreFetch, at: (path: string) => string) {
	return {
		get: <T>(p: string) => send<T>(at(p)),
		post: <T>(p: string, body?: unknown, o?: Pick<CoreInit, 'keepalive' | 'text'>) => send<T>(at(p), { ...o, method: 'POST', body }),
		put: <T>(p: string, body?: unknown) => send<T>(at(p), { method: 'PUT', body }),
		patch: <T>(p: string, body?: unknown) => send<T>(at(p), { method: 'PATCH', body }),
		del: <T>(p: string, body?: unknown) => send<T>(at(p), { method: 'DELETE', body }),
		text: (p: string) => send<string>(at(p), { text: true }),
	};
}

/** Запросы модуля: пути — от `/api/m/<module>`. */
export function apiFor(module: string) {
	const base = `/api/m/${module}`;
	return {
		...client(coreFetch, (p) => base + p),
		/**
		 * Поток событий. Сам не переподключается (браузер делал бы это без срока): на обрыве закрывает
		 * и зовёт `onend`. Возвращает снятие.
		 */
		sse(p: string, events: readonly string[], on: (event: string, data: unknown) => void, onend?: () => void): () => void {
			const source = new EventSource(base + p);
			for (const name of events)
				source.addEventListener(name, (e) => {
					try {
						on(name, JSON.parse((e as MessageEvent<string>).data));
					} catch (error) {
						if (!(error instanceof SyntaxError)) throw error;
					}
				});
			source.onerror = () => {
				source.close();
				onend?.();
			};
			return () => source.close();
		},
		/** Билет одноразовый: на каждое соединение — новый. */
		async ws(p: string): Promise<WebSocket> {
			const { ticket } = await coreFetch<{ ticket: string }>('/api/auth/ticket', { method: 'POST' });
			const scheme = location.protocol === 'https:' ? 'wss:' : 'ws:';
			return new WebSocket(`${scheme}//${location.host}${base}${p}${p.includes('?') ? '&' : '?'}ticket=${ticket}`);
		},
	};
}
