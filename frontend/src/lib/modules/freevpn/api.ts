import { m } from '$lib/i18n';

// Запросы модуля freevpn к /api/m/freevpn/*: успех — голый JSON, ошибка — {code, message, details?}.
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
export type SignatureProfile = 'none' | 'custom';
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
	peerPublicKey: string;
	addressV4: string;
	addressV6: string;
	clientId: string;
	accountType: string;
	warpPlus: boolean;
	licenseUnverified: boolean;
	hasToken: boolean;
	imported: boolean;
	createdAtUnix: number;
	tokenOrigin: WarpTokenOrigin;
}

export interface TunnelAccountEntry {
	tunnelMode: TargetMode;
	tunnelId: string;
	account: PublicWarpAccount;
}

export interface AwgParams {
	signatureProfile: SignatureProfile;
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

export interface FetchRoute {
	ifname: string;
	dns: string[];
}

export interface FreeVpnConfig {
	autoRename: boolean;
	warpApiRoute?: FetchRoute;
	awg: AwgParams;
}

export interface FreeVpnConfigPatch {
	autoRename?: boolean;
	warpApiRoute?: FetchRoute | null;
	awg?: Partial<AwgParams>;
}

export interface PendingTunnelOp {
	kind: 'warp_create' | 'warp_swap';
	targetMode: TargetMode;
	targetId: string;
	oldEndpoint: string;
	targetEndpoint: string;
	targetPeerPublicKey: string;
	targetName: string;
	startedAtUnix: number;
	tunnelApplied: boolean;
}

export interface FreevpnState {
	account: PublicWarpAccount | null;
	tunnelAccounts: TunnelAccountEntry[];
	config: FreeVpnConfig;
	owned: string[];
	pendingOps: PendingTunnelOp[];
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
	owned: boolean;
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
	usedIpv4: string[];
}

export interface RouteOptions {
	ifname?: string;
	dns?: string[];
}

export interface RegisterWarpRequest extends RouteOptions {
	force?: boolean;
	relayUrl?: string;
}

export interface ApplyTunnelRequest extends RouteOptions {
	action: 'create' | 'swap';
	endpoint: string;
	mode: TargetMode;
	colo?: string;
	targetId?: string;
	name?: string;
	addressV4?: string;
	protocol?: ProtocolKind;
	awg?: AwgParams;
	reuseAccount?: boolean;
}

export interface ApplyResult {
	tunnelId: string;
	name: string;
	endpoint: string;
	accountReused: boolean;
	warnings: LicenseWarning[];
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
		public details?: unknown,
	) {
		super(message);
		this.name = 'FreevpnApiError';
	}
}

