// Строки таблицы «Опубликовано в интернете» — из того, что фронт уже
// получает: точки входа VLESS (конфиг + Reality) и адреса Telegram
// (конфиг + статус). Отдельной проверки нет: итог последней — из стора.
import type { TgWebProxyConfig, TgWebProxyStatus, XrayConfig, XrayStatus } from '$lib/types';
import type { XrayRealityState } from '$lib/types/xray';
import type { VerificationReport } from '$lib/types/serverWizard';
import type { ServerVerificationState } from '$lib/stores/serverVerification';
import { EXTERNAL_ACCESS_LABELS } from '../external-access/connectionLabels';
import { endpointSchemeLabel, getEndpointScheme } from '../xrayEndpointModel';
import { editableEndpoints } from '../telegram-proxy/tgProxyModel';
import {
	canDeleteVlessEndpoint,
	hasVlessReality,
	VLESS_REALITY_KEY,
	type VlessEndpointTarget,
} from '../vless/vlessData';

/** ok — работает; off — выключено; warn — включено, но не работает. */
export type PublishedState = 'ok' | 'off' | 'warn';

export interface PublishedRow {
	key: string;
	/** host:port для клиента; null — адрес неизвестен. */
	address: string | null;
	service: 'vless' | 'telegram';
	method: string;
	state: PublishedState;
	/** Итог последней проверки сервиса; null — не проверяли. */
	check: VerificationReport['overall_status'] | null;
	/** Что открыть по «Изменить»: окно точки входа VLESS или настройки Telegram. */
	target: { kind: 'vless'; endpoint: VlessEndpointTarget } | { kind: 'telegram' };
	deletable: boolean;
}

export interface PublishedInput {
	xrayStatus: XrayStatus | null;
	xrayConfig: XrayConfig | null;
	reality: XrayRealityState | null;
	tgStatus: TgWebProxyStatus | null;
	tgConfig: TgWebProxyConfig | null;
	verification: ServerVerificationState;
}

/** Выключено — off; включено и работает — ok; включено, но не работает: сервер выключен пользователем — off, иначе warn. */
function stateOf(on: boolean, running: boolean, serverEnabled: boolean): PublishedState {
	if (!on) return 'off';
	if (running) return 'ok';
	return serverEnabled ? 'warn' : 'off';
}

function vlessRows(i: PublishedInput): PublishedRow[] {
	const st = i.xrayStatus;
	const cfg = i.xrayConfig;
	if (!st?.installed || !cfg) return [];
	const endpoints = cfg.endpoints ?? [];
	const check = i.verification.xray?.overall_status ?? null;
	// running — «демон XHTTP или Reality»; точкам XHTTP нужен сам демон, его pid есть только у живого.
	const xhttpUp = st.running && Boolean(st.pid);
	const rows: PublishedRow[] = endpoints.map((ep) => ({
		key: `vless:${ep.id}`,
		address: `${ep.public_domain}:${ep.public_port || cfg.public_port || 443}`,
		service: 'vless',
		method: endpointSchemeLabel(getEndpointScheme(ep)),
		state: stateOf(ep.enabled, xhttpUp, cfg.enabled),
		check,
		target: { kind: 'vless', endpoint: { kind: 'endpoint', endpoint: ep } },
		deletable: canDeleteVlessEndpoint(ep.id, endpoints, i.reality),
	}));
	const rs = i.reality;
	if (rs && hasVlessReality(rs)) {
		const host = rs.settings.public_host || rs.network?.public_host || '';
		rows.push({
			key: `vless:${VLESS_REALITY_KEY}`,
			address: host ? `${host}:${rs.settings.port}` : null,
			service: 'vless',
			method: endpointSchemeLabel('reality'),
			state: stateOf(Boolean(rs.settings.enabled), rs.runtime.running, cfg.enabled),
			check,
			target: { kind: 'vless', endpoint: { kind: 'reality' } },
			deletable: canDeleteVlessEndpoint(VLESS_REALITY_KEY, endpoints, rs),
		});
	}
	return rows;
}

function telegramRows(i: PublishedInput): PublishedRow[] {
	const st = i.tgStatus;
	const cfg = i.tgConfig;
	if (!st?.installed || !cfg) return [];
	const scenario = cfg.scenario || 'dual';
	const check = i.verification.tgwebproxy?.overall_status ?? null;
	const base = { service: 'telegram', check, target: { kind: 'telegram' }, deletable: false } as const;
	const rows: PublishedRow[] = [];
	const host = cfg.direct_host?.trim();
	if ((scenario === 'dual' || scenario === 'direct_fake_tls') && host) {
		rows.push({
			...base,
			key: 'tg:mtproto',
			address: `${host}:${cfg.direct_port || 8443}`,
			method: EXTERNAL_ACCESS_LABELS.telegramMtproto,
			state: stateOf(cfg.enabled, Boolean(st.direct_online), cfg.enabled),
		});
	}
	if (scenario === 'dual' || scenario === 'cdn_http') {
		for (const ep of editableEndpoints(cfg)) {
			const hostname = ep.hostname.trim();
			if (!hostname) continue;
			rows.push({
				...base,
				key: `tg:web:${ep.id}`,
				address: hostname,
				method: EXTERNAL_ACCESS_LABELS.telegramWeb,
				state: stateOf(cfg.enabled && ep.enabled, Boolean(st.webproxy_online), cfg.enabled),
			});
		}
	}
	return rows;
}

export function buildPublishedRows(input: PublishedInput): PublishedRow[] {
	return [...vlessRows(input), ...telegramRows(input)];
}
