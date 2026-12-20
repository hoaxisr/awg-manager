// Данные страницы VLESS, которых нет в IngressData: конфиг, XHTTP-тюнинг,
// разведка мастера (выходы, KeenDNS) и Reality. Запись конфига — всегда поверх
// свежего чтения: PUT заменяет конфиг целиком, и отправка снимка с открытия
// окна откатила бы чужую правку, сделанную, пока окно было открыто.
import { api } from '$lib/api/client';
import type { XrayConfig, XrayEndpointConfig, XHTTPTuning } from '$lib/types';
import type { XrayRealityState } from '$lib/types/xray';
import type { EgressOption, KeenDNSDiscovery } from '$lib/types/serverWizard';

/** Всё, что нужно окну точки входа (и странице «Внешний доступ»). */
export interface VlessEndpointContext {
	config: XrayConfig;
	endpoints: XrayEndpointConfig[];
	tuning: XHTTPTuning | null;
	keendnsDiscovery: KeenDNSDiscovery | null;
	realityState: XrayRealityState | null;
}

/** Что открыть в окне точки входа. Reality один и в списке точек не лежит. */
export type VlessEndpointTarget =
	| { kind: 'new' }
	| { kind: 'endpoint'; endpoint: XrayEndpointConfig }
	| { kind: 'reality' };

export interface VlessData {
	context: VlessEndpointContext;
	egressOptions: EgressOption[];
}

/** Конфиг обязателен (его сбой — ошибка загрузки); остальное — по возможности, как раньше. */
export async function loadVlessData(): Promise<VlessData> {
	const [config, tuning, caps, realityState] = await Promise.all([
		api.getXrayServerConfig(),
		api.getXrayTuning().catch(() => null),
		api.getWizardCapabilities('xray').catch(() => null),
		api.getXrayReality(false).catch(() => null),
	]);
	return {
		context: {
			config,
			endpoints: config.endpoints ?? [],
			tuning,
			keendnsDiscovery: caps?.keendns ?? null,
			realityState,
		},
		egressOptions: caps?.egress_options ? [...caps.egress_options] : [],
	};
}

/** Ключ строки прямого Reality в таблицах точек входа: в списке точек его нет. */
export const VLESS_REALITY_KEY = 'reality';

/** Reality настроен (есть ключ) или включён — у него есть строка. */
export function hasVlessReality(rs: XrayRealityState | null): boolean {
	return Boolean(rs?.settings?.public_key || rs?.settings?.enabled);
}

/**
 * Последнюю точку входа и последнюю включённую удалить нельзя: сервер
 * остался бы без рабочего адреса.
 */
export function canDeleteVlessEndpoint(
	key: string,
	endpoints: XrayEndpointConfig[],
	realityState: XrayRealityState | null,
): boolean {
	const realityOn = Boolean(realityState?.settings?.enabled);
	const total = endpoints.length + (hasVlessReality(realityState) ? 1 : 0);
	const enabled = endpoints.filter((e) => e.enabled).length + (realityOn ? 1 : 0);
	const on = key === VLESS_REALITY_KEY ? realityOn : Boolean(endpoints.find((e) => e.id === key)?.enabled);
	return total > 1 && !(on && enabled <= 1);
}

/** Удалить точку входа поверх свежего конфига; Reality — сбросом его настроек. */
export async function removeVlessEndpoint(key: string): Promise<void> {
	if (key === VLESS_REALITY_KEY) await api.updateXrayReality({ reset: true });
	else await writeVlessEndpoints((list) => list.filter((e) => e.id !== key));
}

/** Записать поля конфига поверх свежего чтения. */
export async function writeVlessConfig(patch: Partial<XrayConfig>): Promise<XrayConfig> {
	const fresh = await api.getXrayServerConfig();
	return api.updateXrayServerConfig({ ...fresh, ...patch });
}

/** Править список точек входа свежего конфига. */
export async function writeVlessEndpoints(
	edit: (list: XrayEndpointConfig[]) => XrayEndpointConfig[],
): Promise<XrayConfig> {
	const fresh = await api.getXrayServerConfig();
	return api.updateXrayServerConfig({ ...fresh, endpoints: edit([...(fresh.endpoints ?? [])]) });
}
