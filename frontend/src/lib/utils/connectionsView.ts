import type { FlowRouting, ConntrackConnection } from '$lib/types';
import { m } from '$lib/i18n';

/** Поколение ядра, а при его отсутствии — границы конкретного снимка. */
export function connKey(c: ConntrackConnection): string {
	const identity = c.generation || c.flowId;
	return `${identity ? identity + '|' : ''}${c.protocol}|${c.src}:${c.srcPort}|${c.dst}:${c.dstPort}`;
}

export interface ConnGroup {
	key: string;
	name: string;
	sub: string;
	conns: ConntrackConnection[];
	bytesIn: number;
	bytesOut: number;
}

/** Клиентская группировка текущей страницы (client: имя/срц, host: dst). */
export function groupConnections(conns: ConntrackConnection[], mode: Exclude<Group, 'none'>): ConnGroup[] {
	const map = new Map<string, ConnGroup>();
	for (const c of conns) {
		let key: string;
		let name: string;
		let sub: string;
		if (mode === 'client') {
			key = c.clientKey || c.src;
			name = isRouter(c) ? m.co_router() : c.clientName || c.src;
			sub = isRouter(c) || c.clientName ? c.src : '';
		} else if (mode === 'engine') {
			key = c.engine || 'unknown';
			name = engineName(key);
			sub = '';
		} else if (mode === 'rule' || mode === 'outbound' || mode === 'selection') {
			key = c[mode === 'rule' ? 'ruleKey' : mode === 'selection' ? 'selectionKey' : 'outboundKey'] || '@none';
			name = mode === 'rule' ? conditionName(c.ruleLabel) : c[mode] || m.ce_un();
			sub = '';
		} else if (mode === 'fircGroup') {
			key = c.groupId || '@none';
			name = c.fircGroup || m.rx_nogroup();
			sub = '';
		} else if (mode === 'route') {
			key = routeKey(c);
			name = routeName(key, c.outbound || c.tunnelName);
			sub = '';
		} else {
			key = hostKey(c) || '@unknown';
			name = key === '@unknown' ? m.ce_un() : key.slice(key.indexOf(':') + 1);
			sub = '';
		}
		let g = map.get(key);
		if (!g) {
			g = { key, name, sub, conns: [], bytesIn: 0, bytesOut: 0 };
			map.set(key, g);
		}
		g.conns.push(c);
		if (c.counted !== false) {
			g.bytesIn += c.bytesIn;
			g.bytesOut += c.bytesOut;
		}
	}
	return Array.from(map.values()).sort((a, b) => b.conns.length - a.conns.length);
}

export function evidenceSignature(c: ConntrackConnection): string {
	return JSON.stringify([
		c.engine ?? '',
		c.mode ?? '',
		c.groupId ?? '',
		c.fircGroup ?? '',
		c.domain ?? '',
		c.fakeIp ?? '',
		c.realIp ?? '',
		c.targetIP ?? '',
		!!c.poolRisk,
		!!c.ambiguous,
		c.ruleKey ?? '',
		c.ruleLabel ?? '',
		c.outboundKey ?? '',
		c.outbound ?? '',
		c.outboundType ?? '',
		c.selectionKey ?? '',
		c.selection ?? '',
		c.routeClass ?? '',
		c.routeSource ?? '',
		c.interface ?? '',
		c.tunnelId ?? '',
		c.exitKey ?? '',
		c.exitType ?? '',
	]);
}

export function routingEvidenceSignature(r?: FlowRouting): string {
	return JSON.stringify([
		r?.active ?? '',
		r?.state ?? '',
		r?.mode ?? '',
		r?.clash ?? '',
		r?.clashReason ?? '',
		r?.dnsReason ?? '',
	]);
}

export function needsLateDnsRefresh(c: ConntrackConnection, r?: FlowRouting, hasPoolStep?: boolean): boolean {
	return (
		c.engine === 'firc' &&
		!c.domain &&
		!c.fakeIp &&
		(!!c.poolRisk || !!hasPoolStep) &&
		!r?.dnsReason &&
		(!r || r.active === 'firc')
	);
}

export function routeLabel(c: ConntrackConnection): string {
	if (c.engine === 'singbox') return 'sing-box';
	switch (c.routeClass) {
		case 'tunnel':
			return c.tunnelName;
		case 'singbox':
			return 'sing-box';
		case 'local':
			return m.diag_conn_filter_local();
		default:
			return c.interface || '—';
	}
}

export function routeVariant(c: ConntrackConnection): 'accent' | 'info' | 'muted' {
	if (c.engine === 'singbox') return 'info';
	if (c.routeClass === 'tunnel') return 'accent';
	if (c.routeClass === 'singbox') return 'info';
	return 'muted';
}

