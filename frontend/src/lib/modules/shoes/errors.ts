// Коды модуля → слова панели. Английский `message` модуля в тексты не идёт: его показывают в «Подробнее».
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import type { Problem, ShoesState, SilentDns } from './api';
import { fieldPlace, ifaceOf } from './model';
import { mode } from './view';

/** О чтении страницы (`GET`): 404 здесь — модуля нет. У `select` и `delay` 404 — о группе или туннеле. */
export function moduleDown(e: unknown): 'absent' | 'stopped' | null {
	if (!(e instanceof ApiError)) return null;
	if (e.code === 'not_found') return 'absent';
	return e.code === 'module_unavailable' ? 'stopped' : null;
}

/** Имя того, кто держит маршруты: служба вне AWGM или другой движок. */
export function holderName(name: string): string {
	return name === 'firc' ? 'FIRC' : name;
}

const TEXTS: Record<string, () => string> = {
	'shoes.rule_list': m.m_shoes_error_list_unnamed,
	'shoes.config': m.m_shoes_error_config,
	'shoes.refused': m.m_shoes_error_config,
	'shoes.exited': m.m_shoes_error_stopped,
	'shoes.controller': m.m_shoes_error_controller,
	'shoes.ndms': m.m_shoes_error_router,
	'shoes.core': m.m_shoes_error_core,
	'shoes.not_ready': m.m_shoes_error_not_ready,
	'shoes.no_iptables': m.m_shoes_redirect_no_iptables,
	'shoes.right_unavailable': m.m_shoes_error_right,
	'shoes.firc_not_released': m.m_shoes_error_firc_not_released,
	'shoes.firc_outdated': m.m_shoes_error_firc_outdated,
	'shoes.firc_release_failed': m.m_shoes_error_firc_release_failed,
	'shoes.teardown_failed': m.m_shoes_error_teardown,
	'shoes.right_not_freed': m.m_shoes_error_teardown,
	'shoes.not_running': m.m_shoes_error_not_running,
	'shoes.engine_error': m.m_shoes_error_not_running,
	'shoes.choice_not_kept': m.m_shoes_error_choice_not_kept,
	invalid_body: m.m_shoes_error_not_saved,
	body_too_large: m.m_shoes_error_not_saved,
	unavailable: m.m_shoes_error_stopping,
	module_unavailable: m.m_shoes_error_component_down,
	not_found: m.m_shoes_error_component_absent,
	version_mismatch: m.m_shoes_error_version,
};

/** Без слов: выключил сам пользователь; модель на странице устарела — её перечитывают; вход показывает оболочка. */
const SILENT = ['shoes.enable_cancelled', 'shoes.not_selectable', 'auth_required', 'session_expired'];

/** По `fieldPlace`: раздел и поле. */
const FIELDS: Record<string, () => string> = {
	'rules.': m.m_shoes_field_rule_empty,
	'rules.target': m.m_shoes_field_target,
	'rules.domains': m.m_shoes_field_sites,
	'rules.domainSuffixes': m.m_shoes_field_sites,
	'rules.ipCidrs': m.m_shoes_field_nets,
	'rules.sources': m.m_shoes_field_nets,
	'rules.ruleSets': m.m_shoes_field_rule_lists,
	'groups.': m.m_shoes_field_group,
	'groups.members': m.m_shoes_field_members,
	'groups.title': m.m_shoes_field_title,
	'groups.icon': m.m_shoes_field_icon,
	'lists.': m.m_shoes_field_list,
	'lists.title': m.m_shoes_field_title,
	'lists.via': m.m_shoes_field_via,
	'lists.updateInterval': m.m_shoes_field_interval,
	'settings.dnsServers': m.dns_bad_address,
	'settings.fakeIp.ipv4Range': m.m_shoes_field_pool,
	'settings.fakeIp.ipv6Range': m.m_shoes_field_pool,
	'settings.rewrites': m.m_shoes_field_rewrite,
	'settings.rewrites.addresses': m.m_shoes_field_nets,
	'settings.ruleCacheDir': m.m_shoes_field_cache,
};

/** Отказ без своего кода (`internal` и ответы ядра) — по тому, что делали. */
const DURING = {
	enable: m.m_shoes_error_not_enabled,
	disable: m.m_shoes_error_teardown,
	save: m.m_shoes_error_not_saved,
	select: m.m_shoes_error_choice_not_saved,
	delay: m.m_shoes_error_request,
};

/** Слова об отказе запроса; пустая строка — говорить не о чем. */
export function errorText(e: unknown, during?: keyof typeof DURING): string {
	if (!(e instanceof ApiError)) return m.api_network_error();
	if (SILENT.includes(e.code)) return '';
	// Здесь 404 — о группе или туннеле: модель на странице устарела. У остальных — модуля нет.
	if (e.code === 'not_found' && (during === 'select' || during === 'delay')) return '';
	if (e.code === 'bad_response') return m.api_server_error({ status: e.status });
	if (e.code === 'shoes.invalid_model') return invalidText(e.details);
	const text = TEXTS[e.code] ?? (during ? DURING[during] : m.m_shoes_error_request);
	return text();
}

