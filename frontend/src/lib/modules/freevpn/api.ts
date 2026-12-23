import { m } from '$lib/i18n';

// Запросы модуля freevpn к /api/m/freevpn/*: успех — голый JSON, ошибка — {code,message}.
const URL_BASE = '/api/m/freevpn';
const URL_STATUS = `${URL_BASE}/status`;
const URL_STATE = `${URL_BASE}/state`;
const URL_TARGETS = `${URL_BASE}/targets`;

export interface FreevpnStatus {
	module: string;
	ready: boolean;
}

export type WarpTokenOrigin = 'official' | 'relay' | 'unknown';
export type TargetMode = 'kernel' | 'native';
export type ProtocolKind = 'awg' | 'wg';
export type ProfileMode = 'single' | 'multi';
export type ProviderKind = 'warp' | 'proton';
export type LicenseWarning =
	| 'device_limit'
	| 'invalid_key'
	| 'not_applied'
	| 'unverified'
	| 'free_tier'
	| 'no_key';

export interface PublicWarpAccount {
	id: string;
	publicKey: string;
	addressV4: string;
	accountType: string;
	warpPlus: boolean;
	licenseUnverified: boolean;
	hasToken: boolean;
	imported: boolean;
	tokenOrigin: WarpTokenOrigin;
	createdAtUnix: number;
}

export interface ProtonServer {
	name: string;
	country: string;
	city: string;
	load: number;
	endpoint: string;
	pingMs: number;
}

export interface PublicProtonAccount {
	source: 'free' | 'custom';
	publicKey: string;
	serverCount: number;
	certExpiresUnix: number;
	certRefreshUnix: number;
	serversAtUnix: number;
	hasSession: boolean;
	servers: ProtonServer[];
}

export interface AwgParams {
	signatureProfile: string;
	signatureHostPreset: string;
	signatureDomain: string;
	generatedDomain: string;
	jc: number;
	jmin: number;
	jmax: number;
	i1: string;
	i2: string;
	i3: string;
	i4: string;
	i5: string;
	timingJitter: boolean;
	contentPadding: string;
	randomTrailers: boolean;
	disableCookies: boolean;
}

export interface Filters {
	protocol: ProtocolKind;
	excludeColos: string[];
	allowedCountries: string[];
	maxRttMs: number;
	requireTelegram: boolean;
	maxCandidates: number;
	ports: number[];
	adaptive: boolean;
	searchSeconds: number;
}

export interface AutopilotProfile {
	id: string;
	name: string;
	enabled: boolean;
	targetMode: TargetMode;
	targetId: string;
	filters: Filters;
	provider: ProviderKind;
}

export interface FetchRoute {
	ifname: string;
	dns: string[];
}

export interface FreeVpnConfig {
	profileMode: ProfileMode;
	activeProfileId: string;
	scanInterface: string;
	warpApiRoute?: FetchRoute | null;
	autoRename: boolean;
	profiles: AutopilotProfile[];
	awg: AwgParams;
}

export interface SwapEvent {
	atUnix: number;
	profileId: string;
	profileName: string;
	targetMode: TargetMode;
	targetId: string;
	reason: string;
	oldEndpoint: string;
	newEndpoint: string;
	colo: string;
	loc: string;
	pingMs: number;
	ok: boolean;
}

export interface CheckSample {
	atUnix: number;
	ok: boolean;
	latencyMs: number;
	colo: string;
	loc: string;
	swapped: boolean;
	reason: string;
}

export interface ProfileStats {
	profileId: string;
	startedAtUnix: number;
	endpointSinceUnix: number;
	currentEndpoint: string;
	checksTotal: number;
	checksOk: number;
	checksFail: number;
	swapsOk: number;
	swapsFail: number;
	downtimeSecsTotal: number;
	minLatencyMs: number;
	maxLatencyMs: number;
	avgLatencyMs: number;
	colos: Record<string, number>;
	samples: CheckSample[];
}

export interface ScanHit {
	awg: AwgParams | null;
	endpoint: string;
	handshakeMs: number;
	pingMs: number;
	colo: string;
	loc: string;
	warp: string;
	tgOk: boolean;
}

export interface ScanStatus {
	runId: number;
	running: boolean;
	owner: string;
	startedAtUnix: number;
	finishedAtUnix: number;
	total: number;
	done: number;
	hits: ScanHit[];
	error: string;
	aborted: boolean;
	elapsedMs: number;
}

export interface JunkAttempt {
	attempt: number;
	awg: AwgParams;
	profile: string;
	domain: string;
	working: number;
	scanned: number;
	total: number;
	pct: number;
	avgPingMs: number;
	durationMs: number;
	incomplete: boolean;
	goodEnough: boolean;
}

export interface FindJunkStatus {
	runId: number;
	running: boolean;
	startedAtUnix: number;
	finishedAtUnix: number;
	i1Profile: string;
	hostPreset: string;
	domains: string;
	scanInterface: string;
	attempt: number;
	maxAttempts: number;
	thresholdPct: number;
	attempts: JunkAttempt[];
	best: JunkAttempt | null;
	applied: boolean;
	appliedAttempt: number;
	aborted: boolean;
	error: string;
}

export interface ScanStartRequest {
	filters: Filters;
	maxHits: number;
	maxCandidates: number;
	timeoutMs: number;
	endpoints: string[];
	ifname: string;
	overrideAwg?: AwgParams;
}

export interface FindJunkStartRequest {
	i1Profile: string;
	hostPreset: string;
	domains: string;
	maxAttempts: number;
	thresholdPct: number;
	perSubnet: number;
	ifname: string;
	autoApply: boolean;
}

export interface FindJunkApplyRequest {
	runId: number;
	attempt?: number;
	timingJitter?: boolean;
	contentPadding?: string;
	randomTrailers?: boolean;
	disableCookies?: boolean;
}

export interface FreevpnState {
	account: PublicWarpAccount | null;
	proton: PublicProtonAccount | null;
	ownedCount: number;
	pendingOpsCount: number;
	config: FreeVpnConfig;
	history: SwapEvent[];
	stats: Record<string, ProfileStats>;
	scanner: ScanStatus;
	findJunk: FindJunkStatus;
	scannerAvailable: boolean;
	fetchAvailable: boolean;
	ready: boolean;
}

export interface TunnelTarget {
	mode: TargetMode;
	id: string;
	name: string;
	iface: string;
	endpoint: string;
	addressV4: string;
	isWarp: boolean;
	isProton: boolean;
	running: boolean;
	protected: boolean;
	protectReason: string;
}

export interface ObfuscationSource {
	id: string;
	name: string;
	iface: string;
	mode: TargetMode;
	running: boolean;
	isWarp: boolean;
	awg: AwgParams;
}

