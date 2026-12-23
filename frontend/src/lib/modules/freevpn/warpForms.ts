// Чистые проверки и преобразования форм freevpn: совпадают с валидацией
// awgm-mod-freevpn (warp.rs/proton.rs/scanner.rs), чтобы интерфейс не отправлял
// заведомо негодные запросы и не показывал сырой текст ошибок сервера.
import {
	defaultAwgParams,
	defaultFilters,
	isValidDnsIpLiteral,
	type ApplyTunnelRequest,
	type AwgParams,
	type ExportConfRequest,
	type FetchRoute,
	type Filters,
	type FreeVpnConfig,
	type ProfileMode,
	type ProtocolKind,
	type ProtonRouteOptions,
	type TargetMode,
	type TunnelTarget,
	type AutopilotProfile,
} from './api';

export const SIGNATURE_PROFILE_OPTIONS = [
	'quic_initial',
	'stun',
	'dns',
	'dtls',
	'sip',
	'none',
	'custom',
] as const;

export const SIGNATURE_HOST_PRESETS = ['default', 'ru_whitelist', 'cdn', 'custom'] as const;

export const AWG_LIMITS = {
	jc: { min: 0, max: 128 },
	jmin: { min: 0, max: 1280 },
	jmax: { min: 0, max: 1280 },
} as const;

export type WarpFormErrorCode =
	| 'endpoint_required'
	| 'endpoint_invalid'
	| 'name_invalid'
	| 'address_invalid'
	| 'colo_invalid'
	| 'target_required'
	| 'protocol_invalid'
	| 'mode_invalid'
	| 'awg_jc_invalid'
	| 'awg_jmin_invalid'
	| 'awg_jmax_invalid'
	| 'awg_content_padding_invalid'
	| 'awg_signature_invalid'
	| 'awg_field_invalid'
	| 'profile_name_invalid'
	| 'profile_target_required'
	| 'profile_filters_invalid'
	| 'proton_route_pair_required'
	| 'proton_ifname_invalid'
	| 'proton_dns_invalid';

export type FormBuild<T> = { ok: true; value: T } | { ok: false; code: WarpFormErrorCode };

const DOMAIN_LABEL_RE = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/i;

function validDomainItem(raw: string): string | null {
	const d = raw.trim().replace(/\.$/, '').toLowerCase();
	if (d.length < 3 || d.length > 253) return null;
	if (d.includes('://') || d.includes('/') || d.includes(':') || d.includes('@')) return null;
	if (/^\d+\.\d+\.\d+\.\d+$/.test(d)) return null;
	const labels = d.split('.');
	if (labels.length < 2) return null;
	for (const lbl of labels) {
		if (!DOMAIN_LABEL_RE.test(lbl)) return null;
	}
	const tld = labels[labels.length - 1];
	if (tld.length < 2 || !/[a-z]/i.test(tld)) return null;
	return d;
}

export function normalizeDomainListInput(raw: string): string | null {
	const tokens = raw
		.split(/[\s,;]+/)
		.map((s) => s.trim())
		.filter(Boolean);
	if (tokens.length === 0) return '';
	if (tokens.length > 64) return null;
	const out: string[] = [];
	for (const token of tokens) {
		const d = validDomainItem(token);
		if (d === null) return null;
		if (!out.includes(d)) out.push(d);
	}
	return out.join(', ');
}

export function normalizeContentPaddingInput(raw: string): string | null {
	const s = raw.trim();
	if (s.length === 0) return '';
	const parseU16 = (v: string): number | null => {
		const t = v.trim();
		if (!/^\d{1,5}$/.test(t)) return null;
		const n = Number(t);
		return n <= 65535 ? n : null;
	};
	const parts = s.split('-');
	if (parts.length === 1) {
		const n = parseU16(parts[0]);
		return n === null ? null : String(n);
	}
	if (parts.length !== 2) return null;
	const lo = parseU16(parts[0]);
	const hi = parseU16(parts[1]);
	if (lo === null || hi === null || lo > hi) return null;
	return `${lo}-${hi}`;
}

