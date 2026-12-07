// Чистая логика маршрутов (эндпоинтов) VLESS: общая для списка маршрутов и
// окна их настройки в карточке сервера.
import { m } from '$lib/i18n';
import type { XHTTPPreset, XHTTPTuning, XrayEndpointConfig } from '$lib/types';

export type EndpointScheme = 'cdn' | 'keendns_public' | 'keendns_cloud' | 'reality';

/** Хост из dest REALITY (`host:port`, допускает схему и путь). */
export function realityDestHost(d?: string): string {
	const v = (d || '').trim().replace(/^https?:\/\//, '').replace(/\/.*$/, '');
	const idx = v.lastIndexOf(':');
	return idx > 0 ? v.slice(0, idx) : v;
}

export function isKeenDNSHost(domain?: string): boolean {
	const d = (domain || '').trim().toLowerCase();
	return d.includes('.crazedns.') || d.includes('.keenetic.') || d.includes('.netcraze.');
}

export function defaultXHTTPMode(domain?: string, connectionWay?: string): 'stream-one' | 'packet-up' {
	if (isKeenDNSHost(domain) || (connectionWay || '').trim().toLowerCase() === 'direct') {
		return 'stream-one';
	}
	return 'packet-up';
}

/**
 * Xray-core и sing-box допускают uplinkHTTPMethod=GET только для packet-up.
 * При переключении на stream-one / stream-up / auto меняет GET (или пресет cdn_get) на POST.
 */
/** Режим при смене схемы маршрута: меняется только при переходе CDN ↔ прямой
 *  (KeenDNS/IP); повторный клик по той же схеме явный выбор не трогает. */
export function modeOnSchemeSwitch(mode: string | undefined, fromWay: string | undefined, toWay: string): string | undefined {
	if (mode === 'finiteproto' || fromWay === toWay) return mode;
	if (toWay === 'direct') return 'stream-one';
	return mode === 'stream-one' ? 'packet-up' : mode;
}

export function coerceXHTTPTuningForMode(ep: XrayEndpointConfig): void {
	const mode = (ep.mode || defaultXHTTPMode(ep.public_domain, ep.connection_way)).trim().toLowerCase();
	if (mode === 'packet-up' || mode === 'finiteproto') return;
	if ((ep.uplink_method || '').toUpperCase() === 'GET') {
		ep.uplink_method = 'POST';
	}
	if (ep.xhttp_tuning && (ep.xhttp_tuning.uplink_method === 'GET' || ep.xhttp_tuning.preset === 'cdn_get')) {
		if (ep.xhttp_tuning.preset === 'cdn_get') {
			ep.xhttp_tuning = createDefaultTuning('live_low_latency');
		} else {
			ep.xhttp_tuning.uplink_method = 'POST';
		}
		ep.uplink_method = 'POST';
	}
}

/** Эффективные режим, пресет и uplink-метод маршрута для отображения (синхронизировано с BuildShareLinks). */
export function effectiveXHTTPDisplay(
	ep: XrayEndpointConfig,
	fallbackTuning?: XHTTPTuning | null,
	fallbackMethod = 'POST'
): { mode: string; preset: XHTTPPreset | string | undefined; uplinkMethod: string } {
	const mode = (ep.mode || defaultXHTTPMode(ep.public_domain, ep.connection_way)).trim() || 'packet-up';
	const modeLower = mode.toLowerCase();
	const rawPreset = ep.xhttp_tuning?.preset || fallbackTuning?.preset;
	const rawMethod = ep.xhttp_tuning?.uplink_method || ep.uplink_method || fallbackMethod;
	if (modeLower === 'packet-up' || modeLower === 'finiteproto') {
		return { mode, preset: rawPreset, uplinkMethod: rawMethod };
	}
	const preset = rawPreset === 'cdn_get' ? 'live_low_latency' : rawPreset;
	const uplinkMethod = rawMethod.toUpperCase() === 'GET' ? 'POST' : rawMethod;
	return { mode, preset, uplinkMethod };
}

export function getEndpointScheme(ep: XrayEndpointConfig): Exclude<EndpointScheme, 'reality'> {
	if (ep.connection_way === 'external_https') return 'cdn';
	if (ep.origin_type === 'cloud_address') return 'keendns_cloud';
	return 'keendns_public';
}

/** Подпись и класс бейджа схемы — вычисляется при показе, следует за языком. */
export function getEndpointBadge(ep: XrayEndpointConfig): { label: string; cls: string } {
	if (ep.connection_way === 'external_https') {
		return { label: m.servers_xray_scheme_cdn(), cls: 'badge-info' };
	}
	if (ep.origin_type === 'cloud_address') {
		return { label: m.servers_xray_scheme_keendns_cloud(), cls: 'badge-purple' };
	}
	return { label: m.servers_xray_scheme_keendns_public(), cls: 'badge-success' };
}

export function createDefaultTuning(preset: XHTTPPreset = 'live_low_latency'): XHTTPTuning {
	return {
		preset,
		uplink_method: preset === 'cdn_get' ? 'GET' : 'POST',
		min_posts_interval_ms: preset === 'cdn_get' ? '5-10' : '',
		max_buffered_posts: preset === 'cdn_get' ? 200 : 1000,
		sc_max_each_post_bytes: preset === 'cdn_get' ? 65536 : 1000000,
		stream_up_server_secs: preset === 'live_low_latency' ? '' : '20-80',
		stream_path_suffix: '',
		enable_xmux: preset === 'balanced',
		x_padding_bytes: '100-500',
		x_padding_header: 'Referer',
		x_padding_placement: 'queryInHeader',
		x_padding_key: '_dc',
		x_padding_method: 'tokenish',
		x_padding_obfs_mode: true,
		session_placement: 'query',
		session_key: 'sid',
		seq_placement: 'query',
		seq_key: 'page',
		fp_chunk_bytes: 131072,
		fp_max_ways: 1,
	};
}
