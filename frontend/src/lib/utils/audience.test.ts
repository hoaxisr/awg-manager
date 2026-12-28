import { describe, expect, it } from 'vitest';
import { entryOfDevice, matches, normalized, parseEntry, policyOf, summary, type AudienceDevice } from './audience';

const device = (key: string, name: string, address = '', online = true): AudienceDevice => ({ key, name, address, online });
const TV = device('AA:BB:CC:00:00:51', 'Телевизор', '192.168.1.51');
const LAPTOP = device('aa:bb:cc:00:00:07', 'Рабочий ноутбук', '', false);
const VPN = { name: 'Policy0', title: 'VPN', count: 2 };

describe('audience entries', () => {
	it.each([
		['192.168.1.5', 'ip', '192.168.1.5'],
		[' 2001:db8::1 ', 'ip', '2001:db8::1'],
		['192.168.1.0/24', 'cidr', '192.168.1.0/24'],
		['2001:db8::/32', 'cidr', '2001:db8::/32'],
		['AA-BB-CC-00-00-51', 'mac', 'mac:aa:bb:cc:00:00:51'],
		['mac:AA:bb:cc:00:00:51', 'mac', 'mac:aa:bb:cc:00:00:51'],
		['policy:Домашняя сеть', 'policy', 'policy:Домашняя сеть'],
	])('%s is taken as %s', (text, kind, value) => {
		expect(parseEntry(text)).toEqual({ kind, value });
	});

	it.each(['', 'телевизор', '192.168.1', '192.168.1.256', '192.168.1.0/33', '2001:db8::/129', 'aa:bb:cc:00:00', 'aa:bb-cc:00:00:51', '00:00:00:00:00:00', 'policy:', 'policy: VPN', 'mac:192.168.1.5'])(
		'%j is not an entry',
		(text) => {
			expect(parseEntry(text)).toBeNull();
		},
	);

	it('one device written in two ways is one entry; an unknown one is kept as it is', () => {
		expect(normalized(['mac:AA-BB-CC-00-00-51', 'mac:aa:bb:cc:00:00:51', 'что-то'])).toEqual(['mac:aa:bb:cc:00:00:51', 'что-то']);
		expect([entryOfDevice(TV), entryOfDevice(device('192.168.1.9', 'ТВ'))]).toEqual(['mac:aa:bb:cc:00:00:51', '192.168.1.9']);
	});

	it('a policy is known by either name, the visible one first', () => {
		const odd = { name: 'Policy1', title: 'Policy0', count: 1 };
		expect([policyOf('policy:VPN', [VPN]), policyOf('policy:Policy0', [VPN]), policyOf('policy:Policy0', [VPN, odd])]).toEqual([VPN, VPN, odd]);
		expect(policyOf('192.168.1.5', [VPN])).toBeUndefined();
	});
});

describe('audience summary', () => {
	const entries = [entryOfDevice(TV), 'mac:AA:BB:CC:00:00:07'];

	it('devices are counted and named', () => {
		expect(summary({ mode: 'except', entries }, [TV, LAPTOP])).toEqual({ title: 'Все устройства, кроме двух', names: ['Телевизор', 'Рабочий ноутбук'] });
		expect(summary({ mode: 'only', entries: [...entries, '192.168.1.9'] }, [TV, LAPTOP])).toEqual({
			title: 'Только 3 устройства',
			names: ['Телевизор', 'Рабочий ноутбук', '192.168.1.9'],
		});
		expect(summary({ mode: 'except', entries: Array.from({ length: 7 }, (_, i) => `192.168.1.${i}`) }, []).title).toBe('Все устройства, кроме 7');
	});

	it('a subnet and a policy are not one device each', () => {
		expect(summary({ mode: 'only', entries: ['192.168.1.0/24', 'policy:Policy0'] }, [], [VPN])).toEqual({
			title: 'Только выбранные: 2',
			names: ['192.168.1.0/24', 'Политика «VPN»'],
		});
		expect(summary({ mode: 'except', entries: ['policy:Гости'] }, [])).toEqual({ title: 'Все, кроме выбранных: 1', names: ['Политика «Гости»'] });
	});

	it('nothing chosen is everyone', () => {
		const everyone = { title: 'Все устройства', names: [] };
		expect([summary({ mode: 'all', entries }, [TV]), summary({ mode: 'except', entries: [] }, [TV])]).toEqual([everyone, everyone]);
	});
});

it('a device is found by its name, address or MAC in any spelling', () => {
	expect(['', 'теле', '1.51', 'AA-BB', 'cc:00'].map((s) => matches(TV, s))).toEqual([true, true, true, true, true]);
	expect(matches(TV, 'ноутбук')).toBe(false);
});
