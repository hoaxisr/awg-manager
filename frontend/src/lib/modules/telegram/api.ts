// Запросы модуля telegram через общий транспорт ядра 3.0 (MODULES.md §6):
// успех — голое тело, ошибка — ApiError {code,message,status,details?}; 401 обрабатывает CoreLogin.
// Ответы нормализуются вручную: посторонние поля (включая секреты и произвольные ошибки) отбрасываются.
import { ApiError, apiFor } from '$lib/api/core';
import { m } from '$lib/i18n';

const api = apiFor('telegram');

export interface TelegramStatus {
	module: string;
	ready: boolean;
}

export type Scenario = 'dual' | 'direct_fake_tls' | 'cdn_http';
export type NetworkPreset = 'cdn_keendns' | 'cdn_static' | 'keendns' | 'static_ip';
export type CarrierMode = 'https' | 'https-lanes' | 'websocket' | 'websocket-lanes';
export type UpstreamKind = 'direct' | 'socks5';
export type UpstreamHealth = 'ok' | 'degraded' | 'interface_down';

export interface PublicTelegramUser {
	id: string;
	remark: string;
	secretMasked: string;
	enabled: boolean;
	createdAt: string;
}

export interface PublicUpstream {
	id: string;
	kind: UpstreamKind;
	device: string;
	address: string;
	username: string;
	passwordSet: boolean;
	weight: number;
	enabled: boolean;
}

export interface WebProxyEndpoint {
	id: string;
	hostname: string;
	listenPort: number;
	adminPort: number;
	description: string;
	preset?: NetworkPreset;
	carrierMode?: CarrierMode;
	isCdn: boolean;
	enabled: boolean;
	externalBackend: boolean;
	publicUpstream: string;
	basePath: string;
}

export interface TelegramConfig {
	schema: number;
	enabled: boolean;
	scenario: Scenario;
	networkPreset?: NetworkPreset;
	listenPort: number;
	adminPort: number;
	publicHostname: string;
	directHost: string;
	directPort: number;
	secretMasked: string;
	backend: string;
	carrierMode: CarrierMode;
	upstreamDevice: string;
	upstreams: PublicUpstream[];
	coverUpstream: string;
	tlsDomain: string;
	legacyActive: boolean;
	legacyExpiresAt?: string;
	legacySecretMasked: string;
	endpoints: WebProxyEndpoint[];
	users: PublicTelegramUser[];
}

export interface TproxyStats {
	sessionsLive: number;
	streamsLive: number;
	backendDialsInFlight: number;
	pendingBytes: number;
	pendingItems: number;
	sessionsCreatedTotal: number;
	sessionsClosedTotal: number;
	streamsOpenedTotal: number;
	streamsRejectedTotal: number;
	backendDialFailuresTotal: number;
	bytesUpTotal: number;
	bytesDownTotal: number;
	limitHitsTotal: number;
}

export interface TrafficStats {
	mtproto: { connectedCount: number };
	tproxy: TproxyStats;
}

export interface WebProxyStatusLink {
	id: string;
	hostname: string;
	description: string;
	preset: NetworkPreset;
	carrierMode: CarrierMode;
	isCdn: boolean;
}

export interface TelegramRuntimeStatus {
	running: boolean;
	scenario: Scenario;
	port: number;
	directOnline: boolean;
	rawOnline: boolean;
	webProxyOnline: boolean;
	backendOnline: boolean;
	backendAddr: string;
	upstreamStatus: UpstreamHealth;
	networkPreset?: NetworkPreset;
	carrierMode: CarrierMode;
	publicHost: string;
	directHost: string;
	directPort: number;
	tlsDomain: string;
	secretMasked: string;
	legacySecretMasked: string;
	legacyActive: boolean;
	legacyExpiresAt?: string;
	legacyExpiredPendingReconcile: boolean;
	directWanError: string;
	webProxies: WebProxyStatusLink[];
	users: PublicTelegramUser[];
	stats: TrafficStats;
}

export interface ListenerInfo {
	id: string;
	listen: string;
	admin?: string;
}

export interface TransportInfo {
	webTproxy: string;
	directMtproto: string;
	rawMtproto: string;
	hostNetwork: string;
}

