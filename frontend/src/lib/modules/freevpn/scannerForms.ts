// Чистые проверки и сборщики форм ручного сканера WARP и find-junk:
// повторяют ограничения awgm-mod-freevpn (warp.rs/scanner.rs) и ограничивают
// объём отображаемых результатов в интерфейсе.
import type {
	FindJunkStatus,
	FindJunkStartRequest,
	JunkAttempt,
	ScanStartRequest,
} from './api';
import {
	buildFilters,
	defaultFiltersDraft,
	isValidEndpoint,
	normalizeDomainListInput,
	type FiltersDraft,
} from './warpForms';

export const SCAN_ENDPOINTS_MAX = 20_000;
export const SCAN_HITS_DISPLAY_LIMIT = 50;
export const JUNK_ATTEMPTS_DISPLAY_LIMIT = 20;
export const SCAN_ERROR_DISPLAY_LIMIT = 240;

export const FIND_JUNK_I1_PROFILES = [
	'random',
	'quic_initial',
	'dns',
	'stun',
	'dtls',
	'sip',
	'none',
] as const;

export const FIND_JUNK_HOST_PRESETS = ['', 'default', 'ru_whitelist', 'cdn', 'custom'] as const;

export type ScannerFormErrorCode =
	| 'scan_filters_invalid'
	| 'scan_max_hits_invalid'
	| 'scan_max_candidates_invalid'
	| 'scan_timeout_invalid'
	| 'scan_endpoint_invalid'
	| 'scan_endpoints_too_many'
	| 'ifname_invalid'
	| 'junk_i1_invalid'
	| 'junk_host_preset_invalid'
	| 'junk_domains_invalid'
	| 'junk_attempts_invalid'
	| 'junk_threshold_invalid'
	| 'junk_per_subnet_invalid';

export type ScannerBuild<T> =
	| { ok: true; value: T }
	| { ok: false; code: ScannerFormErrorCode };

export interface ScanFormInput {
	filters: FiltersDraft;
	maxHits: string;
	maxCandidates: string;
	timeoutMs: string;
	endpoints: string;
	ifname: string;
}

export function defaultScanFormInput(): ScanFormInput {
	return {
		filters: defaultFiltersDraft(),
		maxHits: '20',
		maxCandidates: '',
		timeoutMs: '1500',
		endpoints: '',
		ifname: '',
	};
}

export interface FindJunkFormInput {
	i1Profile: string;
	hostPreset: string;
	domains: string;
	maxAttempts: string;
	thresholdPct: string;
	perSubnet: string;
	ifname: string;
	autoApply: boolean;
}

export function defaultFindJunkFormInput(): FindJunkFormInput {
	return {
		i1Profile: 'random',
		hostPreset: '',
		domains: '',
		maxAttempts: '10',
		thresholdPct: '95',
		perSubnet: '2',
		ifname: '',
		autoApply: false,
	};
}

function parseUintText(raw: string): number | null {
	const s = raw.trim();
	if (!/^\d{1,9}$/.test(s)) return null;
	const n = Number(s);
	return Number.isInteger(n) && n >= 0 && n <= 999_999_999 ? n : null;
}

function parseScanEndpoints(raw: string): string[] | 'invalid' | 'too_many' {
	const out: string[] = [];
	const seen = new Set<string>();
	for (const token of raw.split(/[\s,;]+/)) {
		const endpoint = token.trim();
		if (endpoint.length === 0) continue;
		if (!isValidEndpoint(endpoint)) return 'invalid';
		if (!seen.has(endpoint)) {
			seen.add(endpoint);
			out.push(endpoint);
		}
		if (out.length > SCAN_ENDPOINTS_MAX) return 'too_many';
	}
	return out;
}

export function validateIfnameInput(raw: string): string | null {
	const s = raw.trim();
	if (s.length === 0) return '';
	if (s.length > 15 || !/^[A-Za-z0-9._-]+$/.test(s)) return null;
	return s;
}

