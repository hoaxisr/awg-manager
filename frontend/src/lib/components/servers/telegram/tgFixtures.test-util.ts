// Test data for the Telegram proxy section.
import type { TgWebProxyConfig, TgWebProxyStatus, TelegramUser } from '$lib/types';

export function tgConfig(over: Partial<TgWebProxyConfig> = {}): TgWebProxyConfig {
	return {
		enabled: true,
		scenario: 'dual',
		listen_port: 8085,
		admin_port: 8086,
		public_hostname: 'tg.example.com',
		direct_host: 'tg.example.com',
		direct_port: 8443,
		tls_domain: 'www.google.com',
		carrier_mode: 'websocket',
		network_preset: 'static_ip',
		upstream_device: 'direct',
		secret: '00112233445566778899aabbccddeeff',
		backend: '127.0.0.1:2398',
		endpoints: [
			{
				id: 'ep-1',
				hostname: 'tg.example.com',
				listen_port: 8084,
				admin_port: 8086,
				description: 'Main',
				preset: 'static_ip',
				carrier_mode: 'websocket-lanes',
				is_cdn: false,
				enabled: true,
			},
		],
		users: [],
		...over,
	};
}

export function tgStatus(over: Partial<TgWebProxyStatus> = {}): TgWebProxyStatus {
	return {
		installed: true,
		running: true,
		pid: 42,
		port: 8085,
		direct_online: true,
		webproxy_online: true,
		raw_online: true,
		backend_online: true,
		backend_addr: '127.0.0.1:2398',
		carrier_mode: 'websocket',
		public_host: 'tg.example.com',
		upstream_status: 'ok',
		secret_masked: '0011••••eeff',
		web_proxies: [{ id: 'ep-1', hostname: 'tg.example.com', is_cdn: false }],
		users: [],
		...over,
	};
}

export function tgUser(over: Partial<TelegramUser> = {}): TelegramUser {
	return { id: 'u1', remark: 'Mom', enabled: true, created_at: '2026-12-12T10:00:00Z', ...over };
}

/** Ответ reveal для одного пользователя. */
export function tgReveal(id: string, secret: string, remark = id) {
	const mt = 'ee' + secret;
	return {
		user_id: id,
		user_remark: remark,
		secret,
		direct_host: 'tg.example.com',
		direct_port: 8443,
		tls_domain: 'www.google.com',
		tg_url: '',
		tme_url: '',
		bridge_url: '',
		mtproxy_secret: mt,
		mtproxy_url: `tg://proxy?server=tg.example.com&secret=${mt}`,
		mtproxy_tme_url: 'https://t.me/proxy?server=tg.example.com',
		users: [
			{
				id,
				remark,
				enabled: true,
				secret,
				tg_url: '',
				tme_url: '',
				bridge_url: '',
				mtproxy_secret: mt,
				mtproxy_url: `tg://proxy?server=tg.example.com&secret=${mt}`,
				mtproxy_tme_url: 'https://t.me/proxy?server=tg.example.com',
			},
		],
	};
}