export interface TelegramState {
	module: string;
	ready: boolean;
	status: TelegramRuntimeStatus;
	transport: TransportInfo;
	listeners: ListenerInfo[];
	runtimeError: string | null;
	tproxyGeneration: number;
}

export interface ProfileLimitInfo {
	name: string;
	backend: string;
	carrierMode: CarrierMode;
	secretLenBytes: number;
}

export interface EndpointLimitInfo {
	endpointId: string;
	configFile: string;
	profilesFile: string;
	publicHostname: string;
	listen: string;
	adminListen: string;
	profiles: ProfileLimitInfo[];
}

export interface LimitsResponse {
	totalRamMb: number;
	lowRam: boolean;
	webEnabled: boolean;
	endpoints: EndpointLimitInfo[];
}

export interface WebProxyLink {
	id: string;
	hostname: string;
	description: string;
	tgUrl: string;
	tmeUrl: string;
	bridgeUrl: string;
	isCdn: boolean;
}

export interface RevealResponse {
	userId: string;
	userRemark: string;
	directHost: string;
	directPort: number;
	tlsDomain: string;
	tgUrl: string;
	tmeUrl: string;
	bridgeUrl: string;
	mtproxySecret: string;
	mtproxyUrl: string;
	mtproxyTmeUrl: string;
	webProxies: WebProxyLink[];
}

export interface ResetResult {
	server: string;
	reset: boolean;
	warnings: string[];
}

/** Входные данные PUT /config: только известные полям ConfigPatch (camelCase). */
export interface UpstreamPatch {
	id: string;
	kind: UpstreamKind;
	device: string;
	address: string;
	username: string;
	password?: string;
	weight: number;
	enabled: boolean;
}

export interface ConfigPatch {
	enabled?: boolean;
	scenario?: Scenario;
	networkPreset?: NetworkPreset | '';
	listenPort?: number;
	adminPort?: number;
	publicHostname?: string;
	directHost?: string;
	directPort?: number;
	secret?: string;
	backend?: string;
	carrierMode?: CarrierMode;
	upstreamDevice?: string;
	upstreams?: UpstreamPatch[];
	coverUpstream?: string;
	tlsDomain?: string;
	endpoints?: WebProxyEndpoint[];
}

export interface ActionRequest {
	action: string;
	userId?: string;
	remark?: string;
	enabled?: boolean;
	secret?: string;
	regenerateSecret?: boolean;
}

/** Безопасное подмножество info исполнителя: direct (0.0.0.0/loopback) и строго loopback raw. */
export interface EngineInfo {
	direct: string | null;
	raw: string | null;
}

export interface EngineState {
	available: boolean;
	running: boolean;
	busy: boolean;
	info: EngineInfo | null;
	saved: boolean;
	enabled: boolean;
	error: string | null;
}

export type EnginesResponse = Record<string, EngineState>;

const SCENARIOS: readonly Scenario[] = ['dual', 'direct_fake_tls', 'cdn_http'];
const PRESETS: readonly NetworkPreset[] = ['cdn_keendns', 'cdn_static', 'keendns', 'static_ip'];
const CARRIERS: readonly CarrierMode[] = ['https', 'https-lanes', 'websocket', 'websocket-lanes'];
const UPSTREAM_KINDS: readonly UpstreamKind[] = ['direct', 'socks5'];
const UPSTREAM_HEALTH: readonly UpstreamHealth[] = ['ok', 'degraded', 'interface_down'];

// Произвольный текст ошибки исполнителя наружу не отдаётся: только закрытый набор кодов контракта.
const ENGINE_ERRORS = new Set([
	'absent',
	'unavailable',
	'not_implemented',
	'failed',
	'start_failed',
	'invalid_config',
	'invalid_listen',
	'invalid_port',
	'port_conflict',
	'no_active_secret',
	'invalid_user',
	'invalid_secret',
	'bind_direct_failed',
	'bind_raw_failed',
	'direct_listener_failed',
	'raw_listener_failed',
	'invalid_body',
	'protocol_error',
	'timeout',
	'engine_error',
	'cancelled',
	'already_running',
	'engine_rejected',
	'engine_unavailable',
	'start_timeout',
	'stop_timeout',
	'too_large',
	'store_failed',
	'error',
]);
const LOOPBACK_ADDR = /^(?:127\.0\.0\.1|\[::1\]):[0-9]{1,5}$/;
const DIRECT_LISTEN_ADDR = /^(?:127\.0\.0\.1|0\.0\.0\.0|\[::1\]|\[::\]):[0-9]{1,5}$/;

