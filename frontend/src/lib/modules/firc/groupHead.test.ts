import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { summary } from '$lib/utils/audience';
import { audienceOf, devicesOf, policiesOf } from './audienceData';
import { group, list, rule } from './fixtures.test-helper';
import { copyOf } from './groupCopy';
import { headOf, onBackup } from './groupHead';

describe('шапка группы', () => {
	it('works, is off, is on a backup, does not work and why', () => {
		expect(headOf(group('a')).badge).toEqual({ state: 'ok', text: m.m_firc_state_working() });
		expect(headOf(group('a', { enable: false, live: false, liveReason: 'disabled' }))).toEqual({ why: '' });
		// Только что выключили: `live` ещё прежний.
		expect(headOf(group('a', { enable: false }))).toEqual({ why: '' });
		const backup = group('a', { interface: ['nwg0', 'nwg1'], active: 'nwg1' });
		expect([headOf(backup).badge?.state, onBackup(backup)]).toEqual(['warn', true]);
		expect(onBackup({ ...backup, active: 'nwg0' })).toBe(false);
		expect(headOf(group('a', { live: false, liveReason: 'dns-down' }))).toEqual({ badge: { state: 'err', text: m.m_firc_live_dns_down() }, why: m.m_firc_why_dns() });
	});
});

describe('копия группы', () => {
	// Мутации: слать номера; включить копию; терять устройства или DNS.
	it('carries the settings, not the ids, and is off', () => {
		const from = group('a', {
			name: 'Видео',
			icon: 'video',
			interface: ['nwg0', 'nwg1'],
			devices: { deny: ['mac:aa:bb:cc:dd:ee:ff'] },
			resolve: { tunnel: true, server: '1.1.1.1', fallback: false },
			check: 'https://x.example/',
			cloudflare: true,
			rules: [rule('x.example', { comment: 'моё', autolist: 'x.example' })],
			lists: [list('l1', { rulesTotal: 5 })],
			active: 'nwg1',
		});
		expect(copyOf(from)).toEqual({
			name: 'Видео (копия)',
			icon: 'video',
			interface: ['nwg0', 'nwg1'],
			enable: false,
			block: 'null',
			devices: { allow: [], deny: ['mac:aa:bb:cc:dd:ee:ff'] },
			resolve: { tunnel: true, server: '1.1.1.1', fallback: false },
			check: 'https://x.example/',
			cloudflare: true,
			rules: [{ type: 'namespace', rule: 'x.example', enable: true, comment: 'моё' }],
			lists: [{ url: 'https://lists.example/l1.srs', interval: 86400, fetchVia: 'wan' }],
		});
	});
});

describe('для кого', () => {
	it('names devices, VPN clients and policies', () => {
		const devices = devicesOf({ hosts: [{ name: 'ТВ', ip: '10.0.0.2', mac: 'AA:BB:CC:DD:EE:FF', active: true }], peers: [{ name: 'Дача', ip: '10.9.0.2' }] });
		const policies = policiesOf([{ name: 'Policy0', description: 'Гости', devices: 2 }]);
		const { value, except } = audienceOf({ deny: ['mac:aa:bb:cc:dd:ee:ff', '10.9.0.2', 'policy:Policy0'] });
		expect(summary(value, devices, policies).names).toEqual(['ТВ', 'Дача', 'Политика «Гости»']);
		expect(except).toEqual([]);
	});

	// Мутация: терять исключения, когда заданы оба списка.
	it('both lists at once', () => {
		expect(audienceOf({ allow: ['10.0.0.0/24'], deny: ['10.0.0.5'] })).toEqual({ value: { mode: 'only', entries: ['10.0.0.0/24'] }, except: ['10.0.0.5'] });
		expect(audienceOf().value.mode).toBe('all');
	});
});
