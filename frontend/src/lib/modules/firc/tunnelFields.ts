// «Тонкая настройка» прокси: поле, где оно лежит в туннеле, и перевод «что в поле» ↔ «что в туннеле».
// Пустое поле — значение `fircd` по умолчанию, поэтому ключа нет.
import { m } from '$lib/i18n';
import type { Field, Raw } from './settingKeys';
import type { TunnelConfig } from './tunnelTypes';

type Group = 'bandwidth' | 'advanced';

export interface TuneField extends Field {
	key: string;
	/** Нет — поле самого туннеля. */
	group?: Group;
	/** Показывать только при таком туннеле. */
	when?: (t: TunnelConfig) => boolean;
}

const num = (key: string, label: () => string, group?: Group): TuneField => ({ key, label, group, kind: 'number' });
const byLatency = (t: TunnelConfig) => t.select === 'latency';
const measured = (t: TunnelConfig) => !!t.bandwidth;

export const TUNE_FIELDS: TuneField[] = [
	num('interval', m.m_firc_tune_interval),
	{ ...num('silence', m.m_firc_tune_silence), help: m.m_firc_tune_silence_help },
	{ ...num('tolerance', m.m_firc_tune_tolerance), when: byLatency },
	{ key: 'failback', label: m.m_firc_tune_failback, kind: 'toggle', when: (t) => !byLatency(t) },
	{
		key: 'interrupt',
		label: m.m_firc_tune_interrupt,
		kind: 'choice',
		options: [
			{ value: '', label: m.m_firc_tune_default() },
			{ value: 'off', label: m.m_firc_interrupt_off() },
			{ value: 'dead', label: m.m_firc_interrupt_dead() },
			{ value: 'degraded', label: m.m_firc_interrupt_degraded() },
			{ value: 'all', label: m.m_firc_interrupt_all() },
		],
	},
	num('idleTimeout', m.m_firc_tune_idle),
	{ ...num('selectedCheckInterval', m.m_firc_tune_selected), when: byLatency },
	{ key: 'checkUrls', label: m.m_firc_tune_check_urls, kind: 'names' },
	{ key: 'checkStatus', label: m.m_firc_tune_check_status, help: m.m_firc_tune_check_status_help, kind: 'text' },
	{ key: 'url', group: 'bandwidth', label: m.m_firc_tune_speed_url, kind: 'text', when: measured },
	{ ...num('budgetMiB', m.m_firc_tune_budget, 'bandwidth'), when: measured },
	{ ...num('sampleMiB', m.m_firc_tune_sample, 'bandwidth'), when: measured },
	{ ...num('speedTolerance', m.m_firc_tune_speed_tolerance, 'bandwidth'), when: measured },
	{ ...num('interval', m.m_firc_tune_speed_interval, 'bandwidth'), when: measured },
	{ ...num('selectedInterval', m.m_firc_tune_speed_selected, 'bandwidth'), when: measured },
	{ ...num('timeout', m.m_firc_tune_speed_timeout, 'bandwidth'), when: measured },
	{ ...num('confirmations', m.m_firc_tune_confirmations, 'bandwidth'), when: measured },
	{ ...num('timeout', m.m_firc_tune_timeout, 'advanced') },
	{ key: 'ca', group: 'advanced', label: m.m_firc_tune_ca, kind: 'text' },
	{
		key: 'fingerprint',
		group: 'advanced',
		label: m.m_firc_tune_fingerprint,
		kind: 'choice',
		options: [
			{ value: '', label: m.m_firc_tune_default() },
			{ value: 'chrome', label: 'Chrome' },
			{ value: 'firefox', label: 'Firefox' },
		],
	},
	{ key: 'insecure', group: 'advanced', label: m.m_firc_tune_insecure, hint: m.m_firc_tune_insecure_hint, kind: 'toggle' },
	{ key: 'kernelTcp', group: 'advanced', label: m.m_firc_tune_kernel_tcp, kind: 'toggle' },
];

export const tuneId = (f: TuneField) => `${f.group ?? ''}.${f.key}`;

const holder = (t: TunnelConfig, group?: Group) => (group ? t[group] : t) as unknown as Record<string, unknown> | undefined;

export function tuneShown(t: TunnelConfig, f: TuneField): Raw {
	const value = holder(t, f.group)?.[f.key];
	if (f.kind === 'toggle') return value === true;
	if (Array.isArray(value)) return value.join('\n');
	return value === undefined ? '' : String(value);
}

/** Негодное число уходит строкой как есть: откажет `fircd` и назовёт поле. */
function valueOf(f: TuneField, raw: Raw): unknown {
	if (typeof raw !== 'string') return raw;
	const text = raw.trim();
	if (f.key === 'checkUrls') return text ? text.split(/\s+/) : undefined;
	if (!text) return undefined;
	return f.kind === 'number' && /^\d+$/.test(text) ? Number(text) : text;
}

/** Правка туннеля из того, что ввели: по ключу `tuneId`. */
export function tuned(t: TunnelConfig, typed: Record<string, Raw>): Partial<TunnelConfig> {
	const out: Record<string, unknown> = {};
	for (const f of TUNE_FIELDS) {
		const raw = typed[tuneId(f)];
		if (raw === undefined) continue;
		if (f.group) out[f.group] = { ...holder(t, f.group), ...(out[f.group] as object), [f.key]: valueOf(f, raw) };
		else out[f.key] = valueOf(f, raw);
	}
	return out;
}