type Rec = Record<string, unknown>;

function isRec(v: unknown): v is Rec {
	return typeof v === 'object' && v !== null && !Array.isArray(v);
}

function rec(v: unknown): Rec | null {
	return isRec(v) ? v : null;
}

function text(v: unknown, fallback = ''): string {
	return typeof v === 'string' ? v : fallback;
}

function bool(v: unknown, fallback = false): boolean {
	return typeof v === 'boolean' ? v : fallback;
}

function num(v: unknown, fallback = 0): number {
	return typeof v === 'number' && Number.isFinite(v) ? v : fallback;
}

function port(v: unknown, fallback = 0): number {
	const n = num(v, fallback);
	return Number.isInteger(n) && n >= 0 && n <= 65535 ? n : fallback;
}

function list(v: unknown): unknown[] {
	return Array.isArray(v) ? v : [];
}

function oneOf<T extends string>(v: unknown, allowed: readonly T[], fallback: T): T {
	if (typeof v === 'string') {
		for (const item of allowed) {
			if (v === item) return item;
		}
	}
	return fallback;
}

function optionalOneOf<T extends string>(v: unknown, allowed: readonly T[]): T | undefined {
	if (typeof v === 'string') {
		for (const item of allowed) {
			if (v === item) return item;
		}
	}
	return undefined;
}

function invalidBody(status = 200): ApiError {
	return new ApiError('invalid_response', m.m_telegram_invalid_status(), status);
}

function normalizeUser(v: unknown): PublicTelegramUser | null {
	const r = rec(v);
	if (r === null || typeof r.id !== 'string') return null;
	return {
		id: r.id,
		remark: text(r.remark),
		secretMasked: text(r.secretMasked),
		enabled: bool(r.enabled),
		createdAt: text(r.createdAt),
	};
}

function normalizeUsers(v: unknown): PublicTelegramUser[] {
	return list(v)
		.map(normalizeUser)
		.filter((u): u is PublicTelegramUser => u !== null);
}

function normalizeUpstream(v: unknown): PublicUpstream | null {
	const r = rec(v);
	if (r === null) return null;
	return {
		id: text(r.id),
		kind: oneOf(r.kind, UPSTREAM_KINDS, 'direct'),
		device: text(r.device),
		address: text(r.address),
		username: text(r.username),
		passwordSet: bool(r.passwordSet),
		weight: num(r.weight, 1),
		enabled: bool(r.enabled),
	};
}

function normalizeUpstreams(v: unknown): PublicUpstream[] {
	return list(v)
		.map(normalizeUpstream)
		.filter((u): u is PublicUpstream => u !== null);
}

function normalizeEndpoint(v: unknown): WebProxyEndpoint | null {
	const r = rec(v);
	if (r === null) return null;
	const preset = optionalOneOf(r.preset, PRESETS);
	const carrier = optionalOneOf(r.carrierMode, CARRIERS);
	return {
		id: text(r.id),
		hostname: text(r.hostname),
		listenPort: port(r.listenPort),
		adminPort: port(r.adminPort),
		description: text(r.description),
		...(preset === undefined ? {} : { preset }),
		...(carrier === undefined ? {} : { carrierMode: carrier }),
		isCdn: bool(r.isCdn),
		enabled: bool(r.enabled, true),
		externalBackend: bool(r.externalBackend),
		publicUpstream: text(r.publicUpstream),
		basePath: text(r.basePath),
	};
}

function normalizeEndpoints(v: unknown): WebProxyEndpoint[] {
	return list(v)
		.map(normalizeEndpoint)
		.filter((e): e is WebProxyEndpoint => e !== null);
}