export function defaultAwgParams(): AwgParams {
	return {
		signatureProfile: 'none',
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
}

export function defaultConfig(): FreeVpnConfig {
	return {
		autoRename: true,
		awg: defaultAwgParams(),
	};
}

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function invalidResponse(status = 200): FreevpnApiError {
	return new FreevpnApiError('invalid_response', m.m_freevpn_err_invalid_response(), status);
}

function invalidInput(): FreevpnApiError {
	return new FreevpnApiError('invalid_input', m.m_freevpn_err_invalid_input(), 400);
}

async function fail(res: Response): Promise<never> {
	let code = 'unknown';
	let message = res.statusText;
	let details: unknown = undefined;
	try {
		const body: unknown = await res.json();
		if (isRecord(body)) {
			if (typeof body.code === 'string') code = body.code;
			if (typeof body.message === 'string') message = body.message;
			if ('details' in body) details = body.details;
		}
	} catch {
		// Не-JSON ответ — остаётся HTTP-статус и statusText.
	}
	throw new FreevpnApiError(code, message, res.status, details);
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

function safeBool(raw: unknown): boolean {
	return raw === true;
}

function safeInt(raw: unknown, min: number, max: number, fallback = min): number {
	if (typeof raw !== 'number' || !Number.isFinite(raw)) return fallback;
	const n = Math.trunc(raw);
	if (n < min || n > max) return fallback;
	return n;
}

function safeUnix(raw: unknown): number {
	if (typeof raw !== 'number' || !Number.isFinite(raw) || raw < 0) return 0;
	return Math.trunc(raw);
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
	if (parts.every((n) => n === 0)) return false;
	if (parts[0] >= 224 && parts[0] <= 239) return false;
	return true;
}

function isUsableDnsIpv6(raw: string): boolean {
	if (!isValidIpv6Literal(raw)) return false;
	const lower = raw.toLowerCase();
	if (lower.startsWith('ff') && (lower.length === 2 || /^[0-9a-f]{2}:/.test(lower.slice(2)))) {
		return false;
	}
	const stripped = lower.replace(/:/g, '').replace(/\./g, '');
	return !/^0*$/.test(stripped);
}

export function isValidDnsIpLiteral(raw: string): boolean {
	const s = raw.trim();
	return isUsableDnsIpv4(s) || isUsableDnsIpv6(s);
}

function validInterfaceField(raw: unknown): string {
	if (typeof raw !== 'string') throw invalidInput();
	const text = raw.trim();
	if (text.length > 15 || text === '.' || text === '..' || !/^[A-Za-z0-9._-]*$/.test(text)) {
		throw invalidInput();
	}
	return text;
}

function buildRoutePayload(opts?: RouteOptions): Record<string, unknown> {
	if (opts === undefined) return {};
	if (!isRecord(opts)) throw invalidInput();
	const ifname = opts.ifname === undefined ? '' : validInterfaceField(opts.ifname);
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
	if (ifname.length === 0 && dns.length === 0) return {};
	if (ifname.length === 0 || dns.length === 0) throw invalidInput();
	return { ifname, dns };
}

function parseTokenOrigin(raw: unknown): WarpTokenOrigin {
	if (raw === 'official' || raw === 'relay' || raw === 'unknown') return raw;
	return 'unknown';
}

function parseWarpAccount(raw: unknown): PublicWarpAccount {
	if (!isRecord(raw)) throw invalidResponse();
	return {
		id: optText(raw.id, 128),
		publicKey: optText(raw.publicKey, 128),
		peerPublicKey: optText(raw.peerPublicKey, 128),
		addressV4: optText(raw.addressV4, 64),
		addressV6: optText(raw.addressV6, 64),
		clientId: optText(raw.clientId, 128),
		accountType: optText(raw.accountType, 32),
		warpPlus: safeBool(raw.warpPlus),
		licenseUnverified: safeBool(raw.licenseUnverified),
		hasToken: safeBool(raw.hasToken),
		imported: safeBool(raw.imported),
		createdAtUnix: safeUnix(raw.createdAtUnix),
		tokenOrigin: parseTokenOrigin(raw.tokenOrigin),
	};
}

function parseSignatureProfile(raw: unknown): SignatureProfile {
	return raw === 'custom' ? 'custom' : 'none';
}

export function parseAwgParams(raw: unknown): AwgParams {
	if (!isRecord(raw)) return defaultAwgParams();
	const jc = safeInt(raw.jc, 0, 128, 4);
	const jmin = safeInt(raw.jmin, 0, 1280, 40);
	const jmax = Math.max(jmin, safeInt(raw.jmax, 0, 1280, 70));
	return {
		signatureProfile: parseSignatureProfile(raw.signatureProfile),
		jc,
		jmin,
		jmax,
		i1: optText(raw.i1, 4096),
		i2: optText(raw.i2, 4096),
		i3: optText(raw.i3, 4096),
		i4: optText(raw.i4, 4096),
		i5: optText(raw.i5, 4096),
		timingJitter: safeBool(raw.timingJitter),
		contentPadding: optText(raw.contentPadding, 32),
		randomTrailers: safeBool(raw.randomTrailers),
		disableCookies: safeBool(raw.disableCookies),
	};
}

function parseFetchRoute(raw: unknown): FetchRoute | undefined {
	if (raw === undefined || raw === null) return undefined;
	if (!isRecord(raw)) throw invalidResponse();
	if (typeof raw.ifname !== 'string' || !Array.isArray(raw.dns)) throw invalidResponse();
	let ifname: string;
	try {
		ifname = validInterfaceField(raw.ifname);
	} catch {
		throw invalidResponse();
	}
	if (ifname.length === 0) throw invalidResponse();
	const dns: string[] = [];
	for (const item of raw.dns) {
		if (typeof item !== 'string') throw invalidResponse();
		const ip = item.trim();
		if (ip.length === 0) continue;
		if (!isValidDnsIpLiteral(ip)) throw invalidResponse();
		if (!dns.includes(ip)) dns.push(ip);
		if (dns.length > 8) throw invalidResponse();
	}
	if (dns.length === 0) throw invalidResponse();
	return { ifname, dns };
}

export function parseConfigPayload(raw: unknown): FreeVpnConfig {
	if (!isRecord(raw)) throw invalidResponse();
	const warpApiRoute = parseFetchRoute(raw.warpApiRoute);
	return {
		autoRename: typeof raw.autoRename === 'boolean' ? raw.autoRename : true,
		...(warpApiRoute !== undefined ? { warpApiRoute } : {}),
		awg: parseAwgParams(raw.awg),
	};
}

function parseTunnelAccounts(raw: unknown): TunnelAccountEntry[] {
	if (!Array.isArray(raw)) return [];
	const out: TunnelAccountEntry[] = [];
	for (const item of raw) {
		if (out.length >= 256) break;
		if (!isRecord(item)) continue;
		const tunnelId = safeText(item.tunnelId, 128);
		if (tunnelId === undefined) continue;
		out.push({
			tunnelMode: item.tunnelMode === 'native' ? 'native' : 'kernel',
			tunnelId,
			account: parseWarpAccount(item.account),
		});
	}
	return out;
}

function parsePendingOps(raw: unknown): PendingTunnelOp[] {
	if (!Array.isArray(raw)) return [];
	const out: PendingTunnelOp[] = [];
	for (const item of raw) {
		if (out.length >= 64) break;
		if (!isRecord(item)) continue;
		const targetId = safeText(item.targetId, 128);
		if (targetId === undefined) continue;
		out.push({
			kind: item.kind === 'warp_swap' ? 'warp_swap' : 'warp_create',
			targetMode: item.targetMode === 'native' ? 'native' : 'kernel',
			targetId,
			oldEndpoint: optText(item.oldEndpoint, 256),
			targetEndpoint: optText(item.targetEndpoint, 256),
			targetPeerPublicKey: optText(item.targetPeerPublicKey, 128),
			targetName: optText(item.targetName, 128),
			startedAtUnix: safeUnix(item.startedAtUnix),
			tunnelApplied: safeBool(item.tunnelApplied),
		});
	}
	return out;
}

function parseTunnelTarget(raw: unknown): TunnelTarget {
	if (!isRecord(raw)) throw invalidResponse();
	const id = safeText(raw.id, 128);
	if (id === undefined) throw invalidResponse();
	return {
		mode: raw.mode === 'native' ? 'native' : 'kernel',
		id,
		name: optText(raw.name, 128),
		iface: optText(raw.iface, 64),
		endpoint: optText(raw.endpoint, 256),
		addressV4: optText(raw.addressV4, 64),
		isWarp: safeBool(raw.isWarp),
		owned: safeBool(raw.owned),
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

function awgPayload(awg: Partial<AwgParams>): Record<string, unknown> {
	const out: Record<string, unknown> = {};
	if (awg.signatureProfile !== undefined) out.signatureProfile = awg.signatureProfile;
	if (awg.jc !== undefined) out.jc = awg.jc;
	if (awg.jmin !== undefined) out.jmin = awg.jmin;
	if (awg.jmax !== undefined) out.jmax = awg.jmax;
	if (awg.i1 !== undefined) out.i1 = awg.i1;
	if (awg.i2 !== undefined) out.i2 = awg.i2;
	if (awg.i3 !== undefined) out.i3 = awg.i3;
	if (awg.i4 !== undefined) out.i4 = awg.i4;
	if (awg.i5 !== undefined) out.i5 = awg.i5;
	if (awg.timingJitter !== undefined) out.timingJitter = awg.timingJitter;
	if (awg.contentPadding !== undefined) out.contentPadding = awg.contentPadding;
	if (awg.randomTrailers !== undefined) out.randomTrailers = awg.randomTrailers;
	if (awg.disableCookies !== undefined) out.disableCookies = awg.disableCookies;
	return out;
}

async function postJson(path: string, payload: Record<string, unknown>): Promise<unknown> {
	const res = await fetch(`${URL_BASE}${path}`, {
		method: 'POST',
		headers: { 'Content-Type': 'application/json' },
		body: JSON.stringify(payload),
	});
	if (!res.ok) return fail(res);
	if (res.status === 204) return null;
	try {
		return await res.json();
	} catch {
		throw invalidResponse(res.status);
	}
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
	if (!isRecord(body) || body.module !== 'freevpn' || typeof body.ready !== 'boolean') {
		throw invalidResponse(res.status);
	}
	return { module: body.module, ready: body.ready };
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
	const owned: string[] = [];
	if (Array.isArray(body.owned)) {
		for (const item of body.owned) {
			if (owned.length >= 256) break;
			const id = safeText(item, 128);
			if (id !== undefined) owned.push(id);
		}
	}
	return {
		account: body.account === null || body.account === undefined ? null : parseWarpAccount(body.account),
		tunnelAccounts: parseTunnelAccounts(body.tunnelAccounts),
		config:
			body.config === null || body.config === undefined ? defaultConfig() : parseConfigPayload(body.config),
		owned,
		pendingOps: parsePendingOps(body.pendingOps),
		fetchAvailable: body.fetchAvailable !== false,
		ready: body.ready,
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
	if (!isRecord(body) || !Array.isArray(body.targets)) throw invalidResponse(res.status);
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
	const usedIpv4: string[] = [];
	if (Array.isArray(body.usedIpv4)) {
		for (const item of body.usedIpv4) {
			const ip = safeText(item, 64);
			if (ip !== undefined && !usedIpv4.includes(ip)) usedIpv4.push(ip);
		}
	} else {
		for (const t of targets) {
			if (t.addressV4 && !usedIpv4.includes(t.addressV4)) usedIpv4.push(t.addressV4);
		}
	}
	return { targets, obfuscationSources, usedIpv4 };
}

export async function registerWarpAccount(req: RegisterWarpRequest = {}): Promise<PublicWarpAccount> {
	const payload: Record<string, unknown> = {};
	if (req.force === true) payload.force = true;
	const relay = (req.relayUrl ?? '').trim();
	if (relay.length > 0) payload.relayUrl = relay;
	if (req.ifname !== undefined || req.dns !== undefined) {
		Object.assign(payload, buildRoutePayload({ ifname: req.ifname, dns: req.dns }));
	}
	const body = await postJson('/account/register', payload);
	return parseWarpAccount(body);
}

export async function importWarpAccount(raw: string, route?: RouteOptions): Promise<PublicWarpAccount> {
	if (raw.trim().length === 0) throw invalidInput();
	const payload: Record<string, unknown> = { raw };
	if (route !== undefined) {
		Object.assign(payload, buildRoutePayload(route));
	}
	const body = await postJson('/account/import', payload);
	return parseWarpAccount(body);
}

export async function setWarpLicense(license: string, route?: RouteOptions): Promise<PublicWarpAccount> {
	const payload: Record<string, unknown> = { license: license.trim() };
	if (route !== undefined) {
		Object.assign(payload, buildRoutePayload(route));
	}
	const body = await postJson('/account/license', payload);
	return parseWarpAccount(body);
}

export async function setWarpAddress(address: string): Promise<PublicWarpAccount> {
	const body = await postJson('/account/address', { address: address.trim() });
	return parseWarpAccount(body);
}

export async function deleteWarpAccount(route?: RouteOptions): Promise<void> {
	const payload: Record<string, unknown> = {};
	if (route !== undefined) {
		Object.assign(payload, buildRoutePayload(route));
	}
	await postJson('/account/delete', payload);
}

export async function saveConfig(patch: FreeVpnConfigPatch): Promise<FreeVpnConfig> {
	if (!isRecord(patch)) throw invalidInput();
	const payload: Record<string, unknown> = {};
	if (patch.autoRename !== undefined) {
		if (typeof patch.autoRename !== 'boolean') throw invalidInput();
		payload.autoRename = patch.autoRename;
	}
	if (patch.warpApiRoute !== undefined) {
		if (patch.warpApiRoute === null) {
			payload.warpApiRoute = null;
		} else {
			const route = buildRoutePayload(patch.warpApiRoute);
			if (typeof route.ifname !== 'string' || !Array.isArray(route.dns)) throw invalidInput();
			payload.warpApiRoute = route;
		}
	}
	if (patch.awg !== undefined) {
		if (!isRecord(patch.awg)) throw invalidInput();
		payload.awg = awgPayload(patch.awg);
	}
	const body = await postJson('/config', payload);
	return parseConfigPayload(body);
}

function parseLicenseWarning(raw: unknown): LicenseWarning | null {
	switch (raw) {
		case 'device_limit':
		case 'invalid_key':
		case 'not_applied':
		case 'unverified':
		case 'free_tier':
		case 'no_key':
			return raw;
		default:
			return null;
	}
}

function buildApplyPayload(req: ApplyTunnelRequest): Record<string, unknown> {
	if (!isRecord(req)) throw invalidInput();
	if (req.action !== 'create' && req.action !== 'swap') throw invalidInput();
	if (req.mode !== 'kernel' && req.mode !== 'native') throw invalidInput();
	const endpoint = typeof req.endpoint === 'string' ? req.endpoint.trim() : '';
	if (endpoint.length === 0 || endpoint.length > 255 || /[\x00-\x20\x7f]/.test(endpoint)) {
		throw invalidInput();
	}
	const payload: Record<string, unknown> = {
		action: req.action,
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
	const colo = (req.colo ?? '').trim().toUpperCase();
	if (colo.length > 0) {
		if (!/^[A-Z0-9]{2,8}$/.test(colo)) throw invalidInput();
		payload.colo = colo;
	}
	const addressV4 = (req.addressV4 ?? '').trim();
	if (addressV4.length > 0) payload.addressV4 = addressV4;
	if (req.protocol !== undefined) {
		if (req.protocol !== 'awg' && req.protocol !== 'wg') throw invalidInput();
		payload.protocol = req.protocol;
	}
	if (req.awg !== undefined) {
		if (!isRecord(req.awg)) throw invalidInput();
		payload.awg = awgPayload(req.awg);
	}
	if (req.reuseAccount === true) payload.reuseAccount = true;
	if (req.ifname !== undefined || req.dns !== undefined) {
		Object.assign(payload, buildRoutePayload({ ifname: req.ifname, dns: req.dns }));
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
			const warn = parseLicenseWarning(item);
			if (warn !== null) warnings.push(warn);
		}
	}
	return {
		tunnelId,
		name: optText(raw.name, 128),
		endpoint: optText(raw.endpoint, 256),
		accountReused: safeBool(raw.accountReused),
		warnings,
	};
}

export async function applyTunnel(req: ApplyTunnelRequest): Promise<ApplyResult> {
	const body = await postJson('/apply', buildApplyPayload(req));
	return parseApplyResult(body);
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
