// Чистые проверки и форматирование для WARP-модуля freevpn.
import { m } from '$lib/i18n';
import { backendLabel } from '$lib/utils/backendAvailability';
import { formatDate, formatTime as formatClock } from '$lib/utils/format';
import {
	defaultAwgParams,
	isValidDnsIpLiteral,
	type AwgParams,
	type PublicWarpAccount,
	type RouteOptions,
	type SignatureProfile,
	type TargetMode,
	type TunnelTarget,
} from './api';

// До переноса internal/signature из 2.x доступны только «без сигнатуры» и «своя» (п. 6).
export const SIGNATURE_PROFILES: readonly SignatureProfile[] = ['none', 'custom'];

export const AWG_LIMITS = {
	jc: { min: 0, max: 128 },
	jmin: { min: 0, max: 1280 },
	jmax: { min: 0, max: 1280 },
} as const;

export interface ParsedTunnelIpv4 {
	host: string;
	bits: number;
	normalized: string;
}

export interface TunnelIpv4Conflict {
	conflict: boolean;
	host: string;
	tunnelName: string;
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

export function parseTunnelIpv4(raw: string | null | undefined): ParsedTunnelIpv4 | null {
	const s = (raw ?? '').trim();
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
	return {
		host,
		bits,
		normalized: bits === 32 ? host : `${host}/${bits}`,
	};
}

function ipHostOnly(raw: string | null | undefined): string {
	return parseTunnelIpv4(raw)?.host ?? '';
}

export function findTunnelIpv4Conflict(
	raw: string,
	targets: readonly TunnelTarget[],
	usedIpv4: readonly string[],
): TunnelIpv4Conflict {
	const parsed = parseTunnelIpv4(raw);
	if (!parsed) return { conflict: false, host: '', tunnelName: '' };
	const hit = targets.find((t) => ipHostOnly(t.addressV4) === parsed.host);
	if (hit) {
		return { conflict: true, host: parsed.host, tunnelName: hit.name || hit.id };
	}
	const inUsed = usedIpv4.some((u) => ipHostOnly(u) === parsed.host);
	return { conflict: inUsed, host: parsed.host, tunnelName: '' };
}

export function suggestFreeTunnelIpv4(
	raw: string,
	targets: readonly TunnelTarget[],
	usedIpv4: readonly string[],
): string {
	const taken = new Set<string>();
	for (const t of targets) {
		const h = ipHostOnly(t.addressV4);
		if (h) taken.add(h);
	}
	for (const u of usedIpv4) {
		const h = ipHostOnly(u);
		if (h) taken.add(h);
	}
	const baseHost = parseTunnelIpv4(raw)?.host ?? '172.16.0.2';
	const [a, b, c, d] = baseHost.split('.').map(Number);
	for (let step = 1; step <= 250; step += 1) {
		const last = ((d - 2 + step) % 253) + 2;
		const cand = `${a}.${b}.${c}.${last}`;
		if (!taken.has(cand)) return cand;
	}
	for (let third = 0; third <= 255; third += 1) {
		if (third === c) continue;
		for (let last = 2; last <= 254; last += 1) {
			const cand = `${a}.${b}.${third}.${last}`;
			if (!taken.has(cand)) return cand;
		}
	}
	return baseHost;
}

export function normalizeContentPadding(raw: string | null | undefined): string | null {
	const s = (raw ?? '').trim();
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

export function isValidContentPadding(raw: string | null | undefined): boolean {
	return normalizeContentPadding(raw) !== null;
}

export function parseMtuInput(raw: string): { ok: true; value: number | undefined } | { ok: false } {
	const s = raw.trim();
	if (s.length === 0) return { ok: true, value: undefined };
	if (!/^\d{3,4}$/.test(s)) return { ok: false };
	const n = Number(s);
	if (!Number.isInteger(n) || n < 576 || n > 1500) return { ok: false };
	return { ok: true, value: n };
}

export function parseRouteFields(
	ifnameRaw: string,
	dnsRaw: string,
): { ok: true; value: RouteOptions | undefined } | { ok: false } {
	const ifname = ifnameRaw.trim();
	const dnsTokens = dnsRaw
		.split(/[\s,;]+/)
		.map((s) => s.trim())
		.filter(Boolean);
	if (ifname.length === 0 && dnsTokens.length === 0) {
		return { ok: true, value: undefined };
	}
	if (ifname.length === 0 || dnsTokens.length === 0) return { ok: false };
	if (ifname.length > 15 || ifname === '.' || ifname === '..' || !/^[A-Za-z0-9._-]+$/.test(ifname)) {
		return { ok: false };
	}
	const dns: string[] = [];
	for (const token of dnsTokens) {
		if (!isValidDnsIpLiteral(token)) return { ok: false };
		if (!dns.includes(token)) dns.push(token);
		if (dns.length > 8) return { ok: false };
	}
	return { ok: true, value: { ifname, dns } };
}

export interface AwgDraft {
	signatureProfile: SignatureProfile;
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
		signatureProfile: awg.signatureProfile === 'custom' ? 'custom' : 'none',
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

export type AwgDraftError =
	| 'signature_invalid'
	| 'i1_required'
	| 'jc_invalid'
	| 'jmin_invalid'
	| 'jmax_invalid'
	| 'content_padding_invalid'
	| 'packet_invalid';

function parseBoundedInt(raw: string, min: number, max: number): number | null {
	const s = raw.trim();
	if (!/^\d{1,5}$/.test(s)) return null;
	const n = Number(s);
	if (!Number.isInteger(n) || n < min || n > max) return null;
	return n;
}

export function buildAwgParams(
	draft: AwgDraft,
): { ok: true; value: AwgParams } | { ok: false; error: AwgDraftError } {
	if (draft.signatureProfile !== 'none' && draft.signatureProfile !== 'custom') {
		return { ok: false, error: 'signature_invalid' };
	}
	const jc = parseBoundedInt(draft.jc, AWG_LIMITS.jc.min, AWG_LIMITS.jc.max);
	if (jc === null) return { ok: false, error: 'jc_invalid' };
	const jmin = parseBoundedInt(draft.jmin, AWG_LIMITS.jmin.min, AWG_LIMITS.jmin.max);
	if (jmin === null) return { ok: false, error: 'jmin_invalid' };
	const jmax = parseBoundedInt(draft.jmax, AWG_LIMITS.jmax.min, AWG_LIMITS.jmax.max);
	if (jmax === null || jmax < jmin) return { ok: false, error: 'jmax_invalid' };

	const contentPadding = normalizeContentPadding(draft.contentPadding);
	if (contentPadding === null) return { ok: false, error: 'content_padding_invalid' };

	const rawPackets = [draft.i1, draft.i2, draft.i3, draft.i4, draft.i5];
	for (const p of rawPackets) {
		if (/[\x00-\x1f\x7f]/.test(p) || p.trim().length > 4096) {
			return { ok: false, error: 'packet_invalid' };
		}
	}
	const packets = rawPackets.map((p) => p.trim());
	if (draft.signatureProfile === 'none') {
		packets.fill('');
	} else if (packets[0].length === 0) {
		return { ok: false, error: 'i1_required' };
	}

	return {
		ok: true,
		value: {
			signatureProfile: draft.signatureProfile,
			jc,
			jmin,
			jmax,
			i1: packets[0],
			i2: packets[1],
			i3: packets[2],
			i4: packets[3],
			i5: packets[4],
			timingJitter: draft.timingJitter,
			contentPadding,
			randomTrailers: draft.randomTrailers,
			disableCookies: draft.disableCookies,
		},
	};
}

export function awgDraftEqual(a: AwgDraft, b: AwgDraft): boolean {
	return (
		a.signatureProfile === b.signatureProfile &&
		a.jc.trim() === b.jc.trim() &&
		a.jmin.trim() === b.jmin.trim() &&
		a.jmax.trim() === b.jmax.trim() &&
		a.i1.trim() === b.i1.trim() &&
		a.i2.trim() === b.i2.trim() &&
		a.i3.trim() === b.i3.trim() &&
		a.i4.trim() === b.i4.trim() &&
		a.i5.trim() === b.i5.trim() &&
		a.timingJitter === b.timingJitter &&
		a.contentPadding.trim() === b.contentPadding.trim() &&
		a.randomTrailers === b.randomTrailers &&
		a.disableCookies === b.disableCookies
	);
}

export function signatureProfileLabel(profile: string | undefined): string {
	if (profile === 'custom') return m.warpscout_sig_custom();
	return m.warpscout_sig_none();
}

export function awgVersionBadge(awg: AwgParams | null | undefined): '' | '3.0' | '3.1' {
	if (!awg) return '';
	if (awg.randomTrailers || awg.disableCookies) return '3.1';
	if (awg.timingJitter || awg.contentPadding.trim().length > 0) return '3.0';
	return '';
}

export function awg3SummaryTag(awg: AwgParams | null | undefined): string {
	if (!awg) return '';
	const parts: string[] = [];
	if (awg.timingJitter) parts.push(m.warpscout_awg3_tag_timers());
	const cp = awg.contentPadding.trim();
	if (cp) parts.push(`pad ${cp}`);
	if (awg.disableCookies) parts.push(m.warpscout_awg31_tag_no_cookies());
	if (awg.randomTrailers) parts.push(m.warpscout_awg31_tag_trailers());
	const ver = awgVersionBadge(awg);
	return parts.length > 0 && ver ? `${ver} (${parts.join(', ')})` : '';
}

export function modeLabel(mode: TargetMode): string {
	return mode === 'native' ? backendLabel('nativewg') : backendLabel('kernel');
}

export function accountTierLabel(account: PublicWarpAccount): string {
	if (account.warpPlus) return 'WARP+';
	if (account.licenseUnverified) return m.warpscout_acct_unverified_pill();
	return 'WARP Free';
}

export function shortId(id: string): string {
	const s = id.trim();
	if (s.length <= 14) return s || '—';
	return `${s.slice(0, 8)}…${s.slice(-4)}`;
}

export function formatUnixTime(unixSeconds: number): string {
	if (!Number.isFinite(unixSeconds) || unixSeconds <= 0) return '—';
	const d = new Date(unixSeconds * 1000);
	if (Number.isNaN(d.getTime()) || d.getFullYear() < 2000) return '—';
	const iso = d.toISOString();
	return new Date().toDateString() === d.toDateString() ? formatClock(iso) : formatDate(iso);
}

export function targetKey(mode: TargetMode, id: string): string {
	return `${mode}:${id}`;
}

export function targetSelectable(t: TunnelTarget): boolean {
	return t.isWarp && t.owned && !t.protected;
}

export function targetOptionDescription(t: TunnelTarget): string {
	if (t.protected) return t.protectReason || m.warpscout_target_protected_short();
	if (!t.isWarp) return m.warpscout_target_not_warp_short();
	if (!t.owned) return m.m_freevpn_err_not_owned();
	const ep = t.endpoint || m.warpscout_target_no_endpoint();
	return t.running ? ep : m.warpscout_target_desc_stopped({ endpoint: ep });
}