export function normalizeConfig(body: unknown, status = 200): TelegramConfig {
	const r = rec(body);
	if (r === null) throw invalidBody(status);
	const networkPreset = optionalOneOf(r.networkPreset, PRESETS);
	const legacyExpiresAt = text(r.legacyExpiresAt);
	return {
		schema: num(r.schema, 1),
		enabled: bool(r.enabled),
		scenario: oneOf(r.scenario, SCENARIOS, 'dual'),
		...(networkPreset === undefined ? {} : { networkPreset }),
		listenPort: port(r.listenPort),
		adminPort: port(r.adminPort),
		publicHostname: text(r.publicHostname),
		directHost: text(r.directHost),
		directPort: port(r.directPort),
		secretMasked: text(r.secretMasked),
		backend: text(r.backend),
		carrierMode: oneOf(r.carrierMode, CARRIERS, 'websocket'),
		upstreamDevice: text(r.upstreamDevice),
		upstreams: normalizeUpstreams(r.upstreams),
		coverUpstream: text(r.coverUpstream),
		tlsDomain: text(r.tlsDomain),
		legacyActive: bool(r.legacyActive),
		...(legacyExpiresAt === '' ? {} : { legacyExpiresAt }),
		legacySecretMasked: text(r.legacySecretMasked),
		endpoints: normalizeEndpoints(r.endpoints),
		users: normalizeUsers(r.users),
	};
}

function normalizeTproxyStats(v: unknown): TproxyStats {
	const r = rec(v) ?? {};
	return {
		sessionsLive: num(r.sessionsLive),
		streamsLive: num(r.streamsLive),
		backendDialsInFlight: num(r.backendDialsInFlight),
		pendingBytes: num(r.pendingBytes),
		pendingItems: num(r.pendingItems),
		sessionsCreatedTotal: num(r.sessionsCreatedTotal),
		sessionsClosedTotal: num(r.sessionsClosedTotal),
		streamsOpenedTotal: num(r.streamsOpenedTotal),
		streamsRejectedTotal: num(r.streamsRejectedTotal),
		backendDialFailuresTotal: num(r.backendDialFailuresTotal),
		bytesUpTotal: num(r.bytesUpTotal),
		bytesDownTotal: num(r.bytesDownTotal),
		limitHitsTotal: num(r.limitHitsTotal),
	};
}

function normalizeTrafficStats(v: unknown): TrafficStats {
	const r = rec(v) ?? {};
	const mt = rec(r.mtproto) ?? {};
	return { mtproto: { connectedCount: num(mt.connectedCount) }, tproxy: normalizeTproxyStats(r.tproxy) };
}

function normalizeStatusLink(v: unknown): WebProxyStatusLink | null {
	const r = rec(v);
	if (r === null) return null;
	return {
		id: text(r.id),
		hostname: text(r.hostname),
		description: text(r.description),
		preset: oneOf(r.preset, PRESETS, 'static_ip'),
		carrierMode: oneOf(r.carrierMode, CARRIERS, 'websocket'),
		isCdn: bool(r.isCdn),
	};
}

function normalizeRuntimeStatus(v: unknown, status = 200): TelegramRuntimeStatus {
	const r = rec(v);
	if (r === null) throw invalidBody(status);
	const networkPreset = optionalOneOf(r.networkPreset, PRESETS);
	const legacyExpiresAt = text(r.legacyExpiresAt);
	return {
		running: bool(r.running),
		scenario: oneOf(r.scenario, SCENARIOS, 'dual'),
		port: port(r.port),
		directOnline: bool(r.directOnline),
		rawOnline: bool(r.rawOnline),
		webProxyOnline: bool(r.webProxyOnline),
		backendOnline: bool(r.backendOnline),
		backendAddr: text(r.backendAddr),
		upstreamStatus: oneOf(r.upstreamStatus, UPSTREAM_HEALTH, 'ok'),
		...(networkPreset === undefined ? {} : { networkPreset }),
		carrierMode: oneOf(r.carrierMode, CARRIERS, 'websocket'),
		publicHost: text(r.publicHost),
		directHost: text(r.directHost),
		directPort: port(r.directPort),
		tlsDomain: text(r.tlsDomain),
		secretMasked: text(r.secretMasked),
		legacySecretMasked: text(r.legacySecretMasked),
		legacyActive: bool(r.legacyActive),
		...(legacyExpiresAt === '' ? {} : { legacyExpiresAt }),
		legacyExpiredPendingReconcile: bool(r.legacyExpiredPendingReconcile),
		directWanError: text(r.directWanError),
		webProxies: list(r.webProxies)
			.map(normalizeStatusLink)
			.filter((x): x is WebProxyStatusLink => x !== null),
		users: normalizeUsers(r.users),
		stats: normalizeTrafficStats(r.stats),
	};
}