export interface FreevpnTargets {
	targets: TunnelTarget[];
	obfuscationSources: ObfuscationSource[];
}

export interface ApplyTunnelRequest {
	action: 'create' | 'swap';
	provider: ProviderKind;
	endpoint: string;
	mode: TargetMode;
	colo?: string;
	targetId?: string;
	name?: string;
	addressV4?: string;
	protocol?: ProtocolKind;
	awg?: AwgParams;
	enableAutopilot?: boolean;
	filters?: Filters;
	reuseAccount?: boolean;
	ifname?: string;
	dns?: string[];
}

export interface ApplyResult {
	tunnelId: string;
	name: string;
	endpoint: string;
	profileId: string;
	accountReused: boolean;
	warnings: LicenseWarning[];
}

export interface ProtonRouteOptions {
	ifname?: string;
	dns?: string[];
}

export interface ExportConfRequest {
	endpoint: string;
	colo?: string;
	protocol?: ProtocolKind;
	mtu?: number;
	awg?: AwgParams;
	targetId?: string;
	mode?: TargetMode;
}

export interface ExportConfResult {
	filename: string;
	content: string;
}

export class FreevpnApiError extends Error {
	constructor(
		public code: string,
		message: string,
		public status: number,
	) {
		super(message);
		this.name = 'FreevpnApiError';
	}
}

async function fail(res: Response): Promise<never> {
	let code = 'unknown';
	let message = res.statusText;
	try {
		const body = await res.json();
		if (typeof body?.code === 'string') code = body.code;
		if (typeof body?.message === 'string') message = body.message;
	} catch {
		// Не-JSON ошибка — остаётся HTTP-статус и statusText.
	}
	throw new FreevpnApiError(code, message, res.status);
}

function invalidResponse(status = 200): FreevpnApiError {
	return new FreevpnApiError('invalid_response', m.m_freevpn_invalid_response(), status);
}

function invalidInput(): FreevpnApiError {
	return new FreevpnApiError('invalid_input', m.m_freevpn_err_invalid_input(), 400);
}

export async function getStatus(): Promise<FreevpnStatus> {
	const res = await fetch(URL_STATUS);
	if (!res.ok) return fail(res);
	let body: unknown;
	try {
		body = await res.json();
	} catch {
		throw invalidResponse(res.status);
	}
	const rec = typeof body === 'object' && body !== null ? (body as Record<string, unknown>) : null;
	if (rec === null || rec.module !== 'freevpn' || typeof rec.ready !== 'boolean') {
		throw invalidResponse(res.status);
	}
	return { module: rec.module, ready: rec.ready };
}

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function safeText(raw: unknown, max: number): string | undefined {
	if (typeof raw !== 'string') return undefined;
	const text = raw.trim();
	if (text.length === 0 || text.length > max) return undefined;
	if (/[\x00-\x1f\x7f]/.test(text)) return undefined;
	return text;
}

function optText(raw: unknown, max: number): string {
	return safeText(raw, max) ?? '';
}

function boundedText(raw: unknown, max: number): string {
	if (typeof raw !== 'string') return '';
	const text = raw
		.replace(/[\u0000-\u001f\u007f-\u009f]+/g, ' ')
		.replace(/\s+/g, ' ')
		.trim();
	return text.length > max ? text.slice(0, max) : text;
}

function safeBool(raw: unknown): boolean {
	return raw === true;
}

function safeInt(raw: unknown, min: number, max: number, fallback = 0): number {
	if (typeof raw !== 'number' || !Number.isFinite(raw)) return fallback;
	const n = Math.trunc(raw);
	if (n < min || n > max) return fallback;
	return n;
}

function safeUnix(raw: unknown): number {
	return safeInt(raw, 0, Number.MAX_SAFE_INTEGER);
}

function safeStringList(raw: unknown, maxItems: number, maxLen: number): string[] {
	if (!Array.isArray(raw)) return [];
	const out: string[] = [];
	for (const item of raw) {
		if (out.length >= maxItems) break;
		const value = safeText(item, maxLen);
		if (value !== undefined) out.push(value);
	}
	return out;
}

function safePorts(raw: unknown, maxItems: number): number[] {
	if (!Array.isArray(raw)) return [];
	const out: number[] = [];
	for (const item of raw) {
		if (out.length >= maxItems) break;
		if (typeof item === 'number' && Number.isInteger(item) && item >= 1 && item <= 65535) {
			out.push(item);
		}
	}
	return out;
}

function parseTokenOrigin(raw: unknown): WarpTokenOrigin {
	if (raw === 'official' || raw === 'relay' || raw === 'unknown') return raw;
	return 'unknown';
}

function parseWarpAccount(raw: unknown): PublicWarpAccount {
	if (!isRecord(raw)) throw invalidResponse();
	const publicKey = safeText(raw.publicKey, 128);
	if (publicKey === undefined) throw invalidResponse();
	return {
		id: safeText(raw.id, 128) ?? '',
		publicKey,
		addressV4: safeText(raw.addressV4, 64) ?? '',
		accountType: safeText(raw.accountType, 64) ?? '',
		warpPlus: raw.warpPlus === true,
		licenseUnverified: raw.licenseUnverified === true,
		hasToken: raw.hasToken === true,
		imported: raw.imported === true,
		tokenOrigin: parseTokenOrigin(raw.tokenOrigin),
		createdAtUnix: safeUnix(raw.createdAtUnix),
	};
}

function parseProtonServer(raw: unknown): ProtonServer | null {
	if (!isRecord(raw)) return null;
	const name = safeText(raw.name, 128);
	const endpoint = safeText(raw.endpoint, 256);
	if (name === undefined || endpoint === undefined) return null;
	return {
		name,
		country: optText(raw.country, 64),
		city: optText(raw.city, 64),
		load: safeInt(raw.load, 0, 100),
		endpoint,
		pingMs: safeInt(raw.pingMs, 0, 60000),
	};
}

function parseProtonServers(raw: unknown): ProtonServer[] {
	if (!Array.isArray(raw)) return [];
	const out: ProtonServer[] = [];
	for (const item of raw) {
		if (out.length >= 200) break;
		const server = parseProtonServer(item);
		if (server !== null) out.push(server);
	}
	return out;
}

function parseProtonAccount(raw: unknown): PublicProtonAccount {
	if (!isRecord(raw)) throw invalidResponse();
	const servers = parseProtonServers(raw.servers);
	return {
		source: raw.source === 'free' ? 'free' : 'custom',
		publicKey: safeText(raw.publicKey, 128) ?? '',
		serverCount: servers.length,
		certExpiresUnix: safeUnix(raw.certExpiresUnix),
		certRefreshUnix: safeUnix(raw.certRefreshUnix),
		serversAtUnix: safeUnix(raw.serversAtUnix),
		hasSession: raw.hasSession === true,
		servers,
	};
}

