// Ключи настроек: подписи, вид поля и перевод «что в поле» ↔ «что в firc.conf».
import { m } from '$lib/i18n';
import type { SettingValue } from './settingsApi';

export type FieldKind = 'text' | 'number' | 'hours' | 'toggle' | 'names' | 'iface' | 'list' | 'choice';

export interface Field {
	label: () => string;
	kind: FieldKind;
	hint?: () => string;
	/** Пояснение за «?». */
	help?: () => string;
	/** Только у `choice`. */
	options?: { value: string; label: string }[];
}

const field = (kind: FieldKind, label: () => string, hint?: () => string): Field => ({ kind, label, hint });
const helped = (kind: FieldKind, label: () => string, help: () => string): Field => ({ kind, label, help });

export const FIELDS: Record<string, Field> = {
	'app.link': field('list', m.m_firc_set_lan),
	'app.check.url': helped('text', m.m_firc_set_check_url, m.m_firc_set_check_url_help),
	'app.check.interval': field('number', m.m_firc_set_check_interval),
	'app.check.timeout': field('number', m.m_firc_set_check_timeout),
	'app.dnsProxy.disableStats': field('toggle', m.m_firc_set_stats, m.m_firc_set_stats_hint),
	'app.speedtest.host': field('text', m.m_firc_set_speed_host),
	'app.speedtest.ports': field('text', m.m_firc_set_speed_ports),
	'app.dnsProxy.upstream.address': field('text', m.m_firc_set_upstream_address),
	'app.dnsProxy.upstream.port': field('number', m.m_firc_set_port),
	'app.dnsProxy.disableRemap53': field('toggle', m.m_firc_set_remap53, m.m_firc_set_remap53_hint),
	'app.dnsProxy.forceRemap53': helped('toggle', m.m_firc_set_force53, m.m_firc_set_force53_help),
	'app.dnsProxy.forceRemap53Exclude': {
		...helped('names', m.m_firc_set_force53_exclude, m.m_firc_set_force53_exclude_help),
		hint: m.m_firc_set_force53_exclude_hint,
	},
	'app.dnsProxy.disableDropAAAA': helped('toggle', m.m_firc_set_aaaa, m.m_firc_set_aaaa_hint),
	'app.autolist.failThreshold': field('number', m.m_firc_set_fail_count),
	'app.autolist.failTime': field('number', m.m_firc_set_fail_time),
	'app.autolist.exclude': field('names', m.m_firc_set_exclude, m.m_firc_set_exclude_hint),
	'app.autolist.recheck': field('toggle', m.m_firc_set_recheck),

	'app.addressPool.v4.pool': field('text', m.m_firc_set_pool4),
	'app.addressPool.v4.chunk': helped('number', m.m_firc_set_chunk4, m.m_firc_set_chunk_help),
	'app.addressPool.v6.pool': field('text', m.m_firc_set_pool6, m.m_firc_set_pool6_hint),
	'app.addressPool.v6.chunk': helped('number', m.m_firc_set_chunk6, m.m_firc_set_chunk_help),
	'app.addressPool.ttlClamp': field('number', m.m_firc_set_ttl_clamp),
	'app.addressPool.maxNames': field('number', m.m_firc_set_max_names),

	'app.netfilter.disableIPv4': field('toggle', m.m_firc_set_ipv4),
	'app.netfilter.disableIPv6': field('toggle', m.m_firc_set_ipv6),
	'app.netfilter.iptables.chainPrefix': field('text', m.m_firc_set_chain_prefix),
	'app.netfilter.startMarkTableIndex': field('text', m.m_firc_set_mark),

	'app.dnsProxy.timeout': field('number', m.m_firc_set_dns_timeout),
	'app.dnsProxy.groupTimeout': field('number', m.m_firc_set_group_timeout),
	'app.dnsProxy.maxConcurrent': field('number', m.m_firc_set_max_concurrent),
	'app.dnsProxy.maxIdleConns': field('number', m.m_firc_set_max_idle),
	'app.dnsProxy.unmatchedTtl': field('number', m.m_firc_set_unmatched_ttl, m.m_firc_set_unmatched_ttl_hint),
	'app.dnsProxy.dropHttps': helped('toggle', m.common_drop_https, m.common_drop_https_help),
	'app.dnsProxy.host.address': field('text', m.m_firc_set_listen_address),
	'app.dnsProxy.host.port': field('number', m.m_firc_set_port),

	'app.httpWeb.host.address': field('text', m.m_firc_set_web_address),
	'app.httpWeb.host.port': field('number', m.m_firc_set_port),

	'app.check.wanUrl': field('text', m.m_firc_set_wan_url, m.m_firc_set_wan_url_hint),
	'app.check.serviceInterval': field('number', m.m_firc_set_service_interval),
	'app.autolist.retransThreshold': field('number', m.m_firc_set_retrans),
	'app.autolist.recheckInterval': field('hours', m.m_firc_set_recheck_interval),
	'app.autolist.checkInterface': field('iface', m.m_firc_set_check_iface),
};

