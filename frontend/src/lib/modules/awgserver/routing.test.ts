import { describe, expect, it } from 'vitest';
import type { ModuleRow, ModuleState } from '$lib/api/coreModules';
import { peer } from './pages.test-helper';
import { routingOf } from './routing';

const engine = (name: string, state: ModuleState, holder: string | undefined = name) =>
	({ name, state, exclusive: { group: 'routing', holder }, menu: [{ section: 'rules', href: `/engine/${name}` }] }) as unknown as ModuleRow;
const other = { name: 'freevpn', state: 'running', menu: [{ section: 'rules', href: '/x' }] } as unknown as ModuleRow;
const clean = { dns: [], peers: [peer('p2', 'Телефон')] };
const laptop = peer('p3', 'Ноутбук', { dns: ['1.1.1.1'] });

describe('маршрутизация клиентов (Т1)', () => {
	it.each([
		['список не прочитан', null, clean, { kind: 'unknown' }],
		['движка нет', [other], clean, { kind: 'off', href: '/updates' }],
		['движок остановлен', [engine('firc', 'stopped')], clean, { kind: 'off', href: '/engine/firc' }],
		[
			'модуль работает, движок выключен',
			[{ ...engine('firc', 'running'), exclusive: { group: 'routing' } }],
			clean,
			{ kind: 'off', href: '/engine/firc' },
		],
		['движок работает, DNS — роутер', [engine('firc', 'running')], clean, { kind: 'rules', href: '/engine/firc' }],
		[
			'DNS сервера не роутер',
			[engine('shoes', 'running')],
			{ ...clean, dns: ['9.9.9.9'] },
			{ kind: 'bypass', href: '/engine/shoes', server: ['9.9.9.9'], clients: [] },
		],
		[
			'свой DNS у одного клиента — по имени',
			[engine('firc', 'running')],
			{ dns: [], peers: [...clean.peers, laptop] },
			{ kind: 'bypass', href: '/engine/firc', server: [], clients: ['Ноутбук'] },
		],
	])('%s', (_, modules, server, expected) => {
		expect(routingOf(modules, server)).toEqual(expected);
	});

	it('вписанный адрес роутера — тот же роутер, и у клиента', () => {
		const at = '192.168.1.1';
		const mine = { dns: [at], peers: [peer('p4', 'Дача', { dns: [at] }), laptop] };
		expect(routingOf([engine('firc', 'running')], mine, at)).toMatchObject({ kind: 'bypass', server: [], clients: ['Ноутбук'] });
		expect(routingOf([engine('firc', 'running')], { ...mine, peers: [mine.peers[0]] }, at).kind).toBe('rules');
	});
});
