import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { badgeOf, cardOf, fallbackOf, hostOf, nodesView, openSites, sitesView, usedBy } from './tunnelCards';
import { group, live, node, tunnel } from './fixtures.test-helper';

const ctx = { interfaces: [{ id: 'nwg0', name: 'WAN' }], tunnels: [tunnel('nl', { description: 'NL Нидерланды' })], states: [], coreTunnels: [] };
const sub = tunnel('s', { description: 'Подписка', sources: [{ kind: 'subscription', url: 'https://u:key@host.example:8443/path?token=1' }] });
const bypass = tunnel('b', { description: 'Обход без сервера', desync: true, desyncFallback: 'nl' });
const row = (key: string, wins: number, at: number, proto: 'tcp' | 'quic' = 'tcp', closed = false) => ({ key, wins, at, proto, closed });

describe('карточка прокси FIRC', () => {
	// Мутации: вернуть адрес целиком; показать учётные данные.
	it('turns a subscription address into its host only', () => {
		expect(hostOf('https://u:key@host.example:8443/path?token=1#x')).toBe('host.example:8443');
		expect(hostOf('not a url')).toBe('');
		expect(cardOf({ ...sub, description: '' }).title).toBe('host.example:8443');
		expect(cardOf({ ...sub, description: '', sources: [{ kind: 'link', link: 'vless://secret@a' }] }).title).toBe(sub.device);
	});

	// Мутации: перепутать значок или пояснение.
	it('names what the proxy is, as the mockup does', () => {
		expect(cardOf(sub)).toEqual({ icon: 'layers', title: 'Подписка', note: m.m_firc_proxy_by_sub() });
		expect(cardOf(bypass)).toEqual({ icon: 'shield', title: 'Обход без сервера', note: m.m_firc_desync_note() });
		const link = { kind: 'link' as const };
		expect(cardOf({ ...sub, sources: [link] }).note).toBe(m.m_firc_proxy_by_link());
		expect(cardOf({ ...sub, sources: [link, { kind: 'subscription' }] }).note).toBe(m.m_firc_proxy_by_both());
	});

	// Мутации: выключенный не «Выключен»; ошибку показать «ok»; забытый отказ роутера.
	it('puts the state on the badge', () => {
		const badge = (status: Parameters<typeof live>[1]) => badgeOf(sub, live('s', status));
		expect(badgeOf({ ...sub, enable: false }, live('s'))).toEqual({ state: 'off', text: m.tunnel_state_off() });
		expect(badgeOf(sub, undefined)).toBeUndefined();
		expect(badge({ status: 'up' })).toEqual({ state: 'ok', text: m.m_firc_state_working() });
		expect(badge({ status: 'no_node' })).toEqual({ state: 'err', text: m.m_firc_proxy_no_node() });
		expect(badge({ status: 'waiting' })).toEqual({ state: 'warn', text: m.m_firc_proxy_waiting() });
		expect(badge({ status: 'router', router: { state: 'foreign' } })?.state).toBe('err');
		expect(badge({ status: 'router', router: { state: 'pending' } })?.state).toBe('warn');
	});

	// Мутации: четвёртый работающий не считать; задержка из одного рукопожатия; нет фоновой скорости — не брать замер.
	it('shows three working nodes, the rest by count and the reserve', () => {
		const active = (name: string, over = {}) => node(name, 'active', over);
		const state = live('s', {
			nodes: [
				active('NL-3', { check: { handshakeMs: 41, firstByteMs: 52 }, speed: { mbps: 186 } }),
				active('DE-1', { check: { handshakeMs: null, firstByteMs: 52 } }),
				active('FR-1', { check: { handshakeMs: 41, firstByteMs: null } }),
				active('IT-1'),
				node('x', 'reserve'),
				node('y', 'down'),
			],
		});
		const view = nodesView(state, [{ key: 'DE-1', name: 'DE-1', speed: { down: 90, up: 1 } }]);
		expect(view.active.map((n) => [n.name, n.ms, n.mbps])).toEqual([
			['NL-3', 93, 186],
			['DE-1', 52, 90],
			['FR-1', undefined, undefined],
		]);
		expect(view).toMatchObject({ more: 1, reserve: ['x'], down: [], fastest: 186 });
	});

	// Мутации: молчать, почему не работает; показывать «работающих» у стоящего туннеля; не чистить адрес.
	it('says why nothing works', () => {
		const nodes = [node('NL', 'down', { check: { why: 'refused by http://h/p?k=1' } }), node('DE', 'down'), node('FI', 'down'), node('A', 'active')];
		const view = nodesView(live('s', { status: 'no_node', nodes, subscriptions: [{ name: 's', error: 'x http://h/p?k=1 y' }] }), []);
		expect(view.active).toEqual([]);
		expect(view.down).toEqual([
			{ key: 'NL', name: 'NL', why: 'refused by …' },
			{ key: 'DE', name: 'DE', why: m.m_proxy_node_down() },
		]);
		expect(view.problems).toEqual([m.m_proxy_sub_error({ why: 'x … y' })]);
	});

	// Мутации: считать неудачные и закрытые; не склеивать протоколы; старые первыми.
	it('takes the two sites opened last', () => {
		const rows = [row('old.com', 1, 1), row('youtube.com', 2, 30, 'tcp'), row('youtube.com', 1, 20, 'quic'), row('discord.com', 1, 25), row('bad.com', 0, 99), row('shut.com', 3, 99, 'quic', true)];
		expect(openSites(rows).map((s) => s.key)).toEqual(['youtube.com', 'discord.com', 'old.com']);
		expect(openSites(rows)[0].protos).toEqual(['TCP', 'QUIC']);
	});

	// Мутации: брать общий счёт из таблицы; не вычитать показанные; пропустить «способа нет».
	it('counts the rest from fircd, the misses from the table', () => {
		const view = sitesView(214, [row('a.com', 1, 2), row('b.com', 1, 1), row('c.com', 1, 0), row('n.com', 0, 0)]);
		expect(view.sites.map((s) => s.key)).toEqual(['a.com', 'b.com']);
		expect(view.rest).toBe(`${m.m_firc_sites_open({ count: 212 })}, ${m.m_firc_sites_missed({ count: 1 })}`);
		expect(sitesView(undefined, [row('a.com', 1, 1)]).rest).toBe('');
	});

	// Мутации: имя по id; не узнать интерфейс.
	it('names the fallback with its flag', () => {
		expect(fallbackOf(bypass, ctx)).toEqual({ code: 'NL', name: 'NL Нидерланды' });
		expect(fallbackOf({ ...bypass, desyncFallback: 'iface:nwg0' }, ctx)).toEqual({ code: null, name: 'WAN' });
		expect(fallbackOf({ ...bypass, desyncFallback: undefined }, ctx)).toBeNull();
	});

	// Мутации: сверять по id вместо устройства; терять группу с запасным.
	it('finds the groups that go through its device', () => {
		const groups = [group('a', { interface: ['nwg0', sub.device], icon: 'youtube' }), group('b', { interface: sub.id })];
		expect(usedBy(sub, groups)).toEqual([{ title: 'a', href: '/engine/firc/groups/a', icon: 'youtube' }]);
	});
});
