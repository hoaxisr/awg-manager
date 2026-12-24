// Ядро API-клиента: транспорт (request), обработчики 401/сети, gateway-
// классификация. Доменные методы живут в client*-слоях (см. client.ts).
import { m } from '$lib/i18n';
import { validateApiResponse } from './validate';
import { isMockDevMode as envIsMockDevMode } from '$lib/env';
import { noteServerDate } from '$lib/utils/serverClock';
import type { Subscription, SingboxTunnel } from '$lib/types';


export type TrafficPeriod = '5m' | '10m' | '30m' | '1h' | '3h' | '6h' | '12h' | '24h';

const DIAGNOSTICS_SANITIZE_STORAGE_KEY = 'awgm.diagnostics.sanitizeLogs';

export function readDiagnosticsSanitizedPreference(): boolean {
	if (typeof localStorage === 'undefined') {
		return true;
	}
	// Missing key means safe default. The diagnostics privacy store persists
	// enabled as "1" and disabled/raw reveal as "0".
	return localStorage.getItem(DIAGNOSTICS_SANITIZE_STORAGE_KEY) !== '0';
}

export interface ApiResponse<T> {
	success?: boolean;
	error?: boolean | string;
	data?: T;
	message?: string;
	code?: string;
}

/**
 * Ошибка уровня шлюза (nginx перед awg-manager): 502/503/504 без JSON-тела.
 * Отдельный класс, чтобы вызывающие могли отличить «шлюз не дождался ответа»
 * (операция может продолжаться в фоне) от настоящей ошибки приложения.
 */
export class ApiGatewayError extends Error {
	readonly code = 'GATEWAY_ERROR';
	readonly status: number;

	constructor(message: string, status: number) {
		super(message);
		this.name = 'ApiGatewayError';
		this.status = status;
	}
}

/**
 * Сервер недоступен: fetch не дошёл до ответа. Отдельный класс с кодом, чтобы
 * классификаторы (utils/downloadError) узнавали сетевой сбой по коду, а не по
 * тексту — текст переводится и зависит от языка интерфейса.
 */
export class ApiNetworkError extends Error {
	readonly code = 'NETWORK_ERROR';

	constructor() {
		super(m.api_network_error());
		this.name = 'ApiNetworkError';
	}
}

/**
 * Ответ не от API: не JSON и не страница шлюза. Причина и тело ответа — порознь,
 * чтобы показ (utils/failure) убрал тело под «Подробности», не разбирая текст.
 */
export class ApiRawResponseError extends Error {
	readonly reason: string;
	readonly body: string;

	constructor(status: number, body: string) {
		super(m.api_server_error_text({ status, text: body }));
		this.name = 'ApiRawResponseError';
		this.reason = m.api_server_error({ status });
		this.body = body;
	}
}

/**
 * Правка по номеру строки отклонена: под этим номером на сервере уже другая
 * запись (409 ENTRY_CHANGED). Ничего не изменено, список на экране устарел.
 */
export class ApiEntryChangedError extends Error {
	constructor() {
		super(m.api_entry_changed());
		this.name = 'ApiEntryChangedError';
	}
}

/** Текст gateway-ошибки по статусу; undefined — статус не gateway-ский. */
function gatewayMessage(status: number): string | undefined {
	switch (status) {
		case 502:
			return m.api_gateway_502();
		case 503:
			return m.api_gateway_503();
		case 504:
			return m.api_gateway_504();
		default:
			return undefined;
	}
}


/** Чьи строки правились по номеру: слот TProxy (и перезаписи DNS) или FakeIP. */
export type IndexedList = 'router' | 'fakeip';

/** Код ошибки из тела ответа (request кладёт его в body); undefined — кода нет. */
export function apiErrorCode(err: unknown): string | undefined {
	const code = (err as { body?: { code?: unknown } } | null | undefined)?.body?.code;
	return typeof code === 'string' ? code : undefined;
}

/** Распознаёт отмену запроса (DOMException AbortError или Error c name === 'AbortError'). */
export function isAbortError(err: unknown): boolean {
	return (err instanceof DOMException || err instanceof Error) && err.name === 'AbortError';
}

