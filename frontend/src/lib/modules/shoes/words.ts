// Слова, общие для таблиц и окон экрана маршрутизации.
import { m } from '$lib/i18n';
import { formatMs } from '$lib/utils/format';
import type { CoreTunnel, Group, Model, ShoesState } from './api';
import type { DropdownOption, StatusDotVariant } from '$lib/components/ui';
import type { Parsed, Place, ProblemKind } from './model';
import { kindOf, type MemberKind } from './model';
import { inSections } from './targets';
import { ifaceNote, titleOf, tunnelIds, tunnelName, tunnelUse, type TunnelUse } from './view';

const LABELS: Partial<Record<TunnelUse, (x: { name: string }) => string>> = {
	starting: m.m_shoes_target_starting,
	stopped: m.m_shoes_target_stopped,
	failed: m.m_shoes_target_failed,
	deleted: m.m_shoes_target_deleted,
	off: m.m_shoes_target_off,
};

/** Задержка по замеру движка; пусто — замера нет. */
export const delayText = (ms: number | null) => (ms === null ? '' : formatMs(ms));

/** О туннеле, через который сейчас не пройти; о работающем и неизвестном говорить нечего. */
const TUNNEL_NOTES: Partial<Record<TunnelUse, () => string>> = {
	starting: m.m_shoes_tunnel_starting,
	stopped: m.m_shoes_tunnel_stopped,
	failed: m.m_shoes_tunnel_failed,
	deleted: m.m_shoes_tunnel_deleted,
};

/** То же о прокси: он бывает только выключен или удалён. */
const PROXY_NOTES: Partial<Record<TunnelUse, () => string>> = {
	off: m.m_shoes_proxy_off,
	deleted: m.m_shoes_proxy_deleted,
};

/** И о подключении роутера: включают и чинят его там же. */
const IFACE_NOTES: Partial<Record<TunnelUse, () => string>> = {
	starting: m.m_shoes_iface_starting,
	stopped: m.m_shoes_iface_stopped,
	failed: m.m_shoes_iface_failed,
	deleted: m.m_shoes_iface_deleted,
};

const NOTES: Record<MemberKind, Partial<Record<TunnelUse, () => string>>> = { tunnel: TUNNEL_NOTES, iface: IFACE_NOTES, proxy: PROXY_NOTES };

export const useNote = (use: TunnelUse, id: string) => NOTES[kindOf(id)][use]?.();

/** Точка у туннеля; о неизвестном её нет. */
export const USE_DOTS: Partial<Record<TunnelUse, StatusDotVariant>> = {
	ok: 'success',
	starting: 'warning',
	stopped: 'error',
	failed: 'error',
	deleted: 'error',
	off: 'muted',
};

/** Туннель в выборе: имя, а у неработающего — и почему. */
export function tunnelLabel(id: string, s: ShoesState | null, tunnels: CoreTunnel[] | null): string {
	const name = tunnelName(id, tunnels);
	const use = tunnelUse(id, s, tunnels);
	if (kindOf(id) !== 'iface') return LABELS[use]?.({ name }) ?? name;
	const note = useNote(use, id);
	return note ? `${name} (${note})` : name;
}

export const KINDS: Record<Group['kind'], () => string> = {
	selector: m.m_shoes_kind_selector,
	urlTest: m.m_shoes_kind_url_test,
	fallback: m.m_shoes_kind_fallback,
};

/** Как часто обновлять список; `1d` стоит и у списка, где не задано ничего. */
export const INTERVALS: Record<string, () => string> = {
	'6h': m.m_shoes_interval_6h,
	'12h': m.m_shoes_interval_12h,
	'1d': m.m_shoes_interval_1d,
	'7d': m.m_shoes_interval_7d,
};

/** Заданное не здесь — как есть. */
export function intervalText(interval: string | null): string {
	return INTERVALS[interval ?? '1d']?.() ?? interval ?? '';
}

/** «правила 1, 3»: номера строк черновика, с единицы. */
export function rulesText(rows: number[]): string {
	return m.m_shoes_rules_numbered({ count: rows.length, rules: rows.map((i) => i + 1).join(', ') });
}

/** Где используют группу или прокси: «правила 1, 3, «Быстрые», «Всё остальное»». */
export function placesText(model: Model, used: { rules: number[]; groups?: string[]; fallback: boolean }): string {
	const quoted = (name: string) => m.m_shoes_quoted({ name });
	return [
		...(used.rules.length > 0 ? [rulesText(used.rules)] : []),
		...(used.groups ?? []).map((tag) => quoted(titleOf(model.groups.find((g) => g.tag === tag) ?? { tag }))),
		...(used.fallback ? [quoted(m.m_shoes_rule_rest())] : []),
	].join(', ');
}

/** Место в черновике: «Правило 2», «Список «Реклама»»; пусто — места нет. */
export function placeText({ section, index = -1 }: Place, model: Model): string {
	if (section === 'model') return '';
	if (section === 'settings') return m.m_shoes_settings_title();
	if (section === 'rules') return index < 0 ? m.m_shoes_rule_rest() : m.m_shoes_place_rule({ rule: index + 1 });
	const item = (section === 'groups' ? model.groups : model.ruleSets)[index];
	if (!item) return '';
	return section === 'groups' ? m.m_shoes_place_group({ title: titleOf(item) }) : m.m_shoes_place_list({ title: titleOf(item) });
}

/** Что не даст сохранить — теми же словами, что и отказ модуля. */
export const PROBLEMS: Record<ProblemKind, () => string> = {
	emptyRule: m.m_shoes_field_rule_empty,
	noTarget: m.m_shoes_field_target,
	noMembers: m.m_shoes_field_group,
	noUrl: m.m_shoes_field_list,
	shortInterval: m.m_shoes_field_interval,
	noDns: m.dns_bad_address,
	dnsIpv6: m.dns_bad_ipv6,
	noPool: m.m_shoes_field_pool,
};

/** Столько ошибок поля называем сами, остальные — числом. */
const SHOWN = 3;

export function fieldErrors(errors: Parsed['errors'], line: (e: Parsed['errors'][number]) => string): string | undefined {
	if (errors.length === 0) return undefined;
	const more = errors.length - SHOWN;
	return errors.slice(0, SHOWN).map((e) => line(e)).join('; ') + (more > 0 ? ` ${m.m_shoes_and_more({ count: more })}` : '');
}

/** Туннели и подключения роутера для выбора, по разделам. */
export function exitOptions(ids: string[], s: ShoesState | null, tunnels: CoreTunnel[] | null): DropdownOption[] {
	const exits = inSections(ids.filter((id) => kindOf(id) !== 'proxy'));
	return exits.map(({ id, section }) => ({ value: id, label: tunnelLabel(id, s, tunnels), description: ifaceNote(id, tunnels), group: section }));
}

/** Через что скачивать список: пусто — напрямую. `via` — уже выбранный: остаётся, даже если туннель удалён. */
export function viaOptions(model: Model, s: ShoesState | null, tunnels: CoreTunnel[] | null, via: string | null): DropdownOption[] {
	return [
		{ value: '', label: m.m_shoes_target_direct() },
		// Список через прокси не скачивается.
		...exitOptions(tunnelIds(model, tunnels, via ? [via] : []), s, tunnels),
	];
}