export function isValidEndpoint(raw: string): boolean {
	const s = raw.trim();
	if (s.length === 0 || s.length > 255 || /[\x00-\x20\x7f]/.test(s)) return false;
	let host: string;
	let port: string;
	if (s.startsWith('[')) {
		const match = /^\[([^\]]+)\]:(\d{1,5})$/.exec(s);
		if (match === null) return false;
		host = match[1];
		port = match[2];
		if (!host.includes(':') || !/^[0-9a-fA-F:.]+$/.test(host)) return false;
	} else {
		const idx = s.lastIndexOf(':');
		if (idx <= 0) return false;
		host = s.slice(0, idx);
		port = s.slice(idx + 1);
		if (host.includes(':')) return false;
		const parts = host.split('.');
		if (parts.length !== 4) return false;
		for (const part of parts) {
			if (!/^\d{1,3}$/.test(part)) return false;
			const n = Number(part);
			if (n < 0 || n > 255) return false;
		}
	}
	if (!/^\d{1,5}$/.test(port)) return false;
	const n = Number(port);
	return n >= 1 && n <= 65535;
}

export function normalizeTunnelIpv4Input(raw: string): string | null {
	const s = raw.trim();
	if (s.length === 0) return null;
	const [hostPart, bitsPart, extra] = s.split('/');
	if (extra !== undefined) return null;
	const octets = hostPart.split('.');
	if (octets.length !== 4) return null;
	const nums: number[] = [];
	for (const part of octets) {
		if (!/^\d{1,3}$/.test(part)) return null;
		const n = Number(part);
		if (!Number.isInteger(n) || n < 0 || n > 255) return null;
		nums.push(n);
	}
	const [o0, o1] = nums;
	if (o0 === 0 || o0 === 127 || o0 >= 224 || (o0 === 169 && o1 === 254)) return null;
	if (o0 === 255 && o1 === 255 && nums[2] === 255 && nums[3] === 255) return null;
	let bits = 32;
	if (bitsPart !== undefined) {
		if (!/^\d{1,2}$/.test(bitsPart)) return null;
		bits = Number(bitsPart);
		if (bits < 1 || bits > 32) return null;
	}
	const host = nums.join('.');
	return bits === 32 ? host : `${host}/${bits}`;
}

export function normalizeColoInput(raw: string): string | null {
	const s = raw.trim().toUpperCase();
	if (s.length === 0) return '';
	return /^[A-Z0-9]{2,8}$/.test(s) ? s : null;
}

export function formatCodeList(values: readonly string[]): string {
	return values.join(', ');
}

export function parseCodeListInput(raw: string): string[] | null {
	const out: string[] = [];
	for (const token of raw.split(/[\s,;]+/)) {
		const s = token.trim().toUpperCase();
		if (s.length === 0) continue;
		if (!/^[A-Z0-9]{1,16}$/.test(s)) return null;
		if (!out.includes(s)) out.push(s);
		if (out.length > 64) return null;
	}
	return out;
}

export function formatPortList(values: readonly number[]): string {
	return values.join(', ');
}

export function parsePortListInput(raw: string): number[] | null {
	const out: number[] = [];
	for (const token of raw.split(/[\s,;]+/)) {
		const s = token.trim();
		if (s.length === 0) continue;
		if (!/^\d{1,5}$/.test(s)) return null;
		const n = Number(s);
		if (n < 1 || n > 65535) return null;
		if (!out.includes(n)) out.push(n);
		if (out.length > 32) return null;
	}
	return out;
}