export const DEFAULT_AWG_PARAMS: AwgParams = {
	signatureProfile: 'quic_initial',
	signatureHostPreset: '',
	signatureDomain: '',
	generatedDomain: '',
	jc: 4,
	jmin: 40,
	jmax: 70,
	i1: '',
	i2: '',
	i3: '',
	i4: '',
	i5: '',
	timingJitter: false,
	contentPadding: '',
	randomTrailers: false,
	disableCookies: false,
};

export const DEFAULT_FILTERS: Filters = {
	protocol: 'awg',
	excludeColos: ['DME', 'LED'],
	allowedCountries: [],
	maxRttMs: 0,
	requireTelegram: false,
	maxCandidates: 0,
	ports: [],
	adaptive: false,
	searchSeconds: 0,
};

export function defaultFilters(): Filters {
	return { ...DEFAULT_FILTERS, excludeColos: [...DEFAULT_FILTERS.excludeColos], allowedCountries: [], ports: [] };
}

export function defaultAwgParams(): AwgParams {
	return { ...DEFAULT_AWG_PARAMS };
}

export function defaultConfig(): FreeVpnConfig {
	return {
		profileMode: 'single',
		activeProfileId: '',
		scanInterface: '',
		autoRename: true,
		profiles: [],
		awg: defaultAwgParams(),
	};
}

export function emptyScanStatus(): ScanStatus {
	return {
		runId: 0,
		running: false,
		owner: '',
		startedAtUnix: 0,
		finishedAtUnix: 0,
		total: 0,
		done: 0,
		hits: [],
		error: '',
		aborted: false,
		elapsedMs: 0,
	};
}

export function emptyFindJunkStatus(): FindJunkStatus {
	return {
		runId: 0,
		running: false,
		startedAtUnix: 0,
		finishedAtUnix: 0,
		i1Profile: '',
		hostPreset: '',
		domains: '',
		scanInterface: '',
		attempt: 0,
		maxAttempts: 0,
		thresholdPct: 0,
		attempts: [],
		best: null,
		applied: false,
		appliedAttempt: 0,
		aborted: false,
		error: '',
	};
}

function parseScanHit(raw: unknown): ScanHit | null {
	if (!isRecord(raw)) return null;
	const endpoint = safeText(raw.endpoint, 255);
	if (endpoint === undefined) return null;
	const awg = raw.awg === null || raw.awg === undefined ? null : parseAwgParams(raw.awg);
	return {
		awg,
		endpoint,
		handshakeMs: safeInt(raw.handshakeMs, 0, 1_000_000),
		pingMs: safeInt(raw.pingMs, 0, 60_000),
		colo: optText(raw.colo, 16),
		loc: optText(raw.loc, 16),
		warp: optText(raw.warp, 64),
		tgOk: safeBool(raw.tgOk),
	};
}

function parseScanStatus(raw: unknown): ScanStatus {
	if (raw === undefined || raw === null) return emptyScanStatus();
	if (!isRecord(raw)) throw invalidResponse();
	const hits: ScanHit[] = [];
	if (Array.isArray(raw.hits)) {
		for (const item of raw.hits) {
			if (hits.length >= 200) break;
			const hit = parseScanHit(item);
			if (hit !== null) hits.push(hit);
		}
	}
	return {
		runId: safeUnix(raw.runId),
		running: safeBool(raw.running),
		owner: optText(raw.owner, 32),
		startedAtUnix: safeUnix(raw.startedAtUnix),
		finishedAtUnix: safeUnix(raw.finishedAtUnix),
		total: safeInt(raw.total, 0, 1_000_000_000),
		done: safeInt(raw.done, 0, 1_000_000_000),
		hits,
		error: boundedText(raw.error, 1024),
		aborted: safeBool(raw.aborted),
		elapsedMs: safeInt(raw.elapsedMs, 0, 1_000_000_000),
	};
}

function parseJunkAttempt(raw: unknown): JunkAttempt | null {
	if (!isRecord(raw)) return null;
	return {
		attempt: safeInt(raw.attempt, 0, 1_000_000),
		awg: parseAwgParams(raw.awg),
		profile: optText(raw.profile, 64),
		domain: optText(raw.domain, 256),
		working: safeInt(raw.working, 0, 1_000_000),
		scanned: safeInt(raw.scanned, 0, 1_000_000),
		total: safeInt(raw.total, 0, 1_000_000),
		pct: safeInt(raw.pct, 0, 100),
		avgPingMs: safeInt(raw.avgPingMs, 0, 60_000),
		durationMs: safeInt(raw.durationMs, 0, 1_000_000_000),
		incomplete: safeBool(raw.incomplete),
		goodEnough: safeBool(raw.goodEnough),
	};
}

function parseFindJunkStatus(raw: unknown): FindJunkStatus {
	if (raw === undefined || raw === null) return emptyFindJunkStatus();
	if (!isRecord(raw)) throw invalidResponse();
	const attempts: JunkAttempt[] = [];
	if (Array.isArray(raw.attempts)) {
		for (const item of raw.attempts) {
			if (attempts.length >= 64) break;
			const attempt = parseJunkAttempt(item);
			if (attempt !== null) attempts.push(attempt);
		}
	}
	const best = isRecord(raw.best) ? parseJunkAttempt(raw.best) : null;
	return {
		runId: safeUnix(raw.runId),
		running: safeBool(raw.running),
		startedAtUnix: safeUnix(raw.startedAtUnix),
		finishedAtUnix: safeUnix(raw.finishedAtUnix),
		i1Profile: optText(raw.i1Profile, 32),
		hostPreset: optText(raw.hostPreset, 32),
		domains: optText(raw.domains, 4096),
		scanInterface: optText(raw.scanInterface, 32),
		attempt: safeInt(raw.attempt, 0, 1_000_000),
		maxAttempts: safeInt(raw.maxAttempts, 0, 1_000_000),
		thresholdPct: safeInt(raw.thresholdPct, 0, 100),
		attempts,
		best,
		applied: safeBool(raw.applied),
		appliedAttempt: safeInt(raw.appliedAttempt, 0, 1_000_000),
		aborted: safeBool(raw.aborted),
		error: boundedText(raw.error, 1024),
	};
}

