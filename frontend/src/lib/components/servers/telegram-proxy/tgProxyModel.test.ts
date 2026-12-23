import { describe, it, expect } from 'vitest';
import {
	WEBPROXY_PRESETS,
	egressChoices,
	endpointSpecs,
	getPresetMeta,
	inferEndpointPreset,
	overallState,
	partialReason,
	setEndpointCarrier,
} from './tgProxyModel';
import { formatTelegramEgressLabel } from '../external-access/connectionLabels';
import { m } from '$lib/i18n';
import type { TgWebProxyConfig, TgWebProxyStatus } from '$lib/types';

describe('tgProxyModel KeenDNS preset & egress disambiguation', () => {
	it('configures keendns preset with websocket-lanes and 256 KB batch', () => {
		const mainKeen = WEBPROXY_PRESETS.find((p) => p.id === 'keendns');
		expect(mainKeen).toBeDefined();
		expect(mainKeen?.carrier_mode).toBe('websocket-lanes');
		expect(mainKeen?.is_cdn).toBe(false);
		expect(mainKeen?.batch_bytes).toBe(256 * 1024);
	});

	it('infers keendns preset for crazedns.ru, netcraze.*, keenetic.* and rejects spoofed suffixes', () => {
		expect(inferEndpointPreset({ hostname: 'connect.example.crazedns.ru', is_cdn: false })).toBe('keendns');
		expect(inferEndpointPreset({ hostname: 'connect.example.crazedns.ru:443', is_cdn: false })).toBe('keendns');
		expect(inferEndpointPreset({ hostname: 'edge.example.com', is_cdn: true }, { direct_host: 'router.crazedns.ru' })).toBe('cdn_keendns');
		expect(inferEndpointPreset({ hostname: 'home.netcraze.io', is_cdn: false })).toBe('keendns');
		expect(inferEndpointPreset({ hostname: 'home.keenetic.pro', is_cdn: false })).toBe('keendns');
		expect(inferEndpointPreset({ hostname: 'home.keenetic.example', is_cdn: false })).toBe('keendns');
		expect(inferEndpointPreset({ hostname: 'connect.example.crazedns.ru, edge.example.com', is_cdn: false })).toBe('keendns');
		expect(inferEndpointPreset({ hostname: 'edge.example.com, connect.example.crazedns.ru', is_cdn: false })).toBe('keendns');
		expect(inferEndpointPreset({ hostname: '..crazedns.ru', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: '.router.crazedns.ru', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: 'a..b.crazedns.ru', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: 'https://connect.example.crazedns.ru', is_cdn: false })).toBe('keendns');
		expect(inferEndpointPreset({ is_cdn: false }, { direct_host: 'https://home.keenetic.pro:8443/?a=1' })).toBe('keendns');
		expect(inferEndpointPreset({ hostname: 'https://evil.com/foo.crazedns.ru', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: 'evil.com/foo.crazedns.ru', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: 'router.crazedns.ru:abc', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: 'router.crazedns.ru:', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: '[router.crazedns.ru]:443', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: 'evil.crazedns.ru.attacker.com', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: 'tg.example.com', is_cdn: false })).toBe('static_ip');
	});

	it('shows the carrier and sizes the domain actually works with, not the preset ones', () => {
		const keendns = getPresetMeta('keendns');
		const ep = {
			id: 'ep-1',
			hostname: 'home.keenetic.pro',
			listen_port: 8084,
			admin_port: 8086,
			preset: 'keendns',
			carrier_mode: 'websocket',
			is_cdn: false,
			enabled: true,
		};
		const links = [
			{ id: 'ep-1', hostname: ep.hostname, preset: 'keendns', is_cdn: false, carrier_batch_bytes: 128 * 1024, max_pending_per_session: 4 * 1024 * 1024 },
		];
		const specs = endpointSpecs(ep, keendns, links);
		expect(specs).toMatch(/^websocket ·/);
		expect(specs).toContain('128');
		expect(specs).toMatch(/ 4 (МБ|MB)$/);

		// Повторный выбор пресета ставит его режим.
		const reselected = { ...ep, carrier_mode: keendns.carrier_mode };
		expect(endpointSpecs(reselected, keendns, links)).toMatch(/^websocket-lanes ·/);

		// Выбран другой пресет — размеры его, а не прежние действующие.
		expect(endpointSpecs(ep, getPresetMeta('static_ip'), links)).toMatch(/ 64 (МБ|MB)$/);
		// Внешний бэкенд: размеров в статусе нет — и в форме нет.
		const external = [{ id: 'ep-1', hostname: ep.hostname, preset: 'keendns', is_cdn: false }];
		expect(endpointSpecs(ep, keendns, external)).toBe('websocket');
	});

	it('switches one domain back to a single connection without touching the others', () => {
		const ep = (id: string) => ({ id, hostname: `${id}.keenetic.pro`, listen_port: 0, admin_port: 0, preset: 'keendns', carrier_mode: 'websocket-lanes', is_cdn: false, enabled: true });
		const cfg = { carrier_mode: 'websocket-lanes', endpoints: [ep('one'), ep('two')] };

		setEndpointCarrier(cfg, 1, 'websocket');
		expect(cfg.endpoints.map((e) => e.carrier_mode)).toEqual(['websocket-lanes', 'websocket']);
		expect(cfg.carrier_mode).toBe('websocket-lanes');

		setEndpointCarrier(cfg, 0, 'websocket');
		expect(cfg.endpoints[0].carrier_mode).toBe('websocket');
		expect(cfg.carrier_mode).toBe('websocket');
	});

	it('disambiguates duplicate tunnel names by appending interface id in parentheses', () => {
		const choices = egressChoices([
			{ value: 'direct', name: '', available: true },
			{ value: 't2s0', name: 'Edge Tunnel', available: true },
			{ value: 'tunvless4', name: 'Edge Tunnel', available: true },
			{ value: 'tunvless0', name: 'Tunnel Alpha', available: true },
			{ value: 'wg1', name: 'Backup WG', available: false },
		]);

		expect(choices.find((c) => c.value === 't2s0')?.label).toBe('Edge Tunnel (t2s0)');
		expect(choices.find((c) => c.value === 'tunvless4')?.label).toBe('Edge Tunnel (tunvless4)');
		expect(choices.find((c) => c.value === 'tunvless0')?.label).toBe('Tunnel Alpha');
		expect(choices.find((c) => c.value === 'wg1')?.label).toContain('Backup WG');
		expect(choices.find((c) => c.value === 'wg1')?.label).not.toContain('(wg1)');
	});

	it('keeps unavailable suffix at the end for duplicate unavailable tunnels', () => {
		const choices = egressChoices([
			{ value: 't2s0', name: 'Edge Tunnel', available: false },
			{ value: 'tunvless4', name: 'Edge Tunnel', available: true },
		]);

		const t2s = choices.find((c) => c.value === 't2s0')?.label || '';
		expect(t2s.startsWith('Edge Tunnel (t2s0) (')).toBe(true);
		expect(formatTelegramEgressLabel('t2s0', choices)).toBe('Edge Tunnel (t2s0)');
		expect(choices.find((c) => c.value === 'tunvless4')?.label).toBe('Edge Tunnel (tunvless4)');
	});
});

// Мутации: любой из трёх return online → 'running' → красный.
describe('overallState: сервер снял running, хотя прокси отвечает', () => {
	const config = { enabled: true } as TgWebProxyConfig;
	const status = (over: Partial<TgWebProxyStatus>) => over as TgWebProxyStatus;

	for (const [name, expectsMt, expectsWeb, online] of [
		['dual', true, true, { direct_online: true, webproxy_online: true }],
		['прямое', true, false, { direct_online: true }],
		['веб', false, true, { webproxy_online: true }],
	] as const) {
		it(name, () => {
			const failed = status({ running: false, ...online });
			expect(overallState(config, failed, expectsMt, expectsWeb)).toBe('partial');
			expect(partialReason('partial', config, failed, expectsMt, expectsWeb)).toBe(m.servers_tg_partial_one_down());
			expect(overallState(config, status({ running: true, ...online }), expectsMt, expectsWeb)).toBe('running');
		});
	}
});