/** Объединяет глобальный AbortSignal клиента с опциональным сигналом конкретного запроса. */
export function combineAbortSignals(
	globalSignal: AbortSignal,
	requestSignal?: AbortSignal
): { signal: AbortSignal; cleanup: () => void } {
	if (!requestSignal) {
		return { signal: globalSignal, cleanup: () => {} };
	}
	const anyFn = (AbortSignal as unknown as { any?: (signals: AbortSignal[]) => AbortSignal }).any;
	if (typeof anyFn === 'function') {
		return { signal: anyFn([globalSignal, requestSignal]), cleanup: () => {} };
	}
	const controller = new AbortController();
	const forward = (source: AbortSignal) => {
		if (!controller.signal.aborted) {
			controller.abort(source.reason);
		}
	};
	if (globalSignal.aborted) {
		forward(globalSignal);
		return { signal: controller.signal, cleanup: () => {} };
	}
	if (requestSignal.aborted) {
		forward(requestSignal);
		return { signal: controller.signal, cleanup: () => {} };
	}
	const onGlobal = () => forward(globalSignal);
	const onRequest = () => forward(requestSignal);
	globalSignal.addEventListener('abort', onGlobal, { once: true });
	requestSignal.addEventListener('abort', onRequest, { once: true });
	return {
		signal: controller.signal,
		cleanup: () => {
			globalSignal.removeEventListener('abort', onGlobal);
			requestSignal.removeEventListener('abort', onRequest);
		}
	};
}

export class CoreClient {
	protected baseUrl = '/api';
	protected onUnauthorized?: () => void;
	protected onConnectionLost?: () => void;
	protected onEntryChanged?: (list: IndexedList) => void;
	protected abortController = new AbortController();

	setUnauthorizedHandler(handler: () => void) {
		this.onUnauthorized = handler;
	}

	/** Истёкшая сессия, замеченная вне клиента (вендор-копия UI mt-c). */
	notifyUnauthorized() {
		this.onUnauthorized?.();
	}

	setConnectionLostHandler(handler: () => void) {
		this.onConnectionLost = handler;
	}

	/** Правка по номеру строки отклонена — обработчик перечитывает этот список. */
	setEntryChangedHandler(handler: (list: IndexedList) => void) {
		this.onEntryChanged = handler;
	}

	abortAll() {
		this.abortController.abort();
		this.abortController = new AbortController();
	}

	protected async request<T>(
		endpoint: string,
		options: RequestInit = {}
	): Promise<T> {
		const url = `${this.baseUrl}${endpoint}`;
		const { signal, cleanup } = combineAbortSignals(
			this.abortController.signal,
			options.signal ?? undefined
		);

		try {
			let response: Response;
			try {
				response = await fetch(url, {
					...options,
					credentials: 'same-origin',
					signal,
					headers: {
						'Content-Type': 'application/json',
						...options.headers
					}
				});
			} catch (e) {
				if (isAbortError(e) || signal.aborted) {
					throw e;
				}
				this.onConnectionLost?.();
				throw new ApiNetworkError();
			}

			noteServerDate(response.headers.get('date'));

			// Handle 401 Unauthorized
			if (response.status === 401) {
				this.onUnauthorized?.();
				throw new Error(m.api_session_expired());
			}

			const contentType = response.headers.get('content-type') || '';

			// Handle 503 Service Unavailable — preserve server message when present.
			if (response.status === 503) {
				if (contentType.includes('application/json')) {
					let message: string = m.api_service_unavailable();
					let body: ApiResponse<unknown> | undefined;
					try {
						body = (await response.json()) as ApiResponse<unknown>;
						if (body?.message) message = body.message;
					} catch {
						// keep default
					}
					// status и тело — как у прочих отказов: вызывающие различают
					// причину по body.code (например, RECOVERY_REQUIRED), а не по тексту.
					const err: Error & { status?: number; body?: unknown } = new Error(message);
					err.status = 503;
					err.body = body;
					throw err;
				}
				// Non-JSON 503 — страница шлюза (nginx), разметку не показываем.
				throw new ApiGatewayError(m.api_gateway_503(), 503);
			}

			if (!contentType.includes('application/json')) {
				const text = await response.text();
				// Gateway-ошибки (nginx перед awg-manager) отдают HTML-страницы —
				// классифицируем по статусу и никогда не показываем разметку.
				const gateway = gatewayMessage(response.status);
				if (gateway) {
					throw new ApiGatewayError(gateway, response.status);
				}
				const looksLikeHtml =
					contentType.includes('text/html') || text.trimStart().startsWith('<');
				if (looksLikeHtml) {
					throw new Error(m.api_server_error({ status: response.status }));
				}
				throw new ApiRawResponseError(response.status, text.substring(0, 100));
			}

			let data: ApiResponse<T>;
			try {
				data = await response.json();
			} catch (e) {
				if (isAbortError(e) || signal.aborted) {
					throw e;
				}
				throw new Error(m.api_bad_response({ status: response.status }));
			}

			if (!response.ok || data.error) {
				const rawError = typeof data.error === 'string' ? data.error : '';
				const err: Error & { status?: number; body?: unknown } = new Error(
					rawError || data.message || m.api_request_error({ status: response.status })
				);
				err.status = response.status;
				err.body = data;
				throw err;
			}

			// Runtime-проверка конверта по схеме из swagger: каст `as T` ниже
			// подкреплён фактической валидацией, а не доверием.
			validateApiResponse(options.method ?? 'GET', endpoint, data);

			return data.data as T;
		} finally {
			cleanup();
		}
	}

