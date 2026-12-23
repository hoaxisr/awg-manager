import { describe, it, expect } from 'vitest';
import {
	autoBackend,
	awgProxyOutdated,
	backendLabel,
	backendUnavailable,
	supportsAwg31OnNativeWG,
	supportsAwg3,
	supportsAwg31Proxy,
} from './backendAvailability';
import type { SystemInfo } from '$lib/types';

describe('supportsAwg31Proxy', () => {
	it('accepts awg_proxy >= 1.4.0 (header protection + random trailers)', () => {
		expect(supportsAwg31Proxy('1.4.0')).toBe(true);
		expect(supportsAwg31Proxy('1.4')).toBe(true);
		expect(supportsAwg31Proxy('1.10.0')).toBe(true);
		expect(supportsAwg31Proxy('2.0.0')).toBe(true);
	});

	it('rejects older proxies and a missing/dev one', () => {
		expect(supportsAwg31Proxy('1.3.0')).toBe(false);
		expect(supportsAwg31Proxy('1.2.5')).toBe(false);
		expect(supportsAwg31Proxy('dev')).toBe(false);
		expect(supportsAwg31Proxy('')).toBe(false);
		expect(supportsAwg31Proxy(undefined)).toBe(false);
	});
});

const sys = (nativewg: boolean, kernel: boolean, over: Partial<SystemInfo> = {}) =>
	({ backendAvailability: { nativewg, kernel }, kernelModuleExists: false, ...over }) as SystemInfo;

describe('вид туннеля', () => {
	it('названия — одни на всю панель', () => {
		expect(backendLabel('nativewg')).toBe('Средствами Keenetic');
		expect(backendLabel('kernel')).toBe('Через модуль ядра');
		expect(backendLabel('')).toBe('');
	});

	it('сам выбирает средства Keenetic, ядро — только когда их нет', () => {
		expect(autoBackend(sys(true, true))).toBe('nativewg');
		expect(autoBackend(sys(true, false))).toBe('nativewg');
		expect(autoBackend(sys(false, true))).toBe('kernel');
		expect(autoBackend(sys(false, false))).toBe('nativewg');
		expect(autoBackend(null)).toBe('nativewg');
	});

	it('причина недоступности — словами', () => {
		expect(backendUnavailable('kernel', sys(true, true))).toBe('');
		expect(backendUnavailable('kernel', null)).toBe('');
		expect(backendUnavailable('kernel', sys(true, false))).toBe('Для вашей прошивки модуля ядра пока нет.');
		expect(backendUnavailable('kernel', sys(true, false, { kernelModuleExists: true }))).toContain('не загрузился');
		expect(backendUnavailable('nativewg', sys(false, true, { nativewgReason: 'no-component' }))).toContain('компонент WireGuard');
		expect(backendUnavailable('nativewg', sys(false, true, { nativewgReason: 'no-obfuscation' }))).toContain('awg_proxy');
		expect(backendUnavailable('nativewg', sys(false, true))).toBe('Прошивка этого не поддерживает.');
	});
});

describe('supportsAwg3', () => {
	it('accepts the 3.x kernel module', () => {
		expect(supportsAwg3('3.0.20260731')).toBe(true);
	});

	it('rejects older modules and a missing one', () => {
		expect(supportsAwg3('1.0.20251009')).toBe(false);
		expect(supportsAwg3('')).toBe(false);
		expect(supportsAwg3(undefined)).toBe(false);
	});
});


describe('awgProxyOutdated', () => {
	it('flags a kernel module older than the shipped one', () => {
		expect(awgProxyOutdated('1.3.0', '1.4.0')).toBe(true);
		expect(awgProxyOutdated('1.4.0', '1.10.0')).toBe(true);
	});

	it('does not flag an equal or newer loaded module', () => {
		expect(awgProxyOutdated('1.4.0', '1.4.0')).toBe(false);
		expect(awgProxyOutdated('1.5.0', '1.4.0')).toBe(false);
	});

	it('says nothing when either version is unknown', () => {
		expect(awgProxyOutdated('', '1.4.0')).toBe(false);
		expect(awgProxyOutdated(undefined, '1.4.0')).toBe(false);
		expect(awgProxyOutdated('1.3.0', undefined)).toBe(false);
	});
});

describe('supportsAwg31OnNativeWG', () => {
	it('доступен, когда модуль ещё не загружен, но сборка несёт 1.4.0', () => {
		expect(supportsAwg31OnNativeWG(undefined, '1.4.0')).toBe(true);
		expect(supportsAwg31OnNativeWG('', '1.4.0')).toBe(true);
	});

	it('доступен, когда загруженный модуль уже умеет 3.1', () => {
		expect(supportsAwg31OnNativeWG('1.4.0', undefined)).toBe(true);
	});

	it('недоступен, когда ни загруженный, ни принесённый не умеют', () => {
		expect(supportsAwg31OnNativeWG('1.3.0', '1.3.0')).toBe(false);
		expect(supportsAwg31OnNativeWG(undefined, undefined)).toBe(false);
	});
});
