import type { ModuleTunnel } from '$lib/api/moduleTunnels';
import type { TunnelCheck } from '$lib/api/tunnels';

export const guestCheck = (over: Partial<TunnelCheck> = {}): TunnelCheck => ({
	settings: { enabled: true, method: 'http', target: '', intervalSec: 60, failThreshold: 3, excludeColos: [] },
	state: 'paused',
	fails: 0,
	target: 'http://check.test/',
	...over,
});

/** Туннель компонента для списка: работает, проверка ещё на паузе. */
export const moduleTunnel = (over: Partial<ModuleTunnel> = {}): ModuleTunnel => ({
	id: 'x-wdtt:de',
	module: 'x-wdtt',
	moduleState: 'running',
	name: 'Германия',
	kind: 'WDTT',
	enabled: true,
	state: 'running',
	interface: 'OpkgTun7',
	check: guestCheck(),
	...over,
});
