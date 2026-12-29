// Строки закладки «Журнал» из того, что отдал `fircd`.
import type { LogRow, LogTone } from '$lib/components/journal/logRows';
import { COMMON_ICON } from '$lib/components/ui/entityIcons';
import { m } from '$lib/i18n';
import { cidrOf } from './autolistApi';
import type { Group, Hosts, Tunnel } from './groupTypes';
import type { BypassEvent, CaptureRes, DnsDecision, DnsEvent, DnsResolved, DnsStatsRow, JournalEvent, LogEvent } from './journalApi';
import { iconsOf } from './listIcons';
import { namesOf } from './unopenedRows';

/** Столько длится проверка «Мимо туннеля», секунды. */
const CAPTURE = 300;
/** Столько адресов принимает отбор по устройству. */
const ADDRESSES = 12;
/** Столько имён видно в «Кто спрашивает». */
const NAMED = 2;

export interface DeviceOption {
	value: string;
	label: string;
	addresses: string[];
}

export function deviceOptions({ hosts, peers = [] }: Hosts): DeviceOption[] {
	const found = new Map<string, DeviceOption>();
	for (const h of [...hosts, ...peers]) {
		const label = h.name || h.ip;
		if (!label) continue;
		const device = found.get(label) ?? { value: label, label, addresses: [] };
		device.addresses = [...device.addresses, ...[h.ip, ...(h.ip6 ?? [])].filter(Boolean)].slice(0, ADDRESSES);
		found.set(label, device);
	}
	return [...found.values()].sort((a, b) => a.label.localeCompare(b.label));
}

const groupName = (g: { name: string }) => g.name || m.m_firc_group_unnamed();

export function siteRow(row: DnsStatsRow, groups: Group[], hosts: Hosts) {
	const owner = row.owner;
	const group = owner && groups.find((g) => g.id === owner.id);
	// Адреса одного устройства (v4 и v6) дают одно имя.
	const names = [...new Set(row.clients.map((c) => namesOf([c.address], hosts)))];
	const extra = Math.max(0, names.length - NAMED) + Math.max(0, row.clientsTotal - row.clients.length);
	return {
		name: row.name,
		queries: row.queries,
		last: row.last,
		owner,
		icon: owner?.blocked ? 'ban' : group ? iconsOf(group)[0] : 'globe',
		who: [names.slice(0, NAMED).join(', '), extra ? m.m_firc_jr_more({ count: extra }) : ''].filter(Boolean).join(', '),
	};
}

/** Куда из журнала можно добавить сайт: в группу с маршрутом или в блокировку для всех устройств. */
export function addTargets(groups: Group[]) {
	const only = (g: Group) => [g.interface].flat()[0];
	const block = groups.find((g) => only(g) === 'block' && g.enable && !g.devices?.allow?.length && !g.devices?.deny?.length);
	const routed = groups.filter((g) => !['block', 'dns', 'hosts', 'blackhole'].includes(only(g)));
	return { routed: routed.map((g) => ({ id: g.id, name: groupName(g) })), block: block?.id };
}

const LEVELS: Record<LogEvent['level'], { rank: number; tone: LogTone; label: () => string }> = {
	debug: { rank: 0, tone: 'muted', label: m.m_firc_jr_debug },
	info: { rank: 1, tone: 'muted', label: m.logs_info },
	warn: { rank: 2, tone: 'warn', label: m.logs_warn },
	error: { rank: 3, tone: 'err', label: m.logs_error },
};

/** Новые первыми. Текст — как написал `fircd`. */
export function logRows(events: JournalEvent[], tunnels: Tunnel[]): LogRow[] {
	const names = new Map(tunnels.map((t) => [t.device, t.description || t.device]));
	return events
		.flatMap((e) => {
			if (e.kind !== 'log') return [];
			const level = LEVELS[e.level] ?? LEVELS.info;
			return [
				{
					key: e.seq,
					at: e.at,
					rank: level.rank,
					tone: level.tone,
					levelLabel: level.label(),
					source: e.source,
					sourceLabel: e.source === 'fircd' ? 'FIRC' : (names.get(e.source) ?? e.source),
					text: e.message,
					also: [e.source],
				},
			];
		})
		.reverse();
}

const DECISION: Record<DnsDecision, () => string> = {
	issued: m.m_firc_jr_issued,
	'not-covered': m.m_firc_jr_not_covered,
	'no-match': m.m_firc_jr_no_match,
	'pool-refused': m.m_firc_jr_pool_refused,
	passed: m.m_firc_jr_passed,
	blocked: m.m_firc_jr_blocked,
	'dns-only': m.m_firc_jr_dns_only,
	hosts: m.m_firc_jr_hosts,
	'https-cut': m.m_firc_jr_https_cut,
};

