// Способы обхода, которые закрепляют за правилом: названия и выбор.
import { m } from '$lib/i18n';
import type { DropdownOption } from '$lib/components/ui';
import type { Strategy, StrategyPart } from './desyncTypes';
import type { RuleStrategy, StrategyRow } from './groupTypes';

export type Proto = keyof RuleStrategy;
/** Выбор «подберёт сам»: у правила такого значения нет. */
export const AUTO = 'auto';

const BUILT_IN: Record<string, (n: { n: string }) => string> = {
	golden: m.m_firc_way_golden,
	silver: m.m_firc_way_silver,
	quic: m.m_firc_way_quic,
};
const ORDER = ['none', 'golden', 'silver', 'quic', 'user'];

export function wayName(id: string): string {
	if (id === 'none') return m.m_firc_way_none();
	const [kind, ...rest] = id.split(':');
	const n = rest.join(':');
	return BUILT_IN[kind]?.({ n }) ?? (n || id);
}

const fits = (row: StrategyRow, proto: Proto) =>
	row.kind === 'none' || (row.kind === 'user' ? (row.proto ?? 'tcp') === proto : (row.kind === 'quic') === (proto === 'quic'));

/** `rows` — `null`, пока не прочитаны. Закреплённый, которого больше нет, остаётся в списке: иначе поле показало бы не то, что записано. */
export function wayOptions(rows: StrategyRow[] | null, proto: Proto, chosen: string | undefined): DropdownOption[] {
	const own = (rows ?? [])
		.filter((r) => r.id && !r.error && fits(r, proto))
		.map((r) => ({ value: r.id, label: wayName(r.id), kind: ORDER.indexOf(r.kind) }))
		.sort((a, b) => a.kind - b.kind || a.label.localeCompare(b.label, undefined, { numeric: true }))
		.map(({ value, label }) => ({ value, label }));
	const gone = chosen && !own.some((o) => o.value === chosen) ? [{ value: chosen, label: wayName(chosen), ...(rows && { description: m.m_firc_way_gone() }) }] : [];
	return [{ value: AUTO, label: m.m_firc_way_auto() }, ...own, ...gone];
}

export function withWay(pins: RuleStrategy = {}, proto: Proto, id: string): RuleStrategy | undefined {
	const { [proto]: _, ...rest } = pins;
	const next: RuleStrategy = id === AUTO ? rest : { ...rest, [proto]: id };
	return Object.keys(next).length ? next : undefined;
}

const PARTS: Record<string, () => string> = {
	fake: m.m_firc_part_fake,
	split: m.m_firc_part_split,
	disorder: m.m_firc_part_disorder,
	hostfake: m.m_firc_part_hostfake,
	fakedsplit: m.m_firc_part_fakedsplit,
	fakeddisorder: m.m_firc_part_fakeddisorder,
	overlap: m.m_firc_part_overlap,
	noise: m.m_firc_part_noise,
	reaches: m.m_firc_part_reaches,
	times: m.m_firc_part_times,
	pad: m.m_firc_part_pad,
	frag: m.m_firc_part_frag,
	fragback: m.m_firc_part_frag,
	reverse: m.m_firc_part_reverse,
	hostlast: m.m_firc_part_hostlast,
	syndata: m.m_firc_part_syn,
	syncopy: m.m_firc_part_syn,
	ackhide: m.m_firc_part_syn,
	window: m.m_firc_part_window,
	warm: m.m_firc_part_warm,
	urgent: m.m_firc_part_urgent,
};

/** Что способ делает, по составу: «Подделка + разбивка». Свой приём (`raw`) называется функцией zapret2. */
export function partWords(parts: StrategyPart[] | undefined): string {
	const words = [...new Set((parts ?? []).map((p) => PARTS[p.kind]?.() ?? p.arg ?? p.kind))];
	const text = words.join(' + ');
	return text.charAt(0).toUpperCase() + text.slice(1);
}

/** Как называть ведущий способ имени: свой — по имени, встроенный — по составу. */
export function wordsOf(id: string, strategies: Strategy[]): string {
	const row = strategies.find((s) => s.id === id);
	return (row?.kind !== 'user' && partWords(row?.parts)) || wayName(id);
}
