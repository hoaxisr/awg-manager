// Прокси рядом с туннелями: один список «куда можно отправить», где прокси — запись с ключом участника
// (`memberKey`), а выключенный — `enabled: false`.
import type { CoreTunnel } from './api';
import { memberKey } from './model';
import type { Proxy } from './proxy/api';

/** `null`, пока не получен любой из двух списков: по половине не сказать, что чего-то нет. */
export function withProxies(tunnels: CoreTunnel[] | null, proxies: Proxy[] | null): CoreTunnel[] | null {
	if (!tunnels || !proxies) return null;
	return [
		...tunnels,
		...proxies.map((p): CoreTunnel => ({ id: memberKey({ proxy: p.id }), name: p.title, enabled: p.enabled, state: 'running' })),
	];
}