/** `upstream` и `local` ничего не добавляют к решению. */
const RESOLVED: Partial<Record<DnsResolved, () => string>> = {
	group: m.m_firc_jr_via_group,
	cache: m.m_firc_jr_cache,
	health_skip: m.m_firc_jr_resting,
	fallback_unreachable: m.m_firc_jr_fallback_silent,
	fallback_timeout: m.m_firc_jr_fallback_silent,
	fallback_servfail: m.m_firc_jr_fallback_refused,
	fallback_refused: m.m_firc_jr_fallback_refused,
	fallback_sink: m.m_firc_jr_fallback_refused,
};

function answerOf({ fakes, fake, reals = [], more }: DnsEvent): string {
	// До 0.11.0 подменный один на все настоящие.
	if (fakes === undefined && fake) return reals.length ? `${fake} → ${reals.join(', ')}` : fake;
	const issued = fakes ?? [];
	const pairs = Array.from({ length: Math.max(issued.length, reals.length) }, (_, i) =>
		[issued[i], reals[i]].filter(Boolean).join(' → '),
	);
	if (more) pairs.push(m.m_firc_jr_more({ count: more }));
	return pairs.join(', ');
}

function dnsTone({ decision, resolver }: DnsEvent): LogTone {
	if (decision === 'blocked') return 'err';
	if (decision === 'pool-refused' || resolver === 'health_skip' || resolver?.startsWith('fallback_')) return 'warn';
	return decision === 'issued' || decision === 'dns-only' || decision === 'hosts' ? 'ok' : 'muted';
}

/** Запросы DNS по одному, новые первыми. */
export function queryRows(events: JournalEvent[], hosts: Hosts): LogRow[] {
	return events
		.flatMap((e) => {
			if (e.kind !== 'dns') return [];
			const decision = DECISION[e.decision]?.() ?? e.decision;
			const tail = [
				e.group ? `${groupName(e.group)}: ${decision}` : decision,
				(e.resolver && RESOLVED[e.resolver]?.()) || '',
				e.rcode === 'NOERROR' ? '' : e.rcode,
				answerOf(e),
			];
			const who = e.client ? namesOf([e.client], hosts) : '';
			return [
				{
					key: e.seq,
					at: e.at,
					rank: 0,
					tone: dnsTone(e),
					levelLabel: decision,
					source: who,
					sourceLabel: who,
					text: `${e.name} ${e.qtype} → ${tail.filter(Boolean).join(' · ')}`,
					also: e.client ? [e.client] : [],
				},
			];
		})
		.reverse();
}

/** Соединения мимо туннеля за идущую или прошлую проверку: по устройству, сайту и адресу. */
export function leakRows(events: JournalEvent[], capture: CaptureRes, groups: Group[], hosts: Hosts) {
	const { running, endsAt = 0, last } = capture;
	if (!running && !last) return [];
	const from = running ? endsAt - CAPTURE : last!.startedAt;
	const to = running ? Infinity : last!.endedAt + 1;
	const found = new Map<string, { e: BypassEvent; tries: number; group?: BypassEvent['group'] }>();
	for (const e of events) {
		if (e.kind !== 'bypass' || e.at < from || e.at > to) continue;
		const key = [e.client, e.name, e.dst, e.proto, e.port].join(' ');
		const seen = found.get(key);
		found.set(key, { e, tries: (seen?.tries ?? 0) + 1 + e.repeats, group: e.group ?? seen?.group });
	}
	return [...found]
		.map(([key, { e, tries, group }]) => {
			const known = group && groups.find((g) => g.id === group.id);
			return {
				key,
				client: e.client ?? '',
				who: e.client ? namesOf([e.client], hosts) : '—',
				name: e.name || e.dst,
				address: e.port ? m.m_firc_jr_address({ address: e.dst, port: e.port }) : e.dst,
				tries,
				icon: known ? iconsOf(known)[0] : COMMON_ICON,
				group: group && { id: group.id, name: groupName(known ?? group) },
				/** Правило на адрес: только для tcp и udp с портом. */
				rule:
					known && e.port && (e.proto === 'tcp' || e.proto === 'udp') && !known.rules?.some((r) => r.rule === cidrOf(e.dst))
						? { address: e.dst, proto: e.proto === 'udp' ? ('udp' as const) : ('tcp' as const), port: e.port, name: e.name ?? '', ptr: '' }
						: undefined,
			};
		})
		.sort((a, b) => b.tries - a.tries);
}