function invalidText(details: Record<string, unknown> | undefined): string {
	if (details?.stage === 'check') return m.m_shoes_error_config();
	const { section, field = '' } = fieldPlace(typeof details?.field === 'string' ? details.field : undefined);
	return (FIELDS[`${section}.${field}`] ?? m.m_shoes_error_not_saved)();
}

/** Причина из состояния: `openList` — тег списка, который стоит открыть; `details` — слова модуля. */
export function lastErrorView(
	s: ShoesState,
	titleOf: (tag: string) => string,
	tunnelName: (id: string) => string,
): { text: string; advice?: string; openList?: string; details: string } | null {
	// Кто держит маршруты, говорит `right`, и сейчас; причина — о прошлой попытке, FIRC мог уже остановиться.
	if (!s.lastError || s.lastError.code === 'shoes.lock_held') return null;
	const { code, message: details, ruleList } = s.lastError;
	if (code === 'shoes.rule_list' && ruleList) {
		return {
			text: m.m_shoes_error_list({ title: titleOf(ruleList.tag) }),
			advice:
				ruleList.via === null
					? m.m_shoes_error_list_try_tunnel()
					: (ifaceOf(ruleList.via) === null ? m.m_shoes_error_list_check_tunnel : m.m_shoes_error_list_check_iface)({ name: tunnelName(ruleList.via) }),
			openList: ruleList.tag,
			details,
		};
	}
	// Уборка бывает и без права: тогда выключать уже нечего.
	if (code === 'shoes.teardown_failed' && !s.right.held) {
		return {
			text: m.m_shoes_error_leftovers(),
			// Модуль повторяет её при изменении туннеля или настроек; пока включить нельзя, другого повода нет.
			advice: mode(s) === 'off' ? m.m_shoes_error_leftovers_toggle() : m.m_shoes_error_leftovers_wait(),
			details,
		};
	}
	return { text: stateText(code, s), details };
}

function stateText(code: string, s: ShoesState): string {
	switch (code) {
		case 'shoes.refused':
			return s.running ? m.m_shoes_error_refused() : m.m_shoes_error_config();
		case 'shoes.exited':
			// Снова отвечает — упал он на новых настройках, и они оставлены: простой перезапуск причину снимает.
			if (s.ready) return m.m_shoes_error_refused();
			return s.running ? m.m_shoes_error_restarted() : m.m_shoes_error_stopped();
		default:
			return (TEXTS[code] ?? m.m_shoes_error_state_unknown)();
	}
}

/** Почему адреса правила идут мимо туннеля. `by` — строка правила «Напрямую» в черновике, с нуля (`warnings`). */
export function unroutedText({ code, by }: { code: string; by?: number | null }): string {
	const n = by == null ? null : by + 1;
	switch (code) {
		case 'defaultRoute':
			return m.m_shoes_unrouted_default_route();
		case 'private':
			return m.m_shoes_unrouted_private();
		case 'dnsServer':
			return m.m_shoes_unrouted_dns_server();
		case 'directOverlap':
			return n === null ? m.m_shoes_unrouted_direct_overlap_unnamed() : m.m_shoes_unrouted_direct_overlap({ by: n });
		case 'afterDirect':
			return n === null ? m.m_shoes_unrouted_after_direct_unnamed() : m.m_shoes_unrouted_after_direct({ by: n });
		case 'source':
			return m.m_shoes_unrouted_source();
		case 'quic':
			return m.m_shoes_unrouted_quic();
		default:
			return m.m_shoes_unrouted_other();
	}
}

/** Почему копии списков не хранятся (`ruleCacheError`). */
export function cacheErrorText(p: Problem, titleOf: (tag: string) => string): string {
	if (p.code === 'noSpace') return m.m_shoes_cache_no_space();
	if (p.code === 'notSaved' && p.list) return m.m_shoes_cache_not_saved({ title: titleOf(p.list) });
	return m.m_shoes_cache_other();
}

const CAUSES: Record<string, () => string> = {
	timed_out: m.m_shoes_cause_timed_out,
	connection_refused: m.m_shoes_cause_refused,
	connection_lost: m.m_shoes_cause_lost,
	network_unreachable: m.m_shoes_cause_no_way,
	host_unreachable: m.m_shoes_cause_no_way,
	address_not_available: m.m_shoes_cause_no_way,
	invalid_data: m.m_shoes_cause_unreadable,
};

/** Какие серверы DNS не отвечают и почему (`silentDns`); о незнакомой причине — без неё. */
export function silentDnsText({ servers, cause }: SilentDns): string {
	const text = servers === 'router' ? m.m_shoes_dns_silent_router() : m.m_shoes_dns_silent();
	const why = CAUSES[cause]?.();
	return why ? `${text}: ${why}` : text;
}

/** Почему маршруты не такие, как нужно (`routesError`). */
export function routesErrorText({ code }: Problem): string {
	switch (code) {
		case 'notAdded':
			return m.m_shoes_routes_not_added();
		case 'notRemoved':
			return m.m_shoes_routes_not_removed();
		case 'notRecorded':
			return m.m_shoes_routes_not_recorded();
		default:
			return m.m_shoes_routes_other();
	}
}