export function normProto(p: string): string {
	const low = p.toLowerCase();
	return low === 'icmpv6' ? 'icmp' : low;
}

export const columns = [
	'proto',
	'src',
	'dst',
	'iface',
	'state',
	'bytesIn',
	'bytesOut',
	'bytes',
	'packets',
	'rate',
	'engine',
	'rule',
	'outbound',
	'selection',
	'fircGroup',
	'domain',
	'fakeIp',
	'realIp',
	'inRate',
	'outRate',
] as const;
export type Column = (typeof columns)[number];
export const groupModes = [
	'none',
	'client',
	'host',
	'route',
	'engine',
	'rule',
	'outbound',
	'selection',
	'fircGroup',
] as const;
export type Group = (typeof groupModes)[number];
export const dimensions = [
	'route',
	'client',
	'destination',
	'engine',
	'rule',
	'outbound',
	'selection',
	'group',
] as const;
export const measures = ['count', 'bytesIn', 'bytesOut', 'bytes'] as const;
export type Dimension = (typeof dimensions)[number];
export type Measure = (typeof measures)[number];
export type View = {
	rail: boolean;
	dimension: Dimension;
	metric: Measure;
	group: Group;
	sort: Column;
	dir: 'asc' | 'desc';
	cols: Column[];
};
export function defaults(): View {
	return {
		rail: true,
		dimension: 'route',
		metric: 'count',
		group: 'client',
		sort: 'bytesIn',
		dir: 'desc',
		cols: columns.slice(0, 7),
	};
}
export function normalizeView(value: unknown): View {
	const d = defaults();
	if (!value || typeof value !== 'object') return d;
	const v = value as Partial<View>;
	if (typeof v.rail === 'boolean') d.rail = v.rail;
	if (v.dimension && dimensions.includes(v.dimension)) d.dimension = v.dimension;
	if (v.metric && measures.includes(v.metric)) d.metric = v.metric;
	if (v.group && groupModes.includes(v.group)) d.group = v.group;
	if (Array.isArray(v.cols) && v.cols.includes('dst')) d.cols = columns.filter((k) => v.cols?.includes(k));
	d.sort = v.sort && d.cols.includes(v.sort) ? v.sort : d.cols.includes('bytesIn') ? 'bytesIn' : 'dst';
	if (v.dir === 'asc') d.dir = v.dir;
	return d;
}
export function engineName(key: string) {
	switch (key) {
		case 'firc':
			return 'AWGM Route';
		case 'singbox':
			return 'Sing-box';
		case 'system':
			return m.rx_sys();
		case 'local':
			return m.rx_local();
		default:
			return m.ca_unknown();
	}
}
export function labels(): Record<Column, string> {
	return {
		proto: m.connections_col_proto(),
		src: m.connections_col_source(),
		dst: m.connections_col_dst(),
		iface: m.connections_col_route(),
		state: m.connections_col_state(),
		bytes: m.connections_col_traffic(),
		bytesIn: '↓ ' + m.cm_received(),
		bytesOut: '↑ ' + m.cm_sent(),
		packets: m.cm_packets(),
		rate: m.cm_speed(),
		engine: m.rx_engine(),
		fircGroup: m.rx_group(),
		rule: m.ce_rule(),
		selection: m.ce_sel(),
		outbound: m.ce_out(),
		domain: m.rx_domain(),
		fakeIp: 'FakeIP',
		realIp: m.rx_real(),
		inRate: m.rx_rx(),
		outRate: m.rx_tx(),
	};
}
export const emptyFilters = () => ({
	engine: '',
	groupId: '',
	ruleKey: '',
	outboundKey: '',
	selectionKey: '',
	proxy: false,
	mode: '',
	onlyFake: false,
	onlyDirect: false,
	routeKey: '',
	destinationKey: '',
	tunnel: 'all',
	protocol: 'all',
	state: 'all',
	clientKey: '',
	dstIP: '',
	search: '',
	vpn: false,
	active: false,
	hidePanel: false,
	hideSystem: false,
	hideTransport: false,
	hideWait: false,
});
export type Filters = ReturnType<typeof emptyFilters>;
type FiltersWithOrigin = Filters & { inferredEngine?: true };
export function patchFilters(old: FiltersWithOrigin, patch: Partial<FiltersWithOrigin>): FiltersWithOrigin {
	const f: FiltersWithOrigin = { ...old, ...patch };
	const explicitEngine = patch.engine !== undefined;
	const wantsSB =
		patch.proxy ||
		sbRoute(patch.routeKey || '') ||
		patch.outboundKey ||
		patch.ruleKey ||
		patch.selectionKey ||
		(patch.mode && patch.mode !== 'fakeip');
	if (wantsSB) {
		f.groupId = '';
		if (f.engine !== 'singbox') f.engine = '';
		if (!patch.routeKey && !sbRoute(f.routeKey)) f.routeKey = '';
	}
	if (patch.groupId || (patch.engine && patch.engine !== 'singbox')) {
		f.proxy = false;
		if (sbRoute(f.routeKey)) f.routeKey = '';
		if (f.mode !== 'fakeip' || (patch.engine && patch.engine !== 'firc')) f.mode = '';
	}
	if (patch.routeKey && !sbRoute(patch.routeKey)) {
		f.outboundKey = f.selectionKey = f.ruleKey = '';
		if (f.engine === 'singbox') f.engine = '';
	}
	if (
		((patch.groupId === '' && old.groupId && old.engine === 'firc') ||
			(old.engine === 'singbox' &&
				(old.ruleKey || old.selectionKey || old.outboundKey) &&
				!f.ruleKey &&
				!f.selectionKey &&
				!f.outboundKey)) &&
		patch.engine === undefined &&
		old.inferredEngine
	)
		f.engine = '';

	if (patch.routeKey) {
		f.tunnel = 'all';
		if (patch.routeKey !== '@direct') f.onlyDirect = false;
		if (!patch.routeKey.startsWith('t:')) f.vpn = false;
	}
	if (
		patch.tunnel !== undefined ||
		(patch.vpn && !f.routeKey.startsWith('t:')) ||
		(patch.onlyDirect && f.routeKey !== '@direct')
	)
		f.routeKey = '';
	if (patch.onlyDirect) {
		f.vpn = false;
		f.tunnel = 'all';
	}
	if (patch.vpn || (patch.tunnel && patch.tunnel !== 'all')) f.onlyDirect = false;
	if (patch.proxy) {
		f.vpn = false;
		f.onlyDirect = false;
		f.routeKey = '';
		f.tunnel = 'all';
	}
	if (patch.vpn || patch.onlyDirect || patch.routeKey) f.proxy = false;
	if (patch.ruleKey || patch.outboundKey || patch.selectionKey) {
		f.groupId = '';
		if (!explicitEngine) f.engine = 'singbox';
	}
	if (patch.groupId || (patch.engine !== undefined && patch.engine !== 'singbox'))
		f.ruleKey = f.outboundKey = f.selectionKey = '';
	if (patch.groupId && !explicitEngine) f.engine = 'firc';
	if (patch.engine !== undefined && patch.engine !== 'firc') f.groupId = '';
	if (patch.vpn) f.tunnel = 'all';
	if (patch.tunnel && patch.tunnel !== 'all') f.vpn = false;
	if (patch.hideWait && f.state === 'TIME_WAIT') f.state = 'all';
	if (patch.state === 'TIME_WAIT') f.hideWait = false;
	if (!explicitEngine && f.engine && (f.engine !== old.engine || old.inferredEngine))
		f.inferredEngine = true;
	else delete f.inferredEngine;
	return f;
}
export function endpoint(ip: string, port: number) {
	return port > 0 ? (ip.includes(':') ? '[' + ip + ']' : ip) + ':' + port : ip;
}
export function canReset(c: ConntrackConnection) {
	return (
		(!c.flowId || !!c.generation) &&
		['tcp', 'udp'].includes(normProto(c.protocol)) &&
		[c.srcPort, c.dstPort].every((n) => Number.isInteger(n) && n > 0 && n <= 65535)
	);
}
export function isRouter(c: ConntrackConnection) {
	return c.origin === 'system' || c.origin === 'transport';
}
export function originLabel(c: ConntrackConnection) {
	if (!isRouter(c)) return c.clientName || '';
	return [m.co_router(), c.origin === 'transport' ? m.co_transport() : '', c.owner].filter(Boolean).join(' · ');
}
export function routeKey(c: ConntrackConnection) {
	if (c.exitKey) return c.exitKey;
	return c.routeClass === 'tunnel' ? c.tunnelId : '@' + c.routeClass;
}
export function filterRoute(key: string) {
	return ['@direct', '@singbox', '@local'].includes(key) ? key.slice(1) : key;
}
export function routeName(key: string, label?: string) {
	if (key.startsWith('sb:')) return 'Sing-box · ' + (label || m.ce_unknown());
	switch (key) {
		case '@estimated':
			return m.cx_est();
		case '@unknown':
			return m.rx_unknownexit();
		case '@direct':
			return m.diag_conn_filter_direct();
		case '@local':
			return m.diag_conn_filter_local();
		case '@sb-unknown':
			return 'Sing-box · ' + m.ce_unknown();
		case '@singbox':
			return 'Sing-box';
		case '@other':
			return m.connections_other();
		default:
			return label || key.replace(/^t:/, '');
	}
}
export function routeColor(key: string) {
	if (key === '@direct') return '#158ad1';
	if (key === '@local') return '#18a590';
	if (key === '@singbox') return '#ca7636';
	if (key === '@other') return '#8293ab';
	key = key.replace(/^t:/, '');
	let hash = 0;
	for (const ch of key) hash = (Math.imul(hash, 31) + ch.charCodeAt(0)) >>> 0;
	return ['#8462d7', '#dc962f', '#cd527d', '#3282aa', '#68a34e', '#9c56aa'][hash % 6];
}
export function sourceLabel(c: ConntrackConnection) {
	switch (c.routeSource) {
		case 'router_route':
			return m.co_route();
		case 'ifw':
			return c.interface ? m.cm_ifw() : m.cm_fallback();
		case 'source':
			return m.cm_source();
		case 'reply':
			return m.cm_reply();
		case 'wan':
			return m.cm_wan();
		case 'mark':
			return m.cm_mark();
		default:
			return m.cm_fallback();
	}
}

