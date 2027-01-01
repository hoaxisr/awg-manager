// Коды модуля о прокси → слова панели. Английский `message` модуля в тексты не идёт.
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import type { Model } from '../api';
import { errorText } from '../errors';
import { placesText } from '../words';
import type { Note, Preview, Reason, UsedIn } from './api';

/** Свои слова — о том, чего нет на странице маршрутизации; остальное говорит `errorText`. */
const TEXTS: Record<string, (details: Record<string, unknown>) => string> = {
	'shoes.no_proxy': () => m.m_shoes_proxy_error_gone(),
	'shoes.no_source': () => m.m_shoes_proxy_error_no_source(),
	'shoes.no_node': () => m.m_shoes_proxy_error_no_node(),
	'shoes.node_unused': () => m.m_shoes_proxy_error_node_unused(),
	'shoes.invalid_proxy': ({ field }) =>
		field === 'title'
			? m.m_shoes_field_title()
			: field === 'icon'
				? m.m_shoes_field_icon()
				: field === 'uplink'
					? m.m_shoes_proxy_error_uplink()
					: m.m_shoes_error_not_saved(),
	'shoes.invalid_source': () => m.m_shoes_proxy_error_invalid_source(),
	'shoes.no_links': () => m.m_shoes_proxy_error_no_links(),
	'shoes.sub_https_only': () => m.m_shoes_proxy_error_https_only(),
	'shoes.sub_none_kept': () => m.m_shoes_proxy_error_none_kept(),
	'shoes.too_many_nodes': ({ nodes, limit }) =>
		typeof nodes === 'number' && typeof limit === 'number'
			? m.m_shoes_proxy_error_too_many({ nodes, limit })
			: m.m_shoes_proxy_error_too_many_unknown(),
	'shoes.sub_unavailable': () => m.m_shoes_proxy_error_unavailable(),
	'shoes.sub_tls': () => m.m_shoes_proxy_error_tls(),
	'shoes.sub_clock': () => m.m_shoes_proxy_error_clock(),
	'shoes.sub_status': ({ status }) =>
		typeof status === 'number' ? m.m_shoes_proxy_error_status({ status }) : m.m_shoes_proxy_error_status_unknown(),
	'shoes.sub_format': () => m.m_shoes_proxy_error_format(),
	'shoes.sub_empty': () => m.m_shoes_proxy_error_empty(),
	'shoes.sub_busy': () => m.m_shoes_proxy_error_busy(),
	'shoes.preview_gone': () => m.m_shoes_proxy_error_preview_gone(),
	'shoes.choice_not_kept': () => m.m_shoes_proxy_error_choice_not_kept(),
};

/** `model` — ради названий групп в отказе «прокси занят»; пустая строка — говорить не о чем. */
export function proxyErrorText(e: unknown, model?: Model): string {
	if (!(e instanceof ApiError)) return errorText(e);
	if (e.code === 'shoes.proxy_in_use') {
		const used = e.details as UsedIn | undefined;
		const places = used && model ? placesText(model, used) : '';
		return places ? m.m_shoes_proxy_error_in_use({ places }) : m.m_shoes_proxy_error_in_use_unnamed();
	}
	return TEXTS[e.code]?.(e.details ?? {}) ?? errorText(e);
}

/** Отказ последней загрузки источника: модуль называет только код. */
export function sourceErrorText(code: string): string {
	return proxyErrorText(new ApiError(code, '', 0));
}

const REASONS: Record<Reason, () => string> = {
	protocol: m.m_shoes_proxy_reason_protocol,
	grpc: m.m_shoes_proxy_reason_grpc,
	httpupgrade: m.m_shoes_proxy_reason_httpupgrade,
	http2: m.m_shoes_proxy_reason_http2,
	transport: m.m_shoes_proxy_reason_transport,
	http3: m.m_shoes_proxy_reason_http3,
	header_obfs: m.m_shoes_proxy_reason_header_obfs,
	download_settings: m.m_shoes_proxy_reason_download_settings,
	xhttp_option: m.m_shoes_proxy_reason_xhttp_option,
	finalmask: m.m_shoes_proxy_reason_finalmask,
	security: m.m_shoes_proxy_reason_security,
	flow: m.m_shoes_proxy_reason_flow,
	vision_transport: m.m_shoes_proxy_reason_vision_transport,
	encryption: m.m_shoes_proxy_reason_encryption,
	uuid: m.m_shoes_proxy_reason_uuid,
	cipher: m.m_shoes_proxy_reason_cipher,
	ss_key: m.m_shoes_proxy_reason_ss_key,
	ss_identity: m.m_shoes_proxy_reason_ss_identity,
	plugin: m.m_shoes_proxy_reason_plugin,
	alter_id: m.m_shoes_proxy_reason_alter_id,
	obfs: m.m_shoes_proxy_reason_obfs,
	udp_relay_mode: m.m_shoes_proxy_reason_udp_relay_mode,
	dialer_proxy: m.m_shoes_proxy_reason_dialer_proxy,
	wrapper: m.m_shoes_proxy_reason_wrapper,
	realm: m.m_shoes_proxy_reason_realm,
	client_certificate: m.m_shoes_proxy_reason_client_certificate,
	certificate_name: m.m_shoes_proxy_reason_certificate_name,
	naive_quic: m.m_shoes_proxy_reason_naive_quic,
	bad_link: m.m_shoes_proxy_reason_bad_link,
	fake_range: m.m_shoes_proxy_reason_fake_range,
};

/** Почему движок узел не получит; новый код — общими словами. */
export const reasonText = (reason: Reason) => (REASONS[reason] ?? m.m_shoes_proxy_reason_other)();

const NOTES: Record<Note, () => string> = {
	fp: m.m_shoes_proxy_note_fp,
	upmbps: m.m_shoes_proxy_note_upmbps,
	ech: m.m_shoes_proxy_note_ech,
	congestion_control: m.m_shoes_proxy_note_congestion_control,
	extra_headers: m.m_shoes_proxy_note_extra_headers,
};

/** Что из ссылки не применяется. */
export const noteText = (note: Note) => (NOTES[note] ?? m.m_shoes_proxy_note_other)();

export const STATES: Record<Preview['nodes'][number]['state'], () => string> = {
	in: m.m_shoes_proxy_state_in,
	dropped: m.m_shoes_proxy_state_dropped,
	not_kept: m.m_shoes_proxy_state_not_kept,
};

/** Столько номеров строк называем сами, остальные — числом. */
const SHOWN = 10;

/** Строки вставленного текста, где ссылки не нашлось; у Clash YAML номеров нет. Пусто — пропусков нет. */
export function skippedText({ skipped = 0, skippedLines = [] }: { skipped?: number; skippedLines?: number[] }): string {
	if (skipped === 0) return '';
	const count = m.m_shoes_proxy_skipped({ count: skipped });
	if (skippedLines.length === 0) return count;
	const more = skippedLines.length - SHOWN;
	const lines = skippedLines.slice(0, SHOWN).join(', ') + (more > 0 ? ` ${m.m_shoes_and_more({ count: more })}` : '');
	return `${count}: ${m.m_shoes_proxy_skipped_lines({ lines })}`;
}