function parseAwgParams(raw: unknown): AwgParams {
	const fallback = DEFAULT_AWG_PARAMS;
	if (raw === undefined || raw === null) return defaultAwgParams();
	if (!isRecord(raw)) throw invalidResponse();
	const str = (key: keyof AwgParams): string => {
		const v = raw[key];
		if (v === undefined || v === null) return fallback[key] as string;
		return optText(v, key === 'signatureProfile' || key === 'signatureHostPreset' ? 32 : 4096);
	};
	const num = (key: 'jc' | 'jmin' | 'jmax'): number => {
		const v = raw[key];
		if (v === undefined || v === null) return fallback[key];
		return safeInt(v, 0, 65535, fallback[key]);
	};
	const flag = (key: 'timingJitter' | 'randomTrailers' | 'disableCookies'): boolean => {
		const v = raw[key];
		if (v === undefined || v === null) return fallback[key];
		return safeBool(v);
	};
	return {
		signatureProfile: str('signatureProfile'),
		signatureHostPreset: str('signatureHostPreset'),
		signatureDomain: str('signatureDomain'),
		generatedDomain: str('generatedDomain'),
		jc: num('jc'),
		jmin: num('jmin'),
		jmax: num('jmax'),
		i1: str('i1'),
		i2: str('i2'),
		i3: str('i3'),
		i4: str('i4'),
		i5: str('i5'),
		timingJitter: flag('timingJitter'),
		contentPadding: str('contentPadding'),
		randomTrailers: flag('randomTrailers'),
		disableCookies: flag('disableCookies'),
	};
}

function parseFilters(raw: unknown): Filters {
	if (raw === undefined || raw === null) return defaultFilters();
	if (!isRecord(raw)) throw invalidResponse();
	return {
		protocol: raw.protocol === 'wg' ? 'wg' : 'awg',
		excludeColos: safeStringList(raw.excludeColos, 32, 16),
		allowedCountries: safeStringList(raw.allowedCountries, 64, 16),
		maxRttMs: safeInt(raw.maxRttMs, 0, 1_000_000),
		requireTelegram: safeBool(raw.requireTelegram),
		maxCandidates: safeInt(raw.maxCandidates, 0, 1_000_000),
		ports: safePorts(raw.ports, 32),
		adaptive: safeBool(raw.adaptive),
		searchSeconds: safeInt(raw.searchSeconds, 0, 65535),
	};
}

function parseProfile(raw: unknown): AutopilotProfile {
	if (!isRecord(raw)) throw invalidResponse();
	const targetMode: TargetMode = raw.targetMode === 'native' ? 'native' : raw.targetMode === 'kernel' ? 'kernel' : 'kernel';
	return {
		id: optText(raw.id, 64),
		name: optText(raw.name, 128),
		enabled: safeBool(raw.enabled),
		targetMode,
		targetId: optText(raw.targetId, 128),
		filters: parseFilters(raw.filters),
		provider: raw.provider === 'proton' ? 'proton' : 'warp',
	};
}

export function parseConfigPayload(raw: unknown): FreeVpnConfig {
	if (!isRecord(raw)) throw invalidResponse();
	const profilesRaw = raw.profiles;
	if (!Array.isArray(profilesRaw)) throw invalidResponse();
	const profiles: AutopilotProfile[] = [];
	for (const item of profilesRaw) {
		if (profiles.length >= 128) break;
		profiles.push(parseProfile(item));
	}
	let warpApiRoute: FetchRoute | null = null;
	if (raw.warpApiRoute !== undefined && raw.warpApiRoute !== null) {
		if (!isRecord(raw.warpApiRoute)) throw invalidResponse();
		let parsed: Record<string, unknown>;
		try {
			parsed = buildProtonRoutePayload({
				ifname: raw.warpApiRoute.ifname as string | undefined,
				dns: raw.warpApiRoute.dns as string[] | undefined,
			});
		} catch {
			throw invalidResponse();
		}
		if (typeof parsed.ifname !== 'string' || !Array.isArray(parsed.dns) || parsed.dns.length === 0) {
			throw invalidResponse();
		}
		warpApiRoute = { ifname: parsed.ifname, dns: parsed.dns as string[] };
	}
	return {
		profileMode: raw.profileMode === 'multi' ? 'multi' : 'single',
		activeProfileId: optText(raw.activeProfileId, 64),
		scanInterface: optText(raw.scanInterface, 64),
		...(warpApiRoute !== null ? { warpApiRoute } : {}),
		autoRename: typeof raw.autoRename === 'boolean' ? raw.autoRename : true,
		profiles,
		awg: parseAwgParams(raw.awg),
	};
}

function parseHistory(raw: unknown): SwapEvent[] {
	if (raw === undefined || raw === null) return [];
	if (!Array.isArray(raw)) throw invalidResponse();
	const out: SwapEvent[] = [];
	for (const item of raw) {
		if (out.length >= 50) break;
		if (!isRecord(item)) continue;
		out.push({
			atUnix: safeUnix(item.atUnix),
			profileId: optText(item.profileId, 64),
			profileName: optText(item.profileName, 128),
			targetMode: item.targetMode === 'native' ? 'native' : 'kernel',
			targetId: optText(item.targetId, 128),
			reason: optText(item.reason, 64),
			oldEndpoint: optText(item.oldEndpoint, 256),
			newEndpoint: optText(item.newEndpoint, 256),
			colo: optText(item.colo, 16),
			loc: optText(item.loc, 16),
			pingMs: safeInt(item.pingMs, 0, 60000),
			ok: safeBool(item.ok),
		});
	}
	return out;
}

function parseStats(raw: unknown): Record<string, ProfileStats> {
	const out: Record<string, ProfileStats> = {};
	if (raw === undefined || raw === null) return out;
	if (!isRecord(raw)) throw invalidResponse();
	for (const [key, value] of Object.entries(raw)) {
		if (Object.keys(out).length >= 64) break;
		if (!isRecord(value)) continue;
		const profileId = safeText(value.profileId, 64) ?? safeText(key, 64);
		if (profileId === undefined) continue;
		const colos: Record<string, number> = {};
		if (isRecord(value.colos)) {
			for (const [colo, count] of Object.entries(value.colos)) {
				if (Object.keys(colos).length >= 32) break;
				const name = safeText(colo, 16);
				const n = safeInt(count, 0, 1_000_000_000);
				if (name !== undefined) colos[name] = n;
			}
		}
		const samples: CheckSample[] = [];
		if (Array.isArray(value.samples)) {
			for (const item of value.samples.slice(-40)) {
				if (!isRecord(item)) continue;
				samples.push({
					atUnix: safeUnix(item.atUnix),
					ok: safeBool(item.ok),
					latencyMs: safeInt(item.latencyMs, 0, 60000),
					colo: optText(item.colo, 16),
					loc: optText(item.loc, 16),
					swapped: safeBool(item.swapped),
					reason: optText(item.reason, 64),
				});
			}
		}
		out[profileId] = {
			profileId,
			startedAtUnix: safeUnix(value.startedAtUnix),
			endpointSinceUnix: safeUnix(value.endpointSinceUnix),
			currentEndpoint: optText(value.currentEndpoint, 256),
			checksTotal: safeInt(value.checksTotal, 0, 1_000_000_000),
			checksOk: safeInt(value.checksOk, 0, 1_000_000_000),
			checksFail: safeInt(value.checksFail, 0, 1_000_000_000),
			swapsOk: safeInt(value.swapsOk, 0, 1_000_000_000),
			swapsFail: safeInt(value.swapsFail, 0, 1_000_000_000),
			downtimeSecsTotal: safeInt(value.downtimeSecsTotal, 0, 1_000_000_000),
			minLatencyMs: safeInt(value.minLatencyMs, 0, 60000),
			maxLatencyMs: safeInt(value.maxLatencyMs, 0, 60000),
			avgLatencyMs: safeInt(value.avgLatencyMs, 0, 60000),
			colos,
			samples,
		};
	}
	return out;
}