export function normalizeState(body: unknown, status = 200): TelegramState {
	const r = rec(body);
	if (r === null) throw invalidBody(status);
	const statusRaw = rec(r.status);
	const transport = rec(r.transport);
	if (statusRaw === null || transport === null) throw invalidBody(status);
	return {
		module: text(r.module, 'telegram'),
		ready: bool(r.ready),
		status: normalizeRuntimeStatus(statusRaw, status),
		transport: {
			webTproxy: text(transport.webTproxy),
			directMtproto: text(transport.directMtproto),
			rawMtproto: text(transport.rawMtproto),
			hostNetwork: text(transport.hostNetwork),
		},
		listeners: list(r.listeners)
			.map((v): ListenerInfo | null => {
				const lr = rec(v);
				if (lr === null) return null;
				const admin = text(lr.admin);
				return {
					id: text(lr.id),
					listen: text(lr.listen),
					...(admin === '' ? {} : { admin }),
				};
			})
			.filter((l): l is ListenerInfo => l !== null),
		runtimeError: typeof r.runtimeError === 'string' ? r.runtimeError : null,
		tproxyGeneration: num(r.tproxyGeneration),
	};
}

function normalizeLimits(body: unknown, status = 200): LimitsResponse {
	const r = rec(body);
	if (r === null) throw invalidBody(status);
	return {
		totalRamMb: num(r.totalRamMb),
		lowRam: bool(r.lowRam),
		webEnabled: bool(r.webEnabled),
		endpoints: list(r.endpoints)
			.map((v): EndpointLimitInfo | null => {
				const er = rec(v);
				if (er === null) return null;
				return {
					endpointId: text(er.endpointId),
					configFile: text(er.configFile),
					profilesFile: text(er.profilesFile),
					publicHostname: text(er.publicHostname),
					listen: text(er.listen),
					adminListen: text(er.adminListen),
					profiles: list(er.profiles)
						.map((p): ProfileLimitInfo | null => {
							const pr = rec(p);
							if (pr === null) return null;
							return {
								name: text(pr.name),
								backend: text(pr.backend),
								carrierMode: oneOf(pr.carrierMode, CARRIERS, 'websocket'),
								secretLenBytes: num(pr.secretLenBytes),
							};
						})
						.filter((p): p is ProfileLimitInfo => p !== null),
				};
			})
			.filter((e): e is EndpointLimitInfo => e !== null),
	};
}

function normalizeLink(v: unknown): WebProxyLink | null {
	const r = rec(v);
	if (r === null) return null;
	return {
		id: text(r.id),
		hostname: text(r.hostname),
		description: text(r.description),
		tgUrl: text(r.tgUrl),
		tmeUrl: text(r.tmeUrl),
		bridgeUrl: text(r.bridgeUrl),
		isCdn: bool(r.isCdn),
	};
}

function normalizeReveal(body: unknown, status = 200): RevealResponse {
	const r = rec(body);
	if (r === null) throw invalidBody(status);
	return {
		userId: text(r.userId),
		userRemark: text(r.userRemark),
		directHost: text(r.directHost),
		directPort: port(r.directPort),
		tlsDomain: text(r.tlsDomain),
		tgUrl: text(r.tgUrl),
		tmeUrl: text(r.tmeUrl),
		bridgeUrl: text(r.bridgeUrl),
		mtproxySecret: text(r.mtproxySecret),
		mtproxyUrl: text(r.mtproxyUrl),
		mtproxyTmeUrl: text(r.mtproxyTmeUrl),
		webProxies: list(r.webProxies)
			.map(normalizeLink)
			.filter((x): x is WebProxyLink => x !== null),
	};
}