/** Наборы «Тонкой настройки»; `checks` — то, чему в макете не нашлось карточки. */
export const fineSets = {
	pool: [
		'app.addressPool.v4.pool',
		'app.addressPool.v4.chunk',
		'app.addressPool.v6.pool',
		'app.addressPool.v6.chunk',
		'app.addressPool.ttlClamp',
		'app.addressPool.maxNames',
	],
	netfilter: [
		'app.netfilter.disableIPv4',
		'app.netfilter.disableIPv6',
		'app.netfilter.iptables.chainPrefix',
		'app.netfilter.startMarkTableIndex',
	],
	dns: [
		'app.dnsProxy.timeout',
		'app.dnsProxy.groupTimeout',
		'app.dnsProxy.maxConcurrent',
		'app.dnsProxy.maxIdleConns',
		'app.dnsProxy.unmatchedTtl',
		'app.dnsProxy.dropHttps',
		'app.dnsProxy.host.address',
		'app.dnsProxy.host.port',
	],
	checks: [
		'app.check.wanUrl',
		'app.check.serviceInterval',
		'app.autolist.checkInterface',
		'app.autolist.recheckInterval',
		'app.autolist.retransThreshold',
	],
	webui: ['app.httpWeb.host.address', 'app.httpWeb.host.port'],
} satisfies Record<string, string[]>;

export type FineSet = keyof typeof fineSets;

/** В firc.conf это «выключить», на странице — «включено». */
export const inverted: ReadonlySet<string> = new Set([
	'app.dnsProxy.disableStats',
	'app.dnsProxy.disableRemap53',
	'app.dnsProxy.disableDropAAAA',
	'app.netfilter.disableIPv4',
	'app.netfilter.disableIPv6',
]);

/** Что в поле: строка, галка или набор имён. */
export type Raw = string | boolean | string[];

export function shownOf(key: string, saved: SettingValue | undefined): Raw {
	if (typeof saved === 'boolean') return inverted.has(key) ? !saved : saved;
	if (saved === undefined) return '';
	if (Array.isArray(saved)) return FIELDS[key]?.kind === 'names' ? saved.join('\n') : saved;
	if (FIELDS[key]?.kind === 'hours') return String(Number((Number(saved) / 3600).toFixed(2)));
	return String(saved);
}

const names = (text: string) => [...new Set(text.toLowerCase().split(/[\s,;]+/).map((n) => n.replace(/\.$/, '')).filter(Boolean))];

/** Негодное число уходит строкой как есть: откажет `fircd` и назовёт поле. */
export function valueOf(key: string, raw: Raw, saved: SettingValue | undefined): SettingValue {
	if (typeof raw === 'boolean') return inverted.has(key) ? !raw : raw;
	if (typeof raw !== 'string') return raw;
	if (Array.isArray(saved)) return names(raw);
	if (typeof saved !== 'number') return raw.trim();
	const text = raw.trim().replace(',', '.');
	if (FIELDS[key]?.kind === 'hours') return /^\d+(\.\d+)?$/.test(text) ? Math.round(Number(text) * 3600) : raw;
	return /^\d+$/.test(text) ? Number(text) : raw;
}

/** Порядок имён в наборе ничего не значит. */
export function sameValue(a: SettingValue | undefined, b: SettingValue | undefined): boolean {
	if (!Array.isArray(a) || !Array.isArray(b)) return a === b;
	return a.length === b.length && [...a].sort().join('\n') === [...b].sort().join('\n');
}

/** «6 ч» или «10 мин». */
export function periodText(seconds: number): string {
	return seconds % 3600 === 0
		? m.m_firc_set_hours({ count: seconds / 3600 })
		: m.m_firc_set_minutes({ count: Math.round(seconds / 60) });
}