export async function getState(): Promise<FreevpnState> {
	const res = await fetch(URL_STATE);
	if (!res.ok) return fail(res);
	let body: unknown;
	try {
		body = await res.json();
	} catch {
		throw invalidResponse(res.status);
	}
	if (!isRecord(body) || typeof body.ready !== 'boolean') throw invalidResponse(res.status);
	return {
		account: body.account === null || body.account === undefined ? null : parseWarpAccount(body.account),
		proton: body.proton === null || body.proton === undefined ? null : parseProtonAccount(body.proton),
		ownedCount: Array.isArray(body.owned) ? body.owned.length : 0,
		pendingOpsCount: Array.isArray(body.pendingOps) ? body.pendingOps.length : 0,
		config:
			body.config === null || body.config === undefined ? defaultConfig() : parseConfigPayload(body.config),
		history: parseHistory(body.history),
		stats: parseStats(body.stats),
		scanner: parseScanStatus(body.scanner),
		findJunk: parseFindJunkStatus(body.findJunk),
		scannerAvailable: body.scannerAvailable === true,
		fetchAvailable: body.fetchAvailable === true,
		ready: body.ready,
	};
}

function parseTunnelTarget(raw: unknown): TunnelTarget {
	if (!isRecord(raw)) throw invalidResponse();
	const mode: TargetMode = raw.mode === 'native' ? 'native' : raw.mode === 'kernel' ? 'kernel' : 'kernel';
	const id = safeText(raw.id, 128);
	if (id === undefined) throw invalidResponse();
	return {
		mode,
		id,
		name: optText(raw.name, 128),
		iface: optText(raw.iface, 64),
		endpoint: optText(raw.endpoint, 256),
		addressV4: optText(raw.addressV4, 64),
		isWarp: safeBool(raw.isWarp),
		isProton: safeBool(raw.isProton),
		running: safeBool(raw.running),
		protected: safeBool(raw.protected),
		protectReason: optText(raw.protectReason, 256),
	};
}

function parseObfuscationSource(raw: unknown): ObfuscationSource | null {
	if (!isRecord(raw)) return null;
	const id = safeText(raw.id, 128);
	if (id === undefined) return null;
	return {
		id,
		name: optText(raw.name, 128),
		iface: optText(raw.iface, 64),
		mode: raw.mode === 'native' ? 'native' : 'kernel',
		running: safeBool(raw.running),
		isWarp: safeBool(raw.isWarp),
		awg: parseAwgParams(raw.awg),
	};
}

export async function getTargets(): Promise<FreevpnTargets> {
	const res = await fetch(URL_TARGETS);
	if (!res.ok) return fail(res);
	let body: unknown;
	try {
		body = await res.json();
	} catch {
		throw invalidResponse(res.status);
	}
	if (!isRecord(body) || !Array.isArray(body.targets)) throw invalidResponse();
	const targets: TunnelTarget[] = [];
	for (const item of body.targets) {
		if (targets.length >= 512) break;
		targets.push(parseTunnelTarget(item));
	}
	const obfuscationSources: ObfuscationSource[] = [];
	if (Array.isArray(body.obfuscationSources)) {
		for (const item of body.obfuscationSources) {
			if (obfuscationSources.length >= 512) break;
			const source = parseObfuscationSource(item);
			if (source !== null) obfuscationSources.push(source);
		}
	}
	return { targets, obfuscationSources };
}

async function postJson(path: string, payload: Record<string, unknown>): Promise<unknown> {
	const res = await fetch(`${URL_BASE}${path}`, {
		method: 'POST',
		headers: { 'Content-Type': 'application/json' },
		body: JSON.stringify(payload),
	});
	if (!res.ok) return fail(res);
	try {
		return await res.json();
	} catch {
		throw invalidResponse(res.status);
	}
}

export async function registerWarpAccount(req: {
	force?: boolean;
	relayUrl?: string;
	ifname?: string;
	dns?: string[];
} = {}): Promise<PublicWarpAccount> {
	const payload: Record<string, unknown> = {};
	if (req.force === true) payload.force = true;
	const relay = (req.relayUrl ?? '').trim();
	if (relay.length > 0) payload.relayUrl = relay;
	if (req.ifname !== undefined || req.dns !== undefined) {
		Object.assign(payload, buildProtonRoutePayload({ ifname: req.ifname, dns: req.dns }));
	}
	const body = await postJson('/account/register', payload);
	return parseWarpAccount(body);
}

export async function importWarpAccount(
	raw: string,
	route?: ProtonRouteOptions,
): Promise<PublicWarpAccount> {
	if (raw.trim().length === 0) throw invalidInput();
	const payload: Record<string, unknown> = { raw };
	if (route !== undefined) {
		Object.assign(payload, buildProtonRoutePayload(route));
	}
	const body = await postJson('/account/import', payload);
	return parseWarpAccount(body);
}

export async function setWarpLicense(
	license: string,
	route?: ProtonRouteOptions,
): Promise<PublicWarpAccount> {
	const payload: Record<string, unknown> = { license: license.trim() };
	if (route !== undefined) {
		Object.assign(payload, buildProtonRoutePayload(route));
	}
	const body = await postJson('/account/license', payload);
	return parseWarpAccount(body);
}

export async function setWarpAddress(address: string): Promise<PublicWarpAccount> {
	const body = await postJson('/account/address', { address: address.trim() });
	return parseWarpAccount(body);
}

export async function deleteWarpAccount(route?: ProtonRouteOptions): Promise<void> {
	const payload: Record<string, unknown> = {};
	if (route !== undefined) {
		Object.assign(payload, buildProtonRoutePayload(route));
	}
	await postJson('/account/delete', payload);
}

