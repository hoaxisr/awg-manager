import { describe, it, expect, afterEach } from 'vitest';
import {
	isRoutingSubTabVisible,
	isSectionVisible,
	pathToSection,
	sectionLabel,
	usageLevelLabel,
} from './usageLevel';
import { locale } from '$lib/i18n';

describe('isRoutingSubTabVisible', () => {
	// Политики доступа — базовая функция роутера, а не экспертная настройка:
	// вкладка видна на всех уровнях.
	it('shows accessPolicies on the basic level', () => {
		expect(isRoutingSubTabVisible('basic', 'accessPolicies')).toBe(true);
	});

	it('shows Zapret only on the expert level', () => {
		expect(isRoutingSubTabVisible('basic', 'zapret')).toBe(false);
		expect(isRoutingSubTabVisible('advanced', 'zapret')).toBe(false);
		expect(isRoutingSubTabVisible('expert', 'zapret')).toBe(true);
	});

	it('shows Autolist only on the expert level', () => {
		expect(isRoutingSubTabVisible('basic', 'autolist')).toBe(false);
		expect(isRoutingSubTabVisible('advanced', 'autolist')).toBe(false);
		expect(isRoutingSubTabVisible('expert', 'autolist')).toBe(true);
	});
});

describe('подписи уровней и разделов (i18n)', () => {
	afterEach(() => {
		locale.set('ru');
		localStorage.clear();
	});

	it('usageLevelLabel и sectionLabel следуют за языком интерфейса', () => {
		expect(usageLevelLabel('advanced')).toBe('Расширенный');
		expect(sectionLabel('diagnostics')).toBe('Инструменты');
		locale.set('en');
		expect(usageLevelLabel('advanced')).toBe('Advanced');
		expect(sectionLabel('diagnostics')).toBe('Tools');
		expect(sectionLabel('singboxTunnels')).toBe('Sing-box');
	});
});
