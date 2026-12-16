import { describe, it, expect } from 'vitest';
import {
	WEBPROXY_PRESETS,
	egressChoices,
	inferEndpointPreset,
} from './tgProxyModel';
import { TELEGRAM_WEB_PRESETS, formatTelegramEgressLabel } from '../external-access/connectionLabels';

describe('tgProxyModel KeenDNS preset & egress disambiguation', () => {
	it('configures keendns preset with websocket-lanes and 256 KB batch across both preset tables', () => {
		const mainKeen = WEBPROXY_PRESETS.find((p) => p.id === 'keendns');
		expect(mainKeen).toBeDefined();
		expect(mainKeen?.carrier_mode).toBe('websocket-lanes');
		expect(mainKeen?.is_cdn).toBe(false);
		expect(mainKeen?.specs()).toContain('websocket-lanes');
		expect(mainKeen?.specs()).toContain('256');

		const extKeen = TELEGRAM_WEB_PRESETS.find((p) => p.id === 'keendns');
		expect(extKeen).toBeDefined();
		expect(extKeen?.carrier_mode).toBe('websocket-lanes');
		expect(extKeen?.is_cdn).toBe(false);
		expect(extKeen?.specs).toContain('websocket-lanes');
		expect(extKeen?.specs).toContain('256');
	});

	it('infers keendns preset for crazedns.ru, netcraze.*, keenetic.* and rejects spoofed suffixes', () => {
		expect(inferEndpointPreset({ hostname: 'connect.example.crazedns.ru', is_cdn: false })).toBe('keendns');
		expect(inferEndpointPreset({ hostname: 'connect.example.crazedns.ru:443', is_cdn: false })).toBe('keendns');
		expect(inferEndpointPreset({ hostname: 'edge.example.com', is_cdn: true }, { direct_host: 'router.crazedns.ru' })).toBe('cdn_keendns');
		expect(inferEndpointPreset({ hostname: 'home.netcraze.io', is_cdn: false })).toBe('keendns');
		expect(inferEndpointPreset({ hostname: 'home.keenetic.pro', is_cdn: false })).toBe('keendns');
		expect(inferEndpointPreset({ hostname: 'connect.example.crazedns.ru, edge.example.com', is_cdn: false })).toBe('keendns');
		expect(inferEndpointPreset({ hostname: 'edge.example.com, connect.example.crazedns.ru', is_cdn: false })).toBe('keendns');
		expect(inferEndpointPreset({ hostname: '..crazedns.ru', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: '.router.crazedns.ru', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: 'a..b.crazedns.ru', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: 'https://connect.example.crazedns.ru', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: 'evil.com/foo.crazedns.ru', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: 'router.crazedns.ru:abc', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: 'router.crazedns.ru:', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: '[router.crazedns.ru]:443', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: 'evil.crazedns.ru.attacker.com', is_cdn: false })).toBe('static_ip');
		expect(inferEndpointPreset({ hostname: 'tg.example.com', is_cdn: false })).toBe('static_ip');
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
