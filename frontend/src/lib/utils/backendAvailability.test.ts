import { describe, it, expect } from 'vitest';
import {
	autoBackend,
	backendLabel,
	backendUnavailable,
	supportsAwg3,
} from './backendAvailability';
import type { SystemInfo } from '$lib/types';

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
