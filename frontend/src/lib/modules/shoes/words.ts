// Слова, общие для таблиц и окон экрана маршрутизации.
import { m } from '$lib/i18n';
import { formatMs } from '$lib/utils/format';
import type { CoreTunnel, Group, Model, ShoesState } from './api';
import type { DropdownOption, StatusDotVariant } from '$lib/components/ui';
import type { Parsed, Place, ProblemKind } from './model';
import { titleOf, tunnelIds, tunnelName, tunnelUse, type TunnelUse } from './view';

const LABELS: Partial<Record<TunnelUse, (x: { name: string }) => string>> = {
	starting: m.m_shoes_target_starting,
	stopped: m.m_shoes_target_stopped,
	failed: m.m_shoes_target_failed,
	deleted: m.m_shoes_target_deleted,
};

/** Задержка по замеру движка; пусто — замера нет. */
export const delayText = (ms: number | null) => (ms === null ? '' : formatMs(ms));

/** О туннеле, через который сейчас не пройти; о работающем и неизвестном говорить нечего. */
export const USE_NOTES: Partial<Record<TunnelUse, () => string>> = {
	starting: m.m_shoes_tunnel_starting,
	stopped: m.m_shoes_tunnel_stopped,
	failed: m.m_shoes_tunnel_failed,
	deleted: m.m_shoes_tunnel_deleted,
};

/** Точка у туннеля; о неизвестном её нет. */
export const USE_DOTS: Partial<Record<TunnelUse, StatusDotVariant>> = {
	ok: 'success',
	starting: 'warning',
	stopped: 'error',
	failed: 'error',
	deleted: 'error',
};

/** Туннель в выборе: имя, а у неработающего — и почему. */
export function tunnelLabel(id: string, s: ShoesState | null, tunnels: CoreTunnel[] | null): string {
	const name = tunnelName(id, tunnels);
	return LABELS[tunnelUse(id, s, tunnels)]?.({ name }) ?? name;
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

/** Место в черновике: «Правило 2», «Список «Реклама»»; пусто — места нет. */
export function placeText({ section, index = -1 }: Place, model: Model): string {
	if (section === 'model') return '';
	if (section === 'advanced') return m.m_shoes_place_advanced();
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
	noDns: m.m_shoes_field_dns,
	dnsIpv6: m.m_shoes_field_dns_ipv6,
	noPool: m.m_shoes_field_pool,
};

/** Столько ошибок поля называем сами, остальные — числом. */
const SHOWN = 3;

export function fieldErrors(errors: Parsed['errors'], line: (e: Parsed['errors'][number]) => string): string | undefined {
	if (errors.length === 0) return undefined;
	const more = errors.length - SHOWN;
	return errors.slice(0, SHOWN).map((e) => line(e)).join('; ') + (more > 0 ? ` ${m.m_shoes_and_more({ count: more })}` : '');
}

/** Через что скачивать список: пусто — напрямую. `via` — уже выбранный: остаётся, даже если туннель удалён. */
export function viaOptions(model: Model, s: ShoesState | null, tunnels: CoreTunnel[] | null, via: string | null): DropdownOption[] {
	return [
		{ value: '', label: m.m_shoes_target_direct() },
		...tunnelIds(model, tunnels, via ? [via] : []).map((id) => ({
			value: id,
			label: tunnelLabel(id, s, tunnels),
			group: m.m_shoes_target_tunnels(),
		})),
	];
}