function normalizeReset(body: unknown, status = 200): ResetResult {
	const r = rec(body);
	if (r === null) throw invalidBody(status);
	return {
		server: text(r.server, 'telegram'),
		reset: bool(r.reset),
		warnings: list(r.warnings).filter((w): w is string => typeof w === 'string'),
	};
}

function safeLoopbackAddr(v: unknown): string | null {
	return typeof v === 'string' && LOOPBACK_ADDR.test(v) ? v : null;
}

function safeDirectAddr(v: unknown): string | null {
	return typeof v === 'string' && DIRECT_LISTEN_ADDR.test(v) ? v : null;
}

function normalizeEngine(v: unknown): EngineState {
	const r = rec(v) ?? {};
	const rawInfo = rec(r.info);
	let info: EngineInfo | null = null;
	if (rawInfo !== null) {
		info = { direct: safeDirectAddr(rawInfo.direct), raw: safeLoopbackAddr(rawInfo.raw) };
	}
	let error: string | null = null;
	if (r.error !== undefined && r.error !== null) {
		error = typeof r.error === 'string' && ENGINE_ERRORS.has(r.error) ? r.error : 'engine_error';
	}
	return {
		available: bool(r.available),
		running: bool(r.running),
		busy: bool(r.busy),
		info,
		saved: bool(r.saved),
		enabled: bool(r.enabled),
		error,
	};
}

export function normalizeEngines(body: unknown, status = 200): EnginesResponse {
	const r = rec(body);
	if (r === null) throw invalidBody(status);
	// Telegram использует только исполнитель mtproto; остальные виды и служебные
	// ключи ответа (включая __proto__ и посторонние поля) не принимаются.
	const mtproto = rec(r.mtproto);
	if (mtproto === null) return {};
	return { mtproto: normalizeEngine(mtproto) };
}

export async function getStatus(): Promise<TelegramStatus> {
	const body = await api.get<unknown>('/status');
	const r = rec(body);
	if (r === null || r.module !== 'telegram' || typeof r.ready !== 'boolean') {
		throw invalidBody(200);
	}
	// Только поля контракта: посторонние данные ответа (в том числе секреты) не сохраняются.
	return { module: r.module, ready: r.ready };
}

export async function getState(): Promise<TelegramState> {
	return normalizeState(await api.get<unknown>('/state'), 200);
}

export async function getConfig(): Promise<TelegramConfig> {
	return normalizeConfig(await api.get<unknown>('/config'), 200);
}

export async function putConfig(patch: ConfigPatch): Promise<TelegramConfig> {
	return normalizeConfig(await api.put<unknown>('/config', patch), 200);
}

export async function getUsers(): Promise<PublicTelegramUser[]> {
	const body = await api.get<unknown>('/users');
	if (!Array.isArray(body)) throw invalidBody(200);
	return normalizeUsers(body);
}

export async function postAction(req: ActionRequest): Promise<TelegramRuntimeStatus> {
	return normalizeRuntimeStatus(await api.post<unknown>('/action', req), 200);
}

export async function revealUser(userId: string): Promise<RevealResponse> {
	return normalizeReveal(await api.post<unknown>('/reveal', { userId }), 200);
}

export async function resetTelegram(): Promise<ResetResult> {
	return normalizeReset(await api.post<unknown>('/reset', {}), 200);
}

export async function getLimits(): Promise<LimitsResponse> {
	return normalizeLimits(await api.get<unknown>('/limits'), 200);
}

export async function getEngines(): Promise<EnginesResponse> {
	try {
		return normalizeEngines(await api.get<unknown>('/engines'), 200);
	} catch (e) {
		if (e instanceof ApiError) {
			if (e.code === 'invalid_response') throw e;
			if (e.code === 'bad_response' && e.status >= 200 && e.status < 300) throw invalidBody(e.status);
			// Сообщение и детали ошибки исполнителя не пробрасываются: только безопасный код и локальный текст.
			const code = /^[a-z0-9_.-]{1,64}$/i.test(e.code) ? e.code : 'engine_unavailable';
			throw new ApiError(code, m.m_telegram_engine_error_engines(), e.status);
		}
		throw e;
	}
}
