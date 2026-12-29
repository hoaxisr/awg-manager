import type { Tunnel } from '$lib/api/tunnels';

/** Туннель ядра для списка: поднятый nativewg. */
export const tunnel = (over: Partial<Tunnel> = {}): Tunnel => ({
	id: 't1',
	name: 'WARP',
	enabled: true,
	backend: 'nativewg',
	defaultRoute: true,
	hasPresharedKey: false,
	wan: 'auto',
	interface: { addresses: [], mtu: 1280, dns: [], awg: { qlen: 0, jc: 4, jmin: 40, jmax: 70, s1: 0, s2: 0, s3: 0, s4: 0, h1: '100-200', h2: '2', h3: '3', h4: '4' } },
	peer: { publicKey: 'k', endpoint: 'de.example:51820', allowedIps: [], persistentKeepalive: '25' },
	link: null,
	state: 'running',
	rx: 2048,
	tx: 1024,
	stale: false,
	check: { settings: {} as never, state: 'ok', fails: 0, target: '' },
	...over,
});