function isValidIpv4Literal(raw: string): boolean {
	const parts = raw.split('.');
	if (parts.length !== 4) return false;
	for (const part of parts) {
		if (!/^(?:0|[1-9]\d{0,2})$/.test(part)) return false;
		if (Number(part) > 255) return false;
	}
	return true;
}

function isValidIpv6Literal(raw: string): boolean {
	if (!raw.includes(':') || raw.length > 45 || /[^0-9a-fA-F:.]/.test(raw)) return false;
	const halves = raw.split('::');
	if (halves.length > 2) return false;
	const parseSide = (side: string, allowIpv4Tail: boolean): number | null => {
		if (side.length === 0) return 0;
		const groups = side.split(':');
		let count = 0;
		for (let i = 0; i < groups.length; i += 1) {
			const group = groups[i];
			if (allowIpv4Tail && i === groups.length - 1 && group.includes('.')) {
				if (!isValidIpv4Literal(group)) return null;
				count += 2;
				continue;
			}
			if (!/^[0-9a-fA-F]{1,4}$/.test(group)) return null;
			count += 1;
		}
		return count;
	};
	const left = parseSide(halves[0], halves.length === 1);
	if (left === null) return false;
	if (halves.length === 1) return left === 8;
	const right = parseSide(halves[1], true);
	if (right === null) return false;
	return left + right < 8;
}

function isUsableDnsIpv4(raw: string): boolean {
	if (!isValidIpv4Literal(raw)) return false;
	const parts = raw.split('.').map(Number);
	// PR #1483 awgm-fetch request отклоняет unspecified (0.0.0.0) и multicast (224.0.0.0/4).
	if (parts.every((n) => n === 0)) return false;
	if (parts[0] >= 224 && parts[0] <= 239) return false;
	return true;
}

function isUsableDnsIpv6(raw: string): boolean {
	if (!isValidIpv6Literal(raw)) return false;
	const lower = raw.toLowerCase();
	// Отклоняем multicast ff00::/8.
	if (lower.startsWith('ff') && (lower.length === 2 || /^[0-9a-f]{2}:/.test(lower.slice(2)))) {
		return false;
	}
	// Отклоняем unspecified :: (все группы нули, включая :: и ::0.0.0.0).
	const stripped = lower.replace(/:/g, '').replace(/\./g, '');
	if (/^0*$/.test(stripped)) return false;
	return true;
}

export function isValidIpLiteral(raw: string): boolean {
	const s = raw.trim();
	return isValidIpv4Literal(s) || isValidIpv6Literal(s);
}

export function isValidDnsIpLiteral(raw: string): boolean {
	const s = raw.trim();
	return isUsableDnsIpv4(s) || isUsableDnsIpv6(s);
}

function buildProtonRoutePayload(opts?: ProtonRouteOptions): Record<string, unknown> {
	if (opts === undefined) return {};
	if (!isRecord(opts)) throw invalidInput();
	const rawIfname = opts.ifname === undefined ? '' : validInterfaceField(opts.ifname);
	if (opts.dns !== undefined && !Array.isArray(opts.dns)) throw invalidInput();
	const dns: string[] = [];
	for (const item of opts.dns ?? []) {
		if (typeof item !== 'string') throw invalidInput();
		const ip = item.trim();
		if (ip.length === 0) continue;
		if (!isValidDnsIpLiteral(ip)) throw invalidInput();
		if (!dns.includes(ip)) dns.push(ip);
		if (dns.length > 8) throw invalidInput();
	}
	if (rawIfname.length === 0 && dns.length === 0) return {};
	if (rawIfname.length === 0 || dns.length === 0) throw invalidInput();
	return { ifname: rawIfname, dns };
}

export async function connectProton(opts?: ProtonRouteOptions): Promise<PublicProtonAccount> {
	const body = await postJson('/proton/connect', buildProtonRoutePayload(opts));
	return parseProtonAccount(body);
}

export async function importProton(raw: string): Promise<PublicProtonAccount> {
	if (raw.trim().length === 0) throw invalidInput();
	const body = await postJson('/proton/import', { raw });
	return parseProtonAccount(body);
}

export async function refreshProton(opts?: ProtonRouteOptions): Promise<PublicProtonAccount> {
	const body = await postJson('/proton/refresh', buildProtonRoutePayload(opts));
	return parseProtonAccount(body);
}

export async function deleteProton(): Promise<void> {
	await postJson('/proton/delete', {});
}

const LICENSE_WARNINGS: ReadonlySet<string> = new Set<LicenseWarning>([
	'device_limit',
	'invalid_key',
	'not_applied',
	'unverified',
	'free_tier',
	'no_key',
]);

function awgPayload(awg: AwgParams): Record<string, unknown> {
	return {
		signatureProfile: awg.signatureProfile,
		signatureHostPreset: awg.signatureHostPreset,
		signatureDomain: awg.signatureDomain,
		generatedDomain: awg.generatedDomain,
		jc: awg.jc,
		jmin: awg.jmin,
		jmax: awg.jmax,
		i1: awg.i1,
		i2: awg.i2,
		i3: awg.i3,
		i4: awg.i4,
		i5: awg.i5,
		timingJitter: awg.timingJitter,
		contentPadding: awg.contentPadding,
		randomTrailers: awg.randomTrailers,
		disableCookies: awg.disableCookies,
	};
}

function filtersPayload(filters: Filters): Record<string, unknown> {
	return {
		protocol: filters.protocol,
		excludeColos: [...filters.excludeColos],
		allowedCountries: [...filters.allowedCountries],
		maxRttMs: filters.maxRttMs,
		requireTelegram: filters.requireTelegram,
		maxCandidates: filters.maxCandidates,
		ports: [...filters.ports],
		adaptive: filters.adaptive,
		searchSeconds: filters.searchSeconds,
	};
}

