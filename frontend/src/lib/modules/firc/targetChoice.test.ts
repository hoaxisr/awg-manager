import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { group, list } from './fixtures.test-helper';
import { addTunnel, kindOf, moveTunnel, removeTunnel, tunnelLines, tunnelOptions, withKind } from './targetChoice';

const NOW = 1_800_000_000;
const names = {
	interfaces: [
		{ id: 'block' },
		{ id: 'eth3', name: 'Провайдер', role: 'wan' as const },
		{ id: 'nwg0', role: 'tunnel' as const },
		{ id: 'tunvless0', role: 'tunnel' as const },
		{ id: 'nwg9', name: 'Чужой', role: 'tunnel' as const },
	],
	tunnels: [{ id: 't1', device: 'tunvless0', description: 'Подписка' }],
	states: [],
	coreTunnels: [{ name: 'Нидерланды', link: { ndms: 'Wireguard0', kernel: 'nwg0' } }],
};

describe('куда направить', () => {
	// Мутация: предел 5.
	it('takes no fifth tunnel and no second same one', () => {
		const four = ['a', 'b', 'c', 'd'];
		expect(addTunnel(four, 'e')).toEqual(four);
		expect(addTunnel(['a'], 'b')).toEqual(['a', 'b']);
		expect(addTunnel(['a'], 'a')).toEqual(['a']);
		expect(removeTunnel(['a'], 'a')).toEqual(['a']);
		expect(removeTunnel(['a', 'b'], 'a')).toEqual(['b']);
	});

	it('moves within the list only', () => {
		expect(moveTunnel(['a', 'b', 'c'], 0, 1)).toEqual(['b', 'a', 'c']);
		expect(moveTunnel(['a', 'b'], 0, -1)).toEqual(['a', 'b']);
		expect(moveTunnel(['a', 'b'], 1, 1)).toEqual(['a', 'b']);
	});

	it('knows the kinds', () => {
		expect([['a', 'b'], 'nwg0', '', 'block', 'hosts', 'dns', 'blackhole'].map((x) => kindOf({ interface: x }))).toEqual([
			'tunnels', 'tunnels', 'tunnels', 'block', 'hosts', 'dns', 'blackhole',
		]);
	});

	// Мутации: оставить список туннелей; оставить то, на что `fircd` откажет; не вернуть его с туннелями.
	it('another kind drops what fircd refuses there, tunnels bring it back', () => {
		const saved = group('a', { interface: ['nwg0', 'nwg1'], cloudflare: true, resolve: { tunnel: false, server: '', fallback: true }, lists: [list('l', { fetchVia: 'group' })] });
		const block = withKind(saved, saved, 'block');
		expect(block).toMatchObject({ interface: 'block', cloudflare: false, resolve: { tunnel: true, fallback: true }, lists: [{ fetchVia: 'wan' }] });
		expect(withKind({ ...saved, ...block }, saved, 'tunnels')).toMatchObject({
			interface: ['nwg0', 'nwg1'],
			cloudflare: true,
			resolve: { tunnel: false },
			lists: [{ fetchVia: 'group' }],
		});
		const strict = group('b', { resolve: { tunnel: true, server: '1.1.1.1', fallback: false } });
		expect(withKind(strict, strict, 'hosts').resolve).toEqual({ tunnel: true, server: '1.1.1.1', fallback: true });
		expect(withKind(strict, strict, 'dns').resolve!.fallback).toBe(false);
		// Была не туннельной: выбирать туннель заново.
		expect(withKind(group('c', { interface: 'dns' }), group('c', { interface: 'dns' }), 'tunnels').interface).toBe('');
	});

	it('offers tunnels first, without what is not an interface or is taken', () => {
		expect(tunnelOptions(names, ['nwg9']).map((o) => [o.value, o.label, o.description, o.group])).toEqual([
			['nwg0', 'Нидерланды', m.m_firc_kind_awg(), m.m_firc_ifaces_tunnels()],
			['tunvless0', 'Подписка', m.m_firc_proxy_note(), m.m_firc_ifaces_tunnels()],
			['eth3', 'Провайдер', 'eth3', m.m_firc_ifaces_other()],
		]);
	});

	// Мутации: время по часам браузера в мс; живой запасной — «Работает»; новый в черновике — с чужим состоянием.
	it('says what each tunnel does', () => {
		const saved = group('a', {
			interface: ['nwg0', 'tunvless0', 'nwg9'],
			active: 'nwg0',
			interfaces: [
				{ name: 'nwg0', state: 'alive', since: NOW },
				{ name: 'tunvless0', state: 'alive', since: NOW },
				{ name: 'nwg9', state: 'dead', since: NOW - 240 },
			],
		});
		const lines = (g = saved, ids = ['nwg0', 'tunvless0', 'nwg9', 'eth3']) => tunnelLines(ids, g, names, NOW).map((l) => [l.title, l.note, l.dot]);
		expect(lines()).toEqual([
			['Нидерланды', 'AmneziaWG. Работает', 'success'],
			['Подписка', 'Прокси. Запасной', 'success'],
			['Чужой', 'Не отвечает 4 минуты', 'error'],
			['Провайдер', '', 'muted'],
		]);
		expect(lines({ ...saved, enable: false }, ['nwg0'])).toEqual([['Нидерланды', 'AmneziaWG', 'muted']]);
		// Единственный туннель: о нём говорит только состояние группы.
		expect(lines(group('b', { live: false, liveReason: 'tunnel-down' }), ['nwg0'])).toEqual([['Нидерланды', 'AmneziaWG. Не отвечает', 'error']]);
	});
});