export interface AwgDraft {
	signatureProfile: string;
	signatureHostPreset: string;
	signatureDomain: string;
	jc: string;
	jmin: string;
	jmax: string;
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

export function awgDraftFromParams(awg: AwgParams): AwgDraft {
	return {
		signatureProfile: awg.signatureProfile || 'none',
		signatureHostPreset: awg.signatureHostPreset || 'default',
		signatureDomain: awg.signatureDomain,
		jc: String(awg.jc),
		jmin: String(awg.jmin),
		jmax: String(awg.jmax),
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

export function defaultAwgDraft(): AwgDraft {
	return awgDraftFromParams(defaultAwgParams());
}

function parseBoundedInt(raw: string, min: number, max: number): number | null {
	const s = raw.trim();
	if (!/^\d{1,5}$/.test(s)) return null;
	const n = Number(s);
	if (!Number.isInteger(n) || n < min || n > max) return null;
	return n;
}

export function buildAwgParams(draft: AwgDraft, base: AwgParams): FormBuild<AwgParams> {
	const signatureProfile = draft.signatureProfile.trim().toLowerCase();
	if (!(SIGNATURE_PROFILE_OPTIONS as readonly string[]).includes(signatureProfile)) {
		return { ok: false, code: 'awg_signature_invalid' };
	}
	const jc = parseBoundedInt(draft.jc, AWG_LIMITS.jc.min, AWG_LIMITS.jc.max);
	if (jc === null) return { ok: false, code: 'awg_jc_invalid' };
	const jmin = parseBoundedInt(draft.jmin, AWG_LIMITS.jmin.min, AWG_LIMITS.jmin.max);
	if (jmin === null) return { ok: false, code: 'awg_jmin_invalid' };
	const jmax = parseBoundedInt(draft.jmax, AWG_LIMITS.jmax.min, AWG_LIMITS.jmax.max);
	if (jmax === null) return { ok: false, code: 'awg_jmax_invalid' };
	if (jmax < jmin) return { ok: false, code: 'awg_jmax_invalid' };
	const contentPadding = normalizeContentPaddingInput(draft.contentPadding);
	if (contentPadding === null) return { ok: false, code: 'awg_content_padding_invalid' };

	let signatureHostPreset = '';
	let signatureDomain = '';
	let generatedDomain = '';
	const rawPackets = [draft.i1, draft.i2, draft.i3, draft.i4, draft.i5];
	for (const rawPacket of rawPackets) {
		if (/[\x00-\x1f\x7f]/.test(rawPacket)) {
			return { ok: false, code: 'awg_field_invalid' };
		}
	}
	const packets = rawPackets.map((v) => v.trim());
	for (const packet of packets) {
		if (packet.length > 4096) {
			return { ok: false, code: 'awg_field_invalid' };
		}
	}
	if (signatureProfile === 'none') {
		packets.fill('');
	} else if (signatureProfile === 'custom') {
		if (packets[0].length === 0) return { ok: false, code: 'awg_signature_invalid' };
	} else {
		const preset = draft.signatureHostPreset.trim().toLowerCase() || 'default';
		if (!(SIGNATURE_HOST_PRESETS as readonly string[]).includes(preset)) {
			return { ok: false, code: 'awg_signature_invalid' };
		}
		if (preset === 'custom') {
			const domain = normalizeDomainListInput(draft.signatureDomain);
			if (domain === null || domain.length === 0) {
				return { ok: false, code: 'awg_signature_invalid' };
			}
			signatureHostPreset = 'custom';
			signatureDomain = domain;
		} else if (preset !== 'default') {
			signatureHostPreset = preset;
		}
		packets.fill('');
		generatedDomain =
			base.signatureProfile === signatureProfile &&
			(base.signatureHostPreset || 'default') === preset &&
			base.signatureDomain === signatureDomain
				? base.generatedDomain
				: '';
	}
	return {
		ok: true,
		value: {
			signatureProfile,
			signatureHostPreset,
			signatureDomain,
			generatedDomain,
			jc,
			jmin,
			jmax,
			i1: packets[0],
			i2: packets[1],
			i3: packets[2],
			i4: packets[3],
			i5: packets[4],
			timingJitter: draft.timingJitter === true,
			contentPadding,
			randomTrailers: draft.randomTrailers === true,
			disableCookies: draft.disableCookies === true,
		},
	};
}

export interface FiltersDraft {
	protocol: ProtocolKind;
	excludeColos: string;
	allowedCountries: string;
	maxRttMs: string;
	requireTelegram: boolean;
	maxCandidates: string;
	ports: string;
	adaptive: boolean;
	searchSeconds: string;
}

export function filtersDraftFromFilters(filters: Filters): FiltersDraft {
	return {
		protocol: filters.protocol,
		excludeColos: formatCodeList(filters.excludeColos),
		allowedCountries: formatCodeList(filters.allowedCountries),
		maxRttMs: filters.maxRttMs > 0 ? String(filters.maxRttMs) : '',
		requireTelegram: filters.requireTelegram,
		maxCandidates: filters.maxCandidates > 0 ? String(filters.maxCandidates) : '',
		ports: formatPortList(filters.ports),
		adaptive: filters.adaptive,
		searchSeconds: filters.searchSeconds > 0 ? String(filters.searchSeconds) : '',
	};
}

export function defaultFiltersDraft(): FiltersDraft {
	return filtersDraftFromFilters(defaultFilters());
}

function parseOptionalUint(raw: string, max: number): number | null {
	const s = raw.trim();
	if (s.length === 0) return 0;
	if (!/^\d{1,9}$/.test(s)) return null;
	const n = Number(s);
	if (!Number.isInteger(n) || n < 0 || n > max) return null;
	return n;
}

export function buildFilters(draft: FiltersDraft): FormBuild<Filters> {
	if (draft.protocol !== 'awg' && draft.protocol !== 'wg') {
		return { ok: false, code: 'protocol_invalid' };
	}
	const excludeColos = parseCodeListInput(draft.excludeColos);
	if (excludeColos === null) return { ok: false, code: 'profile_filters_invalid' };
	const allowedCountries = parseCodeListInput(draft.allowedCountries);
	if (allowedCountries === null) return { ok: false, code: 'profile_filters_invalid' };
	const ports = parsePortListInput(draft.ports);
	if (ports === null) return { ok: false, code: 'profile_filters_invalid' };
	const maxRttMs = parseOptionalUint(draft.maxRttMs, 1_000_000);
	if (maxRttMs === null) return { ok: false, code: 'profile_filters_invalid' };
	const maxCandidates = parseOptionalUint(draft.maxCandidates, 1_000_000);
	if (maxCandidates === null) return { ok: false, code: 'profile_filters_invalid' };
	const adaptive = draft.protocol === 'awg' && draft.adaptive === true;
	const searchSeconds = adaptive ? parseOptionalUint(draft.searchSeconds, 65535) : 0;
	if (searchSeconds === null) return { ok: false, code: 'profile_filters_invalid' };
	return {
		ok: true,
		value: {
			protocol: draft.protocol,
			excludeColos,
			allowedCountries,
			maxRttMs,
			requireTelegram: draft.requireTelegram === true,
			maxCandidates,
			ports,
			adaptive,
			searchSeconds,
		},
	};
}

export interface ProfileDraft {
	id: string;
	name: string;
	targetKey: string;
	enabled: boolean;
	filters: FiltersDraft;
}

export function targetKey(target: Pick<TunnelTarget, 'mode' | 'id'>): string {
	return `${target.mode}:${target.id}`;
}

export function findTargetByKey(targets: readonly TunnelTarget[], key: string): TunnelTarget | null {
	return targets.find((t) => targetKey(t) === key) ?? null;
}

export function profileTargetSelectable(target: TunnelTarget): boolean {
	return !target.protected && (target.isWarp || target.isProton);
}

export function profileDraftFromProfile(
	profile: AutopilotProfile,
	targets: readonly TunnelTarget[],
): ProfileDraft {
	const found = targets.find((t) => t.mode === profile.targetMode && t.id === profile.targetId);
	return {
		id: profile.id,
		name: profile.name,
		targetKey: found ? targetKey(found) : profile.targetId ? `${profile.targetMode}:${profile.targetId}` : '',
		enabled: profile.enabled,
		filters: filtersDraftFromFilters(profile.filters),
	};
}

export function emptyProfileDraft(targets: readonly TunnelTarget[]): ProfileDraft {
	const first = targets.find(profileTargetSelectable);
	return {
		id: '',
		name: '',
		targetKey: first ? targetKey(first) : '',
		enabled: false,
		filters: defaultFiltersDraft(),
	};
}

export function buildAutopilotProfile(
	draft: ProfileDraft,
	targets: readonly TunnelTarget[],
): FormBuild<AutopilotProfile> {
	const name = draft.name.trim();
	if (name.length > 128 || /[\x00-\x1f\x7f]/.test(name)) {
		return { ok: false, code: 'profile_name_invalid' };
	}
	const target = findTargetByKey(targets, draft.targetKey);
	if (target === null || !profileTargetSelectable(target)) {
		return { ok: false, code: 'profile_target_required' };
	}
	const built = buildFilters(draft.filters);
	if (!built.ok) return built;
	const id = draft.id.trim();
	if (id.length > 64 || /[\x00-\x1f\x7f]/.test(id)) {
		return { ok: false, code: 'profile_name_invalid' };
	}
	return {
		ok: true,
		value: {
			id,
			name,
			enabled: draft.enabled === true,
			targetMode: target.mode,
			targetId: target.id,
			filters: built.value,
			provider: target.isProton ? 'proton' : 'warp',
		},
	};
}

export function cloneConfig(config: FreeVpnConfig): FreeVpnConfig {
	return {
		profileMode: config.profileMode,
		activeProfileId: config.activeProfileId,
		scanInterface: config.scanInterface,
		...(config.warpApiRoute
			? { warpApiRoute: { ifname: config.warpApiRoute.ifname, dns: [...config.warpApiRoute.dns] } }
			: {}),
		autoRename: config.autoRename,
		profiles: config.profiles.map((p) => ({
			id: p.id,
			name: p.name,
			enabled: p.enabled,
			targetMode: p.targetMode,
			targetId: p.targetId,
			filters: {
				...p.filters,
				excludeColos: [...p.filters.excludeColos],
				allowedCountries: [...p.filters.allowedCountries],
				ports: [...p.filters.ports],
			},
			provider: p.provider,
		})),
		awg: { ...config.awg },
	};
}

export function withWarpApiRoute(config: FreeVpnConfig, route: FetchRoute | null): FreeVpnConfig {
	const next = cloneConfig(config);
	next.warpApiRoute = route ? { ifname: route.ifname, dns: [...route.dns] } : null;
	return next;
}

export function withAwg(config: FreeVpnConfig, awg: AwgParams): FreeVpnConfig {
	const next = cloneConfig(config);
	next.awg = { ...awg };
	return next;
}

export function withProfileMode(config: FreeVpnConfig, mode: ProfileMode): FreeVpnConfig {
	const next = cloneConfig(config);
	next.profileMode = mode;
	if (mode !== 'single') return next;
	const active =
		next.profiles.find((p) => p.id === next.activeProfileId && p.enabled) ??
		next.profiles.find((p) => p.enabled);
	for (const p of next.profiles) p.enabled = active !== undefined && p.id === active.id;
	next.activeProfileId = active ? active.id : '';
	return next;
}

export function withAutoRename(config: FreeVpnConfig, autoRename: boolean): FreeVpnConfig {
	const next = cloneConfig(config);
	next.autoRename = autoRename === true;
	return next;
}

export function withProfileEnabled(
	config: FreeVpnConfig,
	profileId: string,
	enabled: boolean,
): FreeVpnConfig {
	const next = cloneConfig(config);
	let found = false;
	for (const p of next.profiles) {
		if (p.id === profileId) {
			found = true;
			p.enabled = enabled === true;
		} else if (next.profileMode === 'single' && enabled === true) {
			p.enabled = false;
		}
	}
	if (found && next.profileMode === 'single') {
		next.activeProfileId = enabled ? profileId : next.activeProfileId === profileId ? '' : next.activeProfileId;
	}
	return next;
}

export function withProfileUpsert(
	config: FreeVpnConfig,
	index: number | null,
	profile: AutopilotProfile,
): FreeVpnConfig {
	const next = cloneConfig(config);
	const copy: AutopilotProfile = {
		...profile,
		filters: {
			...profile.filters,
			excludeColos: [...profile.filters.excludeColos],
			allowedCountries: [...profile.filters.allowedCountries],
			ports: [...profile.filters.ports],
		},
	};
	if (index !== null && index >= 0 && index < next.profiles.length) {
		next.profiles[index] = copy;
	} else {
		next.profiles.push(copy);
	}
	if (next.profileMode === 'single') {
		if (copy.enabled) {
			for (const p of next.profiles) p.enabled = p === copy;
			next.activeProfileId = copy.id;
		} else if (next.activeProfileId === copy.id) {
			next.activeProfileId = '';
		}
	}
	return next;
}

export function withProfileRemoved(config: FreeVpnConfig, profileId: string): FreeVpnConfig {
	const next = cloneConfig(config);
	next.profiles = next.profiles.filter((p) => p.id !== profileId);
	if (next.activeProfileId === profileId) next.activeProfileId = '';
	return next;
}

export interface ApplyDraftInput {
	endpoint: string;
	colo: string;
	name: string;
	addressV4: string;
	mode: TargetMode;
	protocol: ProtocolKind;
	enableAutopilot: boolean;
	reuseAccount: boolean;
	awg?: AwgParams;
	filters?: Filters;
	route?: ProtonRouteOptions;
}

export function buildWarpCreateRequest(input: ApplyDraftInput): FormBuild<ApplyTunnelRequest> {
	if (input.mode !== 'kernel' && input.mode !== 'native') return { ok: false, code: 'mode_invalid' };
	if (input.protocol !== 'awg' && input.protocol !== 'wg') return { ok: false, code: 'protocol_invalid' };
	if (input.mode === 'native' && input.protocol === 'wg') return { ok: false, code: 'protocol_invalid' };
	const endpoint = input.endpoint.trim();
	if (endpoint.length === 0) return { ok: false, code: 'endpoint_required' };
	if (!isValidEndpoint(endpoint)) return { ok: false, code: 'endpoint_invalid' };
	const colo = normalizeColoInput(input.colo);
	if (colo === null) return { ok: false, code: 'colo_invalid' };
	const name = input.name.trim();
	if (name.length > 128 || /[\x00-\x1f\x7f]/.test(name)) return { ok: false, code: 'name_invalid' };
	let addressV4 = '';
	if (input.addressV4.trim().length > 0) {
		const normalized = normalizeTunnelIpv4Input(input.addressV4);
		if (normalized === null) return { ok: false, code: 'address_invalid' };
		addressV4 = normalized;
	}
	const req: ApplyTunnelRequest = {
		action: 'create',
		provider: 'warp',
		endpoint,
		mode: input.mode,
		protocol: input.protocol,
	};
	if (colo.length > 0) req.colo = colo;
	if (name.length > 0) req.name = name;
	if (addressV4.length > 0) req.addressV4 = addressV4;
	if (input.protocol === 'awg' && input.awg !== undefined) req.awg = input.awg;
	if (input.enableAutopilot === true) {
		req.enableAutopilot = true;
		if (input.filters !== undefined) req.filters = input.filters;
	}
	if (input.reuseAccount === true) req.reuseAccount = true;
	if (input.route?.ifname && input.route.dns && input.route.dns.length > 0) {
		req.ifname = input.route.ifname;
		req.dns = [...input.route.dns];
	}
	return { ok: true, value: req };
}

export interface SwapDraftInput {
	target: TunnelTarget | null;
	endpoint: string;
	colo: string;
	protocol: ProtocolKind;
	enableAutopilot: boolean;
	awg?: AwgParams;
	filters?: Filters;
}

export function buildWarpSwapRequest(input: SwapDraftInput): FormBuild<ApplyTunnelRequest> {
	if (input.target === null || input.target.id.length === 0) return { ok: false, code: 'target_required' };
	if (input.target.protected || !input.target.isWarp) return { ok: false, code: 'target_required' };
	if (input.protocol !== 'awg' && input.protocol !== 'wg') return { ok: false, code: 'protocol_invalid' };
	if (input.target.mode === 'native' && input.protocol === 'wg') return { ok: false, code: 'protocol_invalid' };
	const endpoint = input.endpoint.trim();
	if (endpoint.length === 0) return { ok: false, code: 'endpoint_required' };
	if (!isValidEndpoint(endpoint)) return { ok: false, code: 'endpoint_invalid' };
	const colo = normalizeColoInput(input.colo);
	if (colo === null) return { ok: false, code: 'colo_invalid' };
	const req: ApplyTunnelRequest = {
		action: 'swap',
		provider: 'warp',
		endpoint,
		mode: input.target.mode,
		targetId: input.target.id,
		protocol: input.protocol,
	};
	if (colo.length > 0) req.colo = colo;
	if (input.protocol === 'awg' && input.awg !== undefined) req.awg = input.awg;
	if (input.enableAutopilot === true) {
		req.enableAutopilot = true;
		if (input.filters !== undefined) req.filters = input.filters;
	}
	return { ok: true, value: req };
}

export function buildProtonCreateRequest(input: {
	serverEndpoint: string;
	mode: TargetMode;
	name: string;
	enableAutopilot: boolean;
	filters?: Filters;
}): FormBuild<ApplyTunnelRequest> {
	if (input.mode !== 'kernel' && input.mode !== 'native') return { ok: false, code: 'mode_invalid' };
	const endpoint = input.serverEndpoint.trim();
	if (endpoint.length === 0) return { ok: false, code: 'target_required' };
	if (!isValidEndpoint(endpoint)) return { ok: false, code: 'endpoint_invalid' };
	const name = input.name.trim();
	if (name.length > 128 || /[\x00-\x1f\x7f]/.test(name)) return { ok: false, code: 'name_invalid' };
	const req: ApplyTunnelRequest = {
		action: 'create',
		provider: 'proton',
		endpoint,
		mode: input.mode,
	};
	if (name.length > 0) req.name = name;
	if (input.enableAutopilot === true) {
		req.enableAutopilot = true;
		if (input.filters !== undefined) req.filters = input.filters;
	}
	return { ok: true, value: req };
}

export function buildProtonSwapRequest(input: {
	target: TunnelTarget | null;
	serverEndpoint: string;
}): FormBuild<ApplyTunnelRequest> {
	if (input.target === null || input.target.id.length === 0) return { ok: false, code: 'target_required' };
	if (input.target.protected || !input.target.isProton) return { ok: false, code: 'target_required' };
	const endpoint = input.serverEndpoint.trim();
	if (endpoint.length === 0) return { ok: false, code: 'target_required' };
	const req: ApplyTunnelRequest = {
		action: 'swap',
		provider: 'proton',
		endpoint,
		mode: input.target.mode,
		targetId: input.target.id,
		enableAutopilot: false,
	};
	return { ok: true, value: req };
}

export function buildExportRequest(input: {
	endpoint: string;
	colo: string;
	protocol: ProtocolKind;
	awg?: AwgParams;
	target: TunnelTarget | null;
}): FormBuild<ExportConfRequest> {
	const endpoint = input.endpoint.trim();
	if (endpoint.length === 0) return { ok: false, code: 'endpoint_required' };
	if (!isValidEndpoint(endpoint)) return { ok: false, code: 'endpoint_invalid' };
	if (input.protocol !== 'awg' && input.protocol !== 'wg') return { ok: false, code: 'protocol_invalid' };
	const colo = normalizeColoInput(input.colo);
	if (colo === null) return { ok: false, code: 'colo_invalid' };
	const req: ExportConfRequest = { endpoint, protocol: input.protocol };
	if (colo.length > 0) req.colo = colo;
	if (input.protocol === 'awg' && input.awg !== undefined) req.awg = input.awg;
	if (input.target !== null) {
		if (input.target.protected || !input.target.isWarp) return { ok: false, code: 'target_required' };
		req.targetId = input.target.id;
		req.mode = input.target.mode;
	}
	return { ok: true, value: req };
}

export function buildProtonRouteOptions(
	ifnameRaw: string,
	dnsRaw: string,
): FormBuild<ProtonRouteOptions | undefined> {
	const ifname = ifnameRaw.trim();
	const tokens = dnsRaw
		.split(/[\s,;]+/)
		.map((s) => s.trim())
		.filter(Boolean);
	if (ifname.length === 0 && tokens.length === 0) return { ok: true, value: undefined };
	if (ifname.length === 0 || tokens.length === 0) {
		return { ok: false, code: 'proton_route_pair_required' };
	}
	if (ifname.length > 15 || ifname === '.' || ifname === '..' || !/^[A-Za-z0-9._-]+$/.test(ifname)) {
		return { ok: false, code: 'proton_ifname_invalid' };
	}
	const dns: string[] = [];
	for (const token of tokens) {
		if (!isValidDnsIpLiteral(token)) return { ok: false, code: 'proton_dns_invalid' };
		if (!dns.includes(token)) dns.push(token);
		if (dns.length > 8) return { ok: false, code: 'proton_dns_invalid' };
	}
	return { ok: true, value: { ifname, dns } };
}