	protected isMockDevMode(): boolean {
		return envIsMockDevMode();
	}

	protected ensureMockSubscriptionMembers(sub: Subscription): Subscription {
		if (!this.isMockDevMode()) return sub;
		const baseMembers = Array.isArray(sub.members) ? [...sub.members] : [];
		const normalized: Subscription = {
			...sub,
			id: sub.id || 'sub-demo',
			label: sub.label || 'Demo Provider',
			selectorTag: sub.selectorTag || 'sub-demo',
			inboundTag: sub.inboundTag || 'sub-demo-in',
			listenPort: sub.listenPort || 11000,
			enabled: sub.enabled ?? true,
			lastError: '',
		};
		if (baseMembers.length >= 3) {
			const memberTags = baseMembers.map((member) => member.tag).filter(Boolean);
			const activeMember = normalized.activeMember && memberTags.includes(normalized.activeMember)
				? normalized.activeMember
				: memberTags[0] || '';
			return {
				...normalized,
				memberTags,
				members: baseMembers,
				activeMember,
				enabled: normalized.enabled,
			};
		}

		const seed = baseMembers[0] ?? {
			tag: `${normalized.selectorTag || 'sub-demo'}-001`,
			label: 'DE vless-tcp-reality #1',
			protocol: 'vless',
			server: 'demo-1.example.com',
			port: 443,
			sni: 'cdn.example.com',
			transport: 'tcp',
			security: 'reality',
		};

		for (let i = baseMembers.length; i < 3; i++) {
			const n = i + 1;
			const tag = `${normalized.selectorTag || 'sub-demo'}-${String(n).padStart(3, '0')}`;
			baseMembers.push({
				...seed,
				tag,
				label: `DE vless-tcp-reality #${n}`,
				server: `demo-${n}.example.com`,
				port: 443 + i,
			});
		}

		const memberTags = baseMembers.map((member) => member.tag).filter(Boolean);
		const activeMember = normalized.activeMember && memberTags.includes(normalized.activeMember)
			? normalized.activeMember
			: memberTags[0] || '';

		return {
			...normalized,
			memberTags,
			members: baseMembers,
			activeMember,
			enabled: normalized.enabled,
		};
	}

	protected buildMockOutboundFromTunnel(t: SingboxTunnel): Record<string, unknown> {
		const outbound: Record<string, unknown> = {
			type: t.protocol,
			tag: t.tag,
			server: t.server,
			server_port: t.port,
		};

		if (t.protocol === 'vless') {
			outbound.uuid = '00000000-0000-4000-8000-000000000001';
			const tls: Record<string, unknown> = {};
			if (t.sni) tls.server_name = t.sni;
			if (t.fingerprint) tls.utls = { enabled: true, fingerprint: t.fingerprint };
			if (t.security === 'reality') {
				tls.enabled = true;
				tls.reality = { enabled: true, public_key: 'EXAMPLE_PUBLIC_KEY', short_id: 'abcd1234' };
			} else if (t.security === 'tls') {
				tls.enabled = true;
			}
			const transport: Record<string, unknown> = { type: t.transport || 'tcp' };
			if (t.transport === 'grpc') transport.service_name = 'demo-service';
			outbound.transport = transport;
			if (Object.keys(tls).length > 0) outbound.tls = tls;
		} else if (t.protocol === 'hysteria2') {
			outbound.password = 'demo-password';
			outbound.tls = { enabled: true, server_name: t.sni || t.server };
		} else if (t.protocol === 'naive') {
			outbound.username = t.username || 'demo-user';
			outbound.password = 'demo-password';
			outbound.tls = { enabled: true, server_name: t.sni || t.server };
		} else if (t.protocol === 'trojan') {
			outbound.password = 'demo-password';
			outbound.tls = { enabled: true, server_name: t.sni || t.server };
			if (t.transport && t.transport !== 'tcp') {
				outbound.transport = { type: t.transport };
			}
		} else if (t.protocol === 'shadowsocks') {
			outbound.method = 'aes-256-gcm';
			outbound.password = 'demo-password';
		} else if (t.protocol === 'mieru') {
			outbound.transport = (t.transport || 'tcp').toUpperCase() === 'UDP' ? 'UDP' : 'TCP';
			outbound.username = t.username || 'demo-user';
			outbound.password = 'demo-password';
			outbound.server_ports = ['8443', '1000:2000'];
			outbound.multiplexing = 'MULTIPLEXING_LOW';
		} else if (t.protocol === 'trusttunnel') {
			outbound.username = t.username || 'demo-user';
			outbound.password = 'demo-password';
			outbound.quic = false;
			outbound.tls = { enabled: true, server_name: t.sni || t.server };
		}

		return outbound;
	}

}