function buildApplyPayload(req: ApplyTunnelRequest): Record<string, unknown> {
	if (!isRecord(req)) throw invalidInput();
	if (req.action !== 'create' && req.action !== 'swap') throw invalidInput();
	if (req.provider !== 'warp' && req.provider !== 'proton') throw invalidInput();
	if (req.mode !== 'kernel' && req.mode !== 'native') throw invalidInput();
	const endpoint = typeof req.endpoint === 'string' ? req.endpoint.trim() : '';
	if (endpoint.length === 0 || endpoint.length > 255 || /[\x00-\x20\x7f]/.test(endpoint)) {
		throw invalidInput();
	}
	const payload: Record<string, unknown> = {
		action: req.action,
		provider: req.provider,
		endpoint,
		mode: req.mode,
	};
	const targetId = (req.targetId ?? '').trim();
	if (req.action === 'swap' && targetId.length === 0) throw invalidInput();
	if (targetId.length > 128 || /[\x00-\x1f\x7f]/.test(targetId)) throw invalidInput();
	if (targetId.length > 0) payload.targetId = targetId;
	const name = (req.name ?? '').trim();
	if (name.length > 0) {
		if (name.length > 128 || /[\x00-\x1f\x7f]/.test(name)) throw invalidInput();
		payload.name = name;
	}
	if (req.provider === 'warp') {
		const colo = (req.colo ?? '').trim().toUpperCase();
		if (colo.length > 0) {
			if (!/^[A-Z0-9]{2,8}$/.test(colo)) throw invalidInput();
			payload.colo = colo;
		}
		const addressV4 = (req.addressV4 ?? '').trim();
		if (addressV4.length > 0) payload.addressV4 = addressV4;
	}
	if (req.protocol !== undefined) {
		if (req.protocol !== 'awg' && req.protocol !== 'wg') throw invalidInput();
		payload.protocol = req.protocol;
	}
	if (req.awg !== undefined) {
		if (!isRecord(req.awg)) throw invalidInput();
		payload.awg = awgPayload(req.awg);
	}
	if (req.enableAutopilot === true) payload.enableAutopilot = true;
	if (req.filters !== undefined) {
		if (!isRecord(req.filters)) throw invalidInput();
		payload.filters = filtersPayload(req.filters);
	}
	if (req.provider === 'warp' && req.reuseAccount === true) payload.reuseAccount = true;
	if (req.ifname !== undefined || req.dns !== undefined) {
		Object.assign(payload, buildProtonRoutePayload({ ifname: req.ifname, dns: req.dns }));
	}
	return payload;
}

function parseApplyResult(raw: unknown): ApplyResult {
	if (!isRecord(raw)) throw invalidResponse();
	const tunnelId = safeText(raw.tunnelId, 128);
	if (tunnelId === undefined) throw invalidResponse();
	const warnings: LicenseWarning[] = [];
	if (Array.isArray(raw.warnings)) {
		for (const item of raw.warnings) {
			if (typeof item === 'string' && LICENSE_WARNINGS.has(item)) {
				warnings.push(item as LicenseWarning);
			}
		}
	}
	return {
		tunnelId,
		name: optText(raw.name, 128),
		endpoint: optText(raw.endpoint, 256),
		profileId: optText(raw.profileId, 64),
		accountReused: safeBool(raw.accountReused),
		warnings,
	};
}

export async function applyTunnel(req: ApplyTunnelRequest): Promise<ApplyResult> {
	const body = await postJson('/apply', buildApplyPayload(req));
	return parseApplyResult(body);
}

export async function saveConfig(config: FreeVpnConfig): Promise<FreeVpnConfig> {
	if (!isRecord(config)) throw invalidInput();
	const profiles = Array.isArray(config.profiles)
		? config.profiles.map((p) => ({
				id: p.id,
				name: p.name,
				enabled: p.enabled === true,
				targetMode: p.targetMode,
				targetId: p.targetId,
				filters: filtersPayload(p.filters),
				provider: p.provider,
			}))
		: null;
	if (profiles === null) throw invalidInput();
	const payload: Record<string, unknown> = {
		profileMode: config.profileMode === 'multi' ? 'multi' : 'single',
		activeProfileId: config.activeProfileId ?? '',
		scanInterface: (config.scanInterface ?? '').trim(),
		autoRename: config.autoRename !== false,
		profiles,
		awg: awgPayload(config.awg),
	};
	if (config.warpApiRoute !== undefined && config.warpApiRoute !== null) {
		const routePayload = buildProtonRoutePayload(config.warpApiRoute);
		if (typeof routePayload.ifname !== 'string' || !Array.isArray(routePayload.dns)) {
			throw invalidInput();
		}
		payload.warpApiRoute = routePayload;
	}
	const body = await postJson('/config', payload);
	return parseConfigPayload(body);
}

async function expectFlag(path: string, body: Record<string, unknown>, flag: string): Promise<void> {
	const res = await postJson(path, body);
	if (!isRecord(res) || res[flag] !== true) throw invalidResponse();
}

export async function resetStats(profileId = ''): Promise<void> {
	const id = profileId.trim();
	await expectFlag('/stats/reset', id.length > 0 ? { profileId: id } : {}, 'reset');
}

export async function clearHistory(): Promise<void> {
	const res = await fetch(`${URL_BASE}/history/clear`, { method: 'POST' });
	if (!res.ok) return fail(res);
	let body: unknown;
	try {
		body = await res.json();
	} catch {
		throw invalidResponse(res.status);
	}
	if (!isRecord(body) || body.cleared !== true) throw invalidResponse(res.status);
}

function buildExportPayload(req: ExportConfRequest): Record<string, unknown> {
	if (!isRecord(req)) throw invalidInput();
	const endpoint = typeof req.endpoint === 'string' ? req.endpoint.trim() : '';
	if (endpoint.length === 0 || endpoint.length > 255 || /[\x00-\x20\x7f]/.test(endpoint)) {
		throw invalidInput();
	}
	const payload: Record<string, unknown> = { endpoint };
	const colo = (req.colo ?? '').trim().toUpperCase();
	if (colo.length > 0) {
		if (!/^[A-Z0-9]{2,8}$/.test(colo)) throw invalidInput();
		payload.colo = colo;
	}
	if (req.protocol !== undefined) {
		if (req.protocol !== 'awg' && req.protocol !== 'wg') throw invalidInput();
		payload.protocol = req.protocol;
	}
	if (req.mtu !== undefined) {
		if (!Number.isInteger(req.mtu) || req.mtu < 576 || req.mtu > 1500) throw invalidInput();
		payload.mtu = req.mtu;
	}
	if (req.awg !== undefined) {
		if (!isRecord(req.awg)) throw invalidInput();
		payload.awg = awgPayload(req.awg);
	}
	const targetId = (req.targetId ?? '').trim();
	if (targetId.length > 0) {
		if (targetId.length > 128 || /[\x00-\x1f\x7f]/.test(targetId)) throw invalidInput();
		payload.targetId = targetId;
		if (req.mode !== undefined) {
			if (req.mode !== 'kernel' && req.mode !== 'native') throw invalidInput();
			payload.mode = req.mode;
		}
	}
	return payload;
}

export async function exportWarpConf(req: ExportConfRequest): Promise<ExportConfResult> {
	const body = await postJson('/export', buildExportPayload(req));
	if (!isRecord(body) || typeof body.content !== 'string') throw invalidResponse();
	const filename = safeText(body.filename, 128) ?? 'warp.conf';
	return { filename, content: body.content };
}

