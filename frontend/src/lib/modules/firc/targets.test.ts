import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { group } from './fixtures.test-helper';
import { targetOf, type TargetContext } from './targets';

const ctx: TargetContext = {
	interfaces: [{ id: 'nwg0', name: 'Нидерланды' }, { id: 'nwg1', name: 'Германия' }, { id: 'nwg2', ndmsName: 'Wireguard2' }, { id: 'opkgtun0', name: 'из NDMS' }],
	tunnels: [
		{ id: 'sub', device: 'tunvless0', description: 'Подписка' },
		{ id: 'bp', device: 'tunvless1', description: 'Обход без сервера', desync: true },
	],
	states: [
		{ id: 'sub', active: ['a', 'b'], nodes: Array(14).fill({}) },
		{ id: 'bp', active: [], nodes: [{}] },
	],
	coreTunnels: [{ name: 'WARP', link: { ndms: 'OpkgTun0', kernel: 'opkgtun0' } }],
};

describe('цель группы', () => {
	it.each([
		['block', group('a', { interface: 'block' }), { icon: 'ban', title: m.m_firc_target_block(), note: m.m_firc_block_null() }],
		['block refused', group('a', { interface: 'block', block: 'refused' }), { note: m.m_firc_block_refused() }],
		['hosts', group('a', { interface: 'hosts' }), { icon: 'home', title: m.m_firc_target_hosts(), note: '' }],
		['dns', group('a', { interface: 'dns' }), { title: m.m_firc_target_dns() }],
		['blackhole', group('a', { interface: 'blackhole' }), { title: m.m_firc_target_blackhole() }],
		['backups', group('a', { interface: ['nwg0', 'nwg1', 'opkgtun0'] }), { dot: 'success', title: 'Нидерланды', note: m.m_firc_backups({ names: 'Германия, WARP' }) }],
		['on backup', group('a', { interface: ['nwg1', 'nwg0'], active: 'nwg0', interfaces: [{ name: 'nwg1', state: 'dead' }] }), { dot: 'warning', title: 'Нидерланды', note: m.m_firc_backup_dead({ name: 'Германия' }), warn: true }],
		['back not yet', group('a', { interface: ['nwg1', 'nwg0'], active: 'nwg0', interfaces: [{ name: 'nwg1', state: 'alive' }] }), { note: m.m_firc_backup() }],
		['subscription', group('a', { interface: 'tunvless0' }), { dot: 'success', title: 'Подписка', note: m.m_firc_proxy_nodes({ count: 2, total: 14 }) }],
		['desync', group('a', { interface: 'tunvless1' }), { title: 'Обход без сервера', note: m.m_firc_kind_desync() }],
		['off', group('a', { interface: ['nwg1', 'nwg0'], enable: false, live: false, liveReason: 'disabled' }), { dot: 'muted', title: 'Германия', note: m.m_firc_group_off() }],
		['off block', group('a', { interface: 'block', enable: false }), { note: m.m_firc_group_off() }],
		['tunnel down', group('a', { live: false, liveReason: 'tunnel-down' }), { dot: 'error', note: m.m_firc_live_no_interface(), warn: true }],
		['no interface', group('a', { live: false, liveReason: 'no-interface' }), { dot: 'error', note: m.m_firc_live_no_interface() }],
		['dns down', group('a', { live: false, liveReason: 'dns-down' }), { note: m.m_firc_live_dns_down() }],
		['not enabled', group('a', { live: false, liveReason: 'not-enabled' }), { note: m.m_firc_live_not_enabled() }],
		['not written', group('a', { live: false, liveReason: 'not-written' }), { dot: 'warning', note: m.m_firc_live_not_written() }],
		['no state', group('a', { live: undefined }), { dot: 'muted', note: undefined }],
		['ndms name', group('a', { interface: 'nwg2' }), { title: 'Wireguard2' }],
		['unknown', group('a', { interface: 'eth9' }), { title: 'eth9' }],
	])('%s', (_, g, expected) => {
		expect(targetOf(g, ctx)).toMatchObject(expected);
	});
});
