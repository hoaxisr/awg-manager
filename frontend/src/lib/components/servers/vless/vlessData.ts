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

export async function loadVlessEndpointContext(): Promise<VlessEndpointContext> {
	return (await loadVlessData()).context;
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