function validUintField(raw: unknown, min: number, max: number): number {
	if (typeof raw !== 'number' || !Number.isInteger(raw) || raw < min || raw > max) {
		throw invalidInput();
	}
	return raw;
}

function validInterfaceField(raw: unknown): string {
	if (typeof raw !== 'string') throw invalidInput();
	const text = raw.trim();
	if (text.length > 15 || text === '.' || text === '..' || !/^[A-Za-z0-9._-]*$/.test(text)) {
		throw invalidInput();
	}
	return text;
}

function validatedFiltersPayload(raw: unknown): Record<string, unknown> {
	if (!isRecord(raw)) throw invalidInput();
	if (raw.protocol !== 'awg' && raw.protocol !== 'wg') throw invalidInput();
	const exclude = raw.excludeColos;
	const countries = raw.allowedCountries;
	const ports = raw.ports;
	if (!Array.isArray(exclude) || !exclude.every((v) => typeof v === 'string')) throw invalidInput();
	if (!Array.isArray(countries) || !countries.every((v) => typeof v === 'string')) throw invalidInput();
	if (!Array.isArray(ports) || !ports.every((v) => typeof v === 'number' && Number.isInteger(v) && v >= 1 && v <= 65535)) {
		throw invalidInput();
	}
	return {
		protocol: raw.protocol,
		excludeColos: [...exclude],
		allowedCountries: [...countries],
		maxRttMs: validUintField(raw.maxRttMs, 0, 1_000_000),
		requireTelegram: raw.requireTelegram === true,
		maxCandidates: validUintField(raw.maxCandidates, 0, 1_000_000),
		ports: [...ports],
		adaptive: raw.adaptive === true,
		searchSeconds: validUintField(raw.searchSeconds, 0, 65_535),
	};
}

function buildScanPayload(req: ScanStartRequest): Record<string, unknown> {
	if (!isRecord(req)) throw invalidInput();
	const maxHits = validUintField(req.maxHits, 0, 100);
	const maxCandidates = validUintField(req.maxCandidates, 0, 20_000);
	const timeoutMs = validUintField(req.timeoutMs, 0, 30_000);
	if (timeoutMs !== 0 && timeoutMs < 100) throw invalidInput();
	if (!Array.isArray(req.endpoints)) throw invalidInput();
	if (req.endpoints.length > 20_000) throw invalidInput();
	const endpoints: string[] = [];
	for (const item of req.endpoints) {
		if (typeof item !== 'string') throw invalidInput();
		const endpoint = item.trim();
		if (endpoint.length === 0 || endpoint.length > 255 || /[\x00-\x20\x7f]/.test(endpoint)) {
			throw invalidInput();
		}
		endpoints.push(endpoint);
	}
	const payload: Record<string, unknown> = {
		filters: validatedFiltersPayload(req.filters),
		maxHits,
		maxCandidates,
		timeoutMs,
		endpoints,
		ifname: validInterfaceField(req.ifname),
	};
	if (req.overrideAwg !== undefined) {
		if (!isRecord(req.overrideAwg)) throw invalidInput();
		payload.overrideAwg = awgPayload(req.overrideAwg);
	}
	return payload;
}

export async function startScan(req: ScanStartRequest): Promise<ScanStatus> {
	const body = await postJson('/scan/start', buildScanPayload(req));
	if (!isRecord(body)) throw invalidResponse();
	return parseScanStatus(body);
}

export async function stopScan(): Promise<void> {
	await expectFlag('/scan/stop', {}, 'stopped');
}

function buildFindJunkPayload(req: FindJunkStartRequest): Record<string, unknown> {
	if (!isRecord(req)) throw invalidInput();
	if (typeof req.i1Profile !== 'string' || typeof req.hostPreset !== 'string' || typeof req.domains !== 'string') {
		throw invalidInput();
	}
	const i1Profile = req.i1Profile.trim();
	const hostPreset = req.hostPreset.trim();
	const domains = req.domains.trim();
	if (i1Profile.length > 32 || hostPreset.length > 32 || domains.length > 4096) throw invalidInput();
	if (/[\x00-\x1f\x7f]/.test(i1Profile) || /[\x00-\x1f\x7f]/.test(hostPreset) || /[\x00-\x1f\x7f]/.test(domains)) {
		throw invalidInput();
	}
	const maxAttempts = validUintField(req.maxAttempts, 0, 30);
	const thresholdPct = validUintField(req.thresholdPct, 0, 100);
	const perSubnet = validUintField(req.perSubnet, 0, 5);
	return {
		i1Profile,
		hostPreset,
		domains,
		maxAttempts,
		thresholdPct,
		perSubnet,
		ifname: validInterfaceField(req.ifname),
		autoApply: req.autoApply === true,
	};
}

export async function startFindJunk(req: FindJunkStartRequest): Promise<FindJunkStatus> {
	const body = await postJson('/find-junk/start', buildFindJunkPayload(req));
	if (!isRecord(body)) throw invalidResponse();
	return parseFindJunkStatus(body);
}

export async function stopFindJunk(): Promise<void> {
	await expectFlag('/find-junk/stop', {}, 'stopped');
}

export async function applyFindJunk(req: FindJunkApplyRequest): Promise<AwgParams> {
	if (!isRecord(req)) throw invalidInput();
	const runId = validUintField(req.runId, 0, Number.MAX_SAFE_INTEGER);
	const payload: Record<string, unknown> = { runId };
	if (req.attempt !== undefined) payload.attempt = validUintField(req.attempt, 0, 1_000_000);
	if (req.timingJitter !== undefined) {
		if (typeof req.timingJitter !== 'boolean') throw invalidInput();
		payload.timingJitter = req.timingJitter;
	}
	if (req.contentPadding !== undefined) {
		if (typeof req.contentPadding !== 'string' || req.contentPadding.length > 32 || /[\x00-\x1f\x7f]/.test(req.contentPadding)) {
			throw invalidInput();
		}
		payload.contentPadding = req.contentPadding.trim();
	}
	if (req.randomTrailers !== undefined) {
		if (typeof req.randomTrailers !== 'boolean') throw invalidInput();
		payload.randomTrailers = req.randomTrailers;
	}
	if (req.disableCookies !== undefined) {
		if (typeof req.disableCookies !== 'boolean') throw invalidInput();
		payload.disableCookies = req.disableCookies;
	}
	const body = await postJson('/find-junk/apply', payload);
	if (!isRecord(body) || typeof body.signatureProfile !== 'string') throw invalidResponse();
	return parseAwgParams(body);
}
