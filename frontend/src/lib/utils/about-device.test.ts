import { describe, it, expect, vi } from 'vitest';
import { buildAwgmServicesSnapshot, awgmServicesRows, collectBrowserSnapshot, formatAwgmTheme } from './about-device';

// #663: прокси (SOCKS5/HTTP) и client routes — разные строки отчёта.
describe('awgmServicesRows', () => {
	const snap = buildAwgmServicesSnapshot({
		theme: null,
		settings: null,
		authDisabled: true,
		authenticated: false,
		singbox: null,
		deviceProxy: { enabled: false, port: 1080, selectedOutbound: '' } as never,
		deviceProxyRuntime: null,
		clientRoutesTotal: 1,
		clientRoutesEnabled: 1,
		clientRoutesLoaded: true,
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
});

// F1010: окружение уходит в файл отчёта мимо бэкендовой анонимизации.
describe('приватность окружения в отчёте', () => {
	it('логин панели не попадает в снимок', () => {
		const input = {
			theme: null,
			settings: {} as never,
			authDisabled: false,
			authenticated: true,
			login: 'admin-secret',
			singbox: null,
			deviceProxy: null,
			deviceProxyRuntime: null,
			clientRoutesTotal: 0,
			clientRoutesEnabled: 0,
			awgRunning: 0,
			awgTotal: 0,
			subscriptionsEnabled: 0,
			subscriptionsTotal: 0,
		} as unknown as Parameters<typeof buildAwgmServicesSnapshot>[0];
		const snap = buildAwgmServicesSnapshot(input);
		expect(JSON.stringify([snap, awgmServicesRows(snap)])).not.toContain('admin-secret');
	});

	it('адрес страницы без хоста (KeenDNS, публичный IP)', () => {
		vi.stubGlobal('matchMedia', () => ({ matches: false }));
		const snap = collectBrowserSnapshot();
		vi.unstubAllGlobals();
		expect(snap.pageUrl).not.toContain(location.host);
		expect(snap.pageUrl.startsWith('/')).toBe(true);
	});
});

describe('formatAwgmTheme', () => {
	it('показывает выбор и фактический режим', () => {
		expect(formatAwgmTheme({ preference: 'system', mode: 'dark' })).toBe('system (dark)');
		expect(formatAwgmTheme(null)).toBe('—');
	});
});
