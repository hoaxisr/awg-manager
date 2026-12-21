// Test data for the VLESS section.
import type { XrayConfig, XrayEndpointConfig, XrayStatus } from '$lib/types';
import type { XrayRealityState } from '$lib/types/xray';

export function ep(over: Partial<XrayEndpointConfig> = {}): XrayEndpointConfig {
	return {
		id: 'ep-pub',
		name: 'Home',
		enabled: true,
		connection_way: 'direct',
		origin_type: 'public_address',
		public_domain: 'vless.home.keenetic.pro',
		public_port: 443,
		path: '/cdn-bridge/',
		transport: 'xhttp',
		mode: 'stream-one',
		uplink_method: 'POST',
		...over,
	};
}

export function config(over: Partial<XrayConfig> = {}): XrayConfig {
	return {
		enabled: true,
		listen_port: 9008,
		dispatcher_port: 9009,
		public_domain: 'vless.home.keenetic.pro',
		public_port: 443,
		path: '/cdn-bridge/',
		mode: 'stream-one',
		uplink_method: 'POST',
		xmux_max_connections: 2,
		outbound_mode: 'direct',
		outbound_interface: '',
		outbound_socks_port: 0,
		allow_lan: false,
		endpoints: [ep()],
		clients: [],
		...over,
	};
}

export function reality(over: Partial<XrayRealityState['settings']> = {}, top: Partial<XrayRealityState> = {}): XrayRealityState {
	return {
		settings: {
			enabled: true,
			port: 2053,
			transport: 'tcp',
			dest: 'www.microsoft.com:443',
			server_names: ['www.microsoft.com'],
			public_key: 'PBK',
			short_ids: ['ab12'],
			fingerprint: 'chrome',
			public_host: '91.144.142.72',
			...over,
		},
		runtime: { running: true, active_conns: 0 },
		server_enabled: true,
		clients_count: 0,
		wan_port_open: true,
		network: { public_host: '91.144.142.72', white_ip: true, gray_ip: false },
		dest_presets: [],
		port_candidates: [],
		suggested_port: 2053,
		...top,
	};
}

export function status(over: Partial<XrayStatus> = {}): XrayStatus {
	return { installed: true, running: true, backend: 'awgm-xhttpd', version: '1.2', clients: [], ...over };
}
