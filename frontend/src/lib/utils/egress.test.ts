import { describe, it, expect } from 'vitest';
import {
	buildEgressDropdownOptions,
	decodeEgressValue,
	encodeEgressValue,
	formatEgressBadge,
} from './egress';
import type { EgressOptionsData } from '$lib/types';

describe('egress encode/decode', () => {
	it('предпочитает detour, затем bindInterface, иначе пусто', () => {
		expect(encodeEgressValue('', '')).toBe('');
		expect(encodeEgressValue('eth3', '')).toBe('bind:eth3');
		expect(encodeEgressValue('', 'awg-1')).toBe('detour:awg-1');
		expect(decodeEgressValue('bind:eth3')).toEqual({ bindInterface: 'eth3', detour: '' });
		expect(decodeEgressValue('detour:awg-1')).toEqual({ bindInterface: '', detour: 'awg-1' });
		expect(decodeEgressValue('')).toEqual({ bindInterface: '', detour: '' });
	});
});

describe('buildEgressDropdownOptions', () => {
	const catalog: EgressOptionsData = {
		interfaces: [{ name: 'eth3', label: 'ISP2', up: true }],
		awg: [
			{
				tag: 'awg-1',
				label: 'NL AWG',
				subtitle: 'opkgtun0',
				running: false,
				enabled: true,
			},
		],
		tunnels: [
			{
				tag: 'tun-2',
				label: 'tun-2',
				subtitle: 'VLESS · example.com:443',
				running: true,
				enabled: true,
				disabled: true,
				disabledReason: 'Создаст цикл: tun-2 -> tun-1 -> tun-2',
			},
		],
		subscriptions: [
			{
				tag: 'sub-1',
				label: 'Sub A',
				subtitle: '3 серв.',
				running: true,
				enabled: true,
			},
		],
		subscriptionGroups: [
			{
				tag: 'agg-1',
				label: 'All EU',
				subtitle: '5 серв.',
				running: true,
				enabled: true,
			},
		],
	};

	it('строит сгруппированные опции, disabled-элементы и сохраняет custom fallback', () => {
		const opts = buildEgressDropdownOptions(catalog, '', 'custom-user-tag');
		expect(opts[0].value).toBe('');

		const awgOpt = opts.find((o) => o.value === 'detour:awg-1');
		expect(awgOpt?.disabled).toBe(false);
		expect(awgOpt?.description).toContain('opkgtun0');

		const cycOpt = opts.find((o) => o.value === 'detour:tun-2');
		expect(cycOpt?.disabled).toBe(true);
		expect(cycOpt?.description).toContain('Создаст цикл');

		const customOpt = opts.find((o) => o.value === 'detour:custom-user-tag');
		expect(customOpt).toBeTruthy();
	});

	it('formatEgressBadge отражает bind, активный каскад с реальным ID и деградацию в едином формате', () => {
		expect(formatEgressBadge('', '', false)).toBeNull();
		expect(formatEgressBadge('ovpn_br2', '', false)).toBe('Выход: ovpn_br2');
		expect(formatEgressBadge('', 'awg-awg58', false, 'nwg7')).toBe('Выход: nwg7');
		expect(formatEgressBadge('', 'SG / Shadowsocks', false, 't2s8')).toBe('Выход: t2s8');
		expect(formatEgressBadge('', 'awg-awg58', true, 'nwg7')).toBe('Выход: nwg7 (блок)');
		expect(formatEgressBadge('', 'awg-1', false)).toBe('Выход: awg-1');
	});
});