export function hasDimension(r: FlowRouting | undefined, k: string) {
	if (k === 'engine' && r) return !!r.active || !!r.mixed || r.firc || r.singbox;
	if (k === 'selection' || k === 'selectionKey') return !!r?.selection;
	if (['group', 'fircGroup', 'groupId'].includes(k)) return r ? r.active === 'firc' || r.firc : true;
	if (['rule', 'outbound', 'selection', 'proxy', 'ruleKey', 'outboundKey', 'selectionKey'].includes(k))
		return !!r && (r.active === 'singbox' || r.singbox);
	return true;
}

export function conditionName(value?: string) {
	return value === 'final' ? m.ce_final() + ' (final)' : value || '—';
}
export function modeName(value?: string) {
	switch (value) {
		case 'fakeip-tun':
			return 'FakeIP TUN';
		case 'policy-tun':
			return 'Policy TUN';
		case 'fakeip':
			return 'FakeIP';
		case 'tproxy':
			return 'TProxy';
		case 'redirect':
			return 'TCP Redirect';
		case 'tun':
			return 'TUN';
		case 'socks':
			return 'SOCKS';
		case 'mixed':
			return 'HTTP / SOCKS';
		case 'http':
			return 'HTTP';
		default:
			return value || '—';
	}
}

export function hostKey(c: ConntrackConnection) {
	if (c.destinationKey) return c.destinationKey;
	if (c.domain) return 'dns:' + c.domain.toLowerCase().replace(/\.$/, '');
	if (!c.targetIP && ['mixed', 'http', 'socks'].includes(c.mode || '')) return '';
	return 'ip:' + (c.targetIP || c.dst);
}
export function sampleStatus(reason?: string) {
	if (reason === 'limit') return m.cx_limit();
	if (reason === 'accounting') return m.cm_unavailable();
	if (reason && reason !== 'first') return m.cx_reset();
	return m.cm_pending();
}
export function reconcile(old: FiltersWithOrigin, r?: FlowRouting): FiltersWithOrigin {
	const f: FiltersWithOrigin = { ...old };
	if (!r) return f;
	if (!hasDimension(r, 'engine')) {
		f.engine = '';
		delete f.inferredEngine;
	}
	if (!hasDimension(r, 'groupId')) {
		f.groupId = '';
		if (f.engine === 'firc') {
			f.engine = '';
			delete f.inferredEngine;
		}
	}
	if (!hasDimension(r, 'outbound')) {
		f.ruleKey = f.selectionKey = f.outboundKey = '';
		f.proxy = false;
		if (f.engine === 'singbox') {
			f.engine = '';
			delete f.inferredEngine;
		}
		if (sbRoute(f.routeKey)) f.routeKey = '';
		if (f.mode !== 'fakeip') f.mode = '';
	}
	if (!r.selection) {
		f.selectionKey = '';
		if (f.engine === 'singbox' && f.inferredEngine && !f.ruleKey && !f.outboundKey && !f.selectionKey) {
			f.engine = '';
			delete f.inferredEngine;
		}
	}
	return f;
}
function sbRoute(k: string) {
	return k.startsWith('sb:') || k === '@singbox' || k === '@sb-unknown';
}
