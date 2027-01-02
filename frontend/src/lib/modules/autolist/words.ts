// Слова страницы «Автосписок»: что случилось с сайтом, чьё устройство, куда отправляем и почему не принято.
import { ApiError } from '$lib/api/core';
import type { Target } from '$lib/components/routing/shoesRule';
import { choiceOption, exitChoices, ownMember, tunnelName, type Choice } from '$lib/components/routing/shoesTargets';
import { locale, m } from '$lib/i18n';
import { failureText } from '$lib/utils/failure';
import { siteText } from '$lib/utils/hostName';
import type { Device, Site, State, Way } from './api';

const CAUSES: Record<string, () => string> = {
	none: m.m_autolist_cause_none,
	silent: m.m_autolist_cause_silent,
	reset: m.m_autolist_cause_reset,
	freeze: m.m_autolist_cause_freeze,
};

/** Причина новой сборки модуля, которой здесь ещё нет, остаётся без слов. */
export const causeText = ({ cause }: Site): string => (Object.hasOwn(CAUSES, cause) ? CAUSES[cause]() : m.m_autolist_cause_other());

export const deviceText = ({ name, mac }: Device): string => name || mac;

/** «0,3 с»: меньше десятой не пишем. */
export const secondsText = (ms: number): string =>
	m.m_autolist_seconds({ count: Math.max(ms / 1000, 0.1).toLocaleString(locale.current, { maximumFractionDigits: 1 }) });

export const exitText = (exit: NonNullable<State['exit']>): string => (typeof exit === 'string' ? exit : exit[locale.current === 'ru' ? 'ru' : 'en']);

/** Всё, куда можно отправить: своё же направление остаётся, даже если его туннель удалён. */
export function exits({ target, groups, tunnels }: Way): Choice[] {
	const own = target && ownMember(target);
	const ids = tunnels.map((t) => t.id);
	return exitChoices(groups, own && !ids.includes(own) ? [...ids, own] : ids);
}

export const exitOptions = (way: Way) => exits(way).map((c) => choiceOption(c, way, null, way.tunnels));

/** Отправить можно только в подключение самого роутера: ни туннеля, ни прокси, ни группы нет. */
export const noExits = (way: Way): boolean => exits(way).every((c) => c.kind === 'iface');

function nameOf(target: Target, { groups, tunnels }: Way): string | null {
	const own = ownMember(target);
	if (own) return tunnelName(own, tunnels);
	if (typeof target !== 'object' || !('group' in target)) return null;
	return groups.find((g) => g.tag === target.group)?.title || target.group || null;
}

export const wayText = (way: Way): string | null => way.target && nameOf(way.target, way);

/** Название выхода внутри фразы; неизвестный — «туннель». */
export const through = (exit: string | null): string => (exit ? m.m_autolist_quoted({ name: exit }) : m.m_autolist_exit_any());

/** Почему действие со списком не принято; `full` — какой список при этом полон. */
export function refusal(action: string, e: unknown, full: 'added' | 'hidden'): string {
	if (!(e instanceof ApiError)) return failureText(action, e);
	const { domain, limit } = (e.details ?? {}) as { domain?: string; limit?: number };
	if (e.code === 'autolist.bad_domain' && domain) return m.m_autolist_bad_domain({ domain: siteText(domain) });
	if (e.code !== 'autolist.full' || !limit) return failureText(action, e);
	return full === 'added' ? m.m_autolist_full_added({ limit }) : m.m_autolist_full_hidden({ limit });
}
