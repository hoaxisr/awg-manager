// Слова о PhobosWG: причины по `reasonCode`, отказы импорта и сохранения. Текст сервера человеку не идёт —
// только под «Подробности».
import { ApiError } from '$lib/api/core';
import type { StatusDotVariant } from '$lib/components/ui';
import { m } from '$lib/i18n';
import { reasonText } from '$lib/utils/failure';
import type { RowState } from './api';

const CAUSES: Record<string, () => string> = {
	'phobos.download_failed': m.m_phobos_cause_download_failed,
	'phobos.download_timeout': m.m_phobos_cause_download_timeout,
	'phobos.download_cert': m.m_phobos_cause_download_cert,
	'phobos.hash_mismatch': m.m_phobos_cause_hash_mismatch,
	'phobos.loader_failed': m.m_phobos_cause_loader_failed,
	'phobos.no_space': m.m_phobos_cause_no_space,
	'phobos.engine_damaged': m.m_phobos_cause_engine_damaged,
	'phobos.engine_save_failed': m.m_phobos_cause_engine_save_failed,
	'phobos.no_build': m.m_phobos_cause_no_build,
	'phobos.start_failed': m.m_phobos_cause_start_failed,
	'phobos.engine_crashed': m.m_phobos_cause_engine_crashed,
	'phobos.port_busy': m.m_phobos_cause_port_busy,
	'phobos.key_invalid': m.m_phobos_cause_key_invalid,
	'phobos.params_missing': m.m_phobos_cause_params_missing,
	'phobos.no_address': m.m_phobos_cause_no_address,
};

/** Причина словами; незнакомый код новой сборки — общий текст, не пусто. */
export const causeText = (code: string | null | undefined): string =>
	(code && Object.hasOwn(CAUSES, code) ? CAUSES[code] : m.m_phobos_cause_unknown)();

export interface Trouble {
	text: () => string;
	tone: StatusDotVariant;
}

const TROUBLES: Partial<Record<RowState | 'component', Trouble>> = {
	component: { text: m.m_phobos_state_broken, tone: 'error' },
	error: { text: m.tunnel_state_error, tone: 'error' },
	no_address: { text: m.m_phobos_state_no_address, tone: 'error' },
	no_params: { text: m.m_phobos_state_no_params, tone: 'error' },
	no_engine: { text: m.m_phobos_state_no_engine, tone: 'warning' },
};

/** Работает, запускается и выключен — это говорит ядро. */
export const trouble = (state: RowState | 'component'): Trouble | null => TROUBLES[state] ?? null;

const IMPORT: Record<string, (e: ApiError) => string> = {
	'phobos.link_invalid': m.m_phobos_import_link_invalid,
	'phobos.link_http': m.m_phobos_import_link_http,
	'phobos.link_internal': m.m_phobos_import_link_internal,
	'phobos.link_expired': m.m_phobos_import_link_expired,
	'phobos.package_invalid': m.m_phobos_import_package_invalid,
	'phobos.config_invalid': m.m_phobos_import_config_invalid,
	'phobos.socks5_unsupported': m.m_phobos_import_socks5,
};

/** Отказ импорта. `host` — панель из вставленной команды. */
export function importError(e: unknown, host: string): string {
	if (!(e instanceof ApiError)) return m.tunnel_new_add_unknown();
	// Туннель уже создан, а параметры не записались (B29).
	if (e.details?.tunnel) return m.m_phobos_import_no_params();
	if (e.code === 'phobos.panel_unreachable') return m.m_phobos_import_unreachable({ host });
	return Object.hasOwn(IMPORT, e.code) ? IMPORT[e.code](e) : reasonText(e);
}

const CERT: Record<string, (p: { host: string }) => string> = {
	unknown_issuer: m.m_phobos_cert_unknown_issuer,
	name_mismatch: m.m_phobos_cert_name_mismatch,
	expired: m.m_phobos_cert_expired,
	not_yet_valid: m.m_phobos_cert_not_yet_valid,
};

export const certText = (reason: string, host: string): string =>
	(Object.hasOwn(CERT, reason) ? CERT[reason] : m.m_phobos_cert_other)({ host });