export function buildScanRequest(input: ScanFormInput): ScannerBuild<ScanStartRequest> {
	const builtFilters = buildFilters(input.filters);
	if (!builtFilters.ok) return { ok: false, code: 'scan_filters_invalid' };

	const maxHits = parseUintText(input.maxHits);
	if (maxHits === null || maxHits < 1 || maxHits > 100) {
		return { ok: false, code: 'scan_max_hits_invalid' };
	}
	const maxCandidates = input.maxCandidates.trim() === '' ? 0 : parseUintText(input.maxCandidates);
	if (maxCandidates === null || maxCandidates > SCAN_ENDPOINTS_MAX) {
		return { ok: false, code: 'scan_max_candidates_invalid' };
	}
	const timeoutMs = input.timeoutMs.trim() === '' ? 0 : parseUintText(input.timeoutMs);
	if (timeoutMs === null || (timeoutMs !== 0 && (timeoutMs < 100 || timeoutMs > 30_000))) {
		return { ok: false, code: 'scan_timeout_invalid' };
	}
	const endpoints = parseScanEndpoints(input.endpoints);
	if (endpoints === 'too_many') return { ok: false, code: 'scan_endpoints_too_many' };
	if (endpoints === 'invalid') return { ok: false, code: 'scan_endpoint_invalid' };
	const ifname = validateIfnameInput(input.ifname);
	if (ifname === null) return { ok: false, code: 'ifname_invalid' };

	return {
		ok: true,
		value: {
			filters: builtFilters.value,
			maxHits,
			maxCandidates,
			timeoutMs,
			endpoints,
			ifname,
		},
	};
}

export function buildFindJunkRequest(input: FindJunkFormInput): ScannerBuild<FindJunkStartRequest> {
	const i1Profile = input.i1Profile.trim().toLowerCase();
	if (!(FIND_JUNK_I1_PROFILES as readonly string[]).includes(i1Profile)) {
		return { ok: false, code: 'junk_i1_invalid' };
	}
	const rawPreset = input.hostPreset.trim().toLowerCase();
	if (!(FIND_JUNK_HOST_PRESETS as readonly string[]).includes(rawPreset)) {
		return { ok: false, code: 'junk_host_preset_invalid' };
	}
	const domains = normalizeDomainListInput(input.domains);
	if (domains === null) return { ok: false, code: 'junk_domains_invalid' };
	let hostPreset = rawPreset;
	if (domains.length > 0 && (hostPreset === '' || hostPreset === 'default')) {
		hostPreset = 'custom';
	}
	const maxAttempts = parseUintText(input.maxAttempts);
	if (maxAttempts === null || maxAttempts < 1 || maxAttempts > 30) {
		return { ok: false, code: 'junk_attempts_invalid' };
	}
	const thresholdPct = parseUintText(input.thresholdPct);
	if (thresholdPct === null || thresholdPct < 50 || thresholdPct > 100) {
		return { ok: false, code: 'junk_threshold_invalid' };
	}
	const perSubnet = parseUintText(input.perSubnet);
	if (perSubnet === null || perSubnet < 1 || perSubnet > 5) {
		return { ok: false, code: 'junk_per_subnet_invalid' };
	}
	const ifname = validateIfnameInput(input.ifname);
	if (ifname === null) return { ok: false, code: 'ifname_invalid' };
	return {
		ok: true,
		value: {
			i1Profile,
			hostPreset,
			domains,
			maxAttempts,
			thresholdPct,
			perSubnet,
			ifname,
			autoApply: input.autoApply === true,
		},
	};
}

export function usableJunkAttempt(attempt: JunkAttempt): boolean {
	return !attempt.incomplete && attempt.total > 0 && attempt.working > 0;
}

export function canApplyFindJunk(status: FindJunkStatus, attempt: JunkAttempt): boolean {
	if (status.running || status.runId <= 0) return false;
	if (!usableJunkAttempt(attempt)) return false;
	if (status.applied && status.appliedAttempt === attempt.attempt) return false;
	return true;
}

export interface VisibleJunkAttempts {
	items: JunkAttempt[];
	hidden: number;
}

export function visibleJunkAttempts(
	status: FindJunkStatus,
	limit = JUNK_ATTEMPTS_DISPLAY_LIMIT,
): VisibleJunkAttempts {
	const all = status.attempts;
	const max = Math.max(1, limit);
	if (all.length <= max) return { items: all, hidden: 0 };
	const recent = all.slice(-max);
	const best = status.best;
	let chosen = recent;
	if (best !== null && !recent.some((a) => a.attempt === best.attempt)) {
		const bestAttempt = all.find((a) => a.attempt === best.attempt) ?? best;
		const newest = max > 1 ? recent.slice(-(max - 1)) : [];
		chosen = [...newest, bestAttempt].sort((a, b) => a.attempt - b.attempt);
	}
	return { items: chosen, hidden: all.length - chosen.length };
}

export function boundedDisplayText(raw: string, max = SCAN_ERROR_DISPLAY_LIMIT): string {
	if (typeof raw !== 'string') return '';
	const text = raw
		.replace(/[\u0000-\u001f\u007f-\u009f]+/g, ' ')
		.replace(/\s+/g, ' ')
		.trim();
	if (text.length === 0) return '';
	const chars = Array.from(text);
	if (chars.length <= max) return text;
	return `${chars.slice(0, Math.max(0, max - 1)).join('')}…`;
}
