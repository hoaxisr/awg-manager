import { describe, it, expect } from 'vitest';
import { buildAwgmServicesSnapshot, awgmServicesRows } from './about-device';
import { GENERAL_RULES_OUTBOUND } from '$lib/types';

// #663: прокси (SOCKS5/HTTP) и client routes — разные строки отчёта.
describe('awgmServicesRows', () => {
	const snap = buildAwgmServicesSnapshot({
		level: 'advanced',
		theme: null,
		settings: null,
		authDisabled: true,
		authenticated: false,
		login: null,
		singbox: null,
		deviceProxy: { enabled: false, port: 1080, selectedOutbound: '' } as never,
		deviceProxyRuntime: null,
		clientRoutesTotal: 1,
		clientRoutesEnabled: 1,
		clientRoutesLoaded: true,
		dnsRoutesTotal: 0,
		dnsRoutesEnabled: 0,
		awgRunning: 0,
		awgTotal: 0,
		subscriptionsEnabled: 0,
		subscriptionsTotal: 0,
	});

	const value = (label: string) => awgmServicesRows(snap).find((r) => r.label === label)?.value;

	it('показывает правила client routes под «VPN для устройств»', () => {
		expect(value('VPN для устройств')).toBe('1 вкл / 1 всего');
	});

	it('показывает прокси отдельной строкой', () => {
		expect(value('Прокси для устройств')).toBe('выкл');
	});

	it('«по общим правилам» показывается локализованной подписью', () => {
		const snapRules = buildAwgmServicesSnapshot({
			level: 'advanced',
			theme: null,
			settings: null,
			authDisabled: true,
			authenticated: false,
			login: null,
			singbox: null,
			deviceProxy: {
				enabled: true,
				port: 1099,
				selectedOutbound: GENERAL_RULES_OUTBOUND,
			} as never,
			deviceProxyRuntime: {
				alive: true,
				activeTag: '',
				defaultTag: GENERAL_RULES_OUTBOUND,
			},
			clientRoutesTotal: 0,
			clientRoutesEnabled: 0,
			clientRoutesLoaded: true,
			dnsRoutesTotal: 0,
			dnsRoutesEnabled: 0,
			awgRunning: 0,
			awgTotal: 0,
			subscriptionsEnabled: 0,
			subscriptionsTotal: 0,
		});
		const row = awgmServicesRows(snapRules).find((r) => r.label === 'Прокси для устройств');
		expect(row?.value).toContain('По общим правилам');
		expect(row?.value).not.toContain('__rules__');
	});
});
