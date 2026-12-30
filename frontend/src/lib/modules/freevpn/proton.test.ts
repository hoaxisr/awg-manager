import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { STATE_DONE, TARGETS, parseState, parseTargets } from './fixtures.test-helper';
import { addressTaken, detour, findServers, keyNotice, parentTunnels, protonRows, serverCountries, splitConfs, tunnelRoute, wanLabel } from './proton';
import type { ProtonAccount, ProtonServer } from './protonApi';

const state = parseState(STATE_DONE);
const [own, foreign] = parseTargets(TARGETS).targets;

const server = (name: string, country: string, city?: string): ProtonServer => ({ name, country, city, load: 10, endpoint: `${name}:51820` });
const SERVERS = [server('NL-FREE#4', 'NL', 'Amsterdam'), server('US-FREE#1', 'US', 'New York'), server('NL-FREE#7', 'NL', 'Amsterdam'), server('JP-FREE#2', 'JP')];
const EXPIRES = Date.UTC(2027, 0, 5, 12) / 1000;
const account = (over: Partial<ProtonAccount> = {}): ProtonAccount => ({
	source: 'free',
	certExpiresUnix: EXPIRES,
	expired: false,
	servers: SERVERS,
	serversAtUnix: 1,
	hasSession: true,
	...over,
});
const names = (query: string, country = '', locale = 'ru') => findServers(SERVERS, query, country, locale).map((s) => s.name);

describe('protonRows', () => {
	it('takes only own ProtonVPN tunnels and the country of their server', () => {
		const proton = { ...own, id: 'p', isWarp: false, isProton: true, endpoint: 'US-FREE#1:51820', colo: 'New York' };
		const rows = protonRows([own, proton, { ...proton, id: 'x', owned: false }], [], { ...state, proton: account() });
		expect(rows.map((r) => [r.id, r.vpn, r.colo, r.country])).toEqual([['p', 'ProtonVPN', 'New York', 'US']]);
	});
});

describe('findServers', () => {
	it('looks in the name, the city and the country, in both languages of the city', () => {
		expect(names('')).toEqual(SERVERS.map((s) => s.name));
		expect(names('нью')).toEqual(['US-FREE#1']);
		expect(names('new york')).toEqual(['US-FREE#1']);
		expect(names(' нидер ')).toEqual(['NL-FREE#4', 'NL-FREE#7']);
		expect(names('free#2')).toEqual(['JP-FREE#2']);
		expect(names('Париж')).toEqual([]);
	});

	it('narrows by country and keeps the order of the module', () => {
		expect(names('', 'NL')).toEqual(['NL-FREE#4', 'NL-FREE#7']);
		expect(names('new', 'NL')).toEqual([]);
	});

	it('lists countries by name with the number of servers', () => {
		expect(serverCountries(SERVERS, 'ru')).toEqual([
			{ code: 'NL', label: 'Нидерланды (2)' },
			{ code: 'US', label: 'Соединенные Штаты (1)' },
			{ code: 'JP', label: 'Япония (1)' },
		]);
	});
});

describe('addressTaken', () => {
	it('names who holds the address, or says only that it is taken', () => {
		const by = [{ address: '172.16.0.2', name: 'WARP', tunnelId: 'w' }, { address: '10.2.0.2', name: 'Дача', tunnelId: 'd' }];
		expect(addressTaken(['172.16.0.2'], by.slice(0, 1))).toBeNull();
		expect(addressTaken(['172.16.0.2', '10.2.0.2'], by)).toMatchObject({ name: 'Дача', tunnelId: 'd' });
		expect(addressTaken(['10.2.0.2'], by.slice(0, 1))).toEqual({ name: '' });
	});
});

describe('the way to connect', () => {
	it('only own tunnels run by the router can be a parent', () => {
		const list = [own, { ...own, id: 'n', mode: 'native' as const }, { ...foreign, mode: 'native' as const }, { ...own, id: 'p', mode: 'native' as const, isProton: true }];
		expect(parentTunnels(list).map((t) => t.id)).toEqual(['n']);
	});

	it('the detour is the first working tunnel, not a router connection', () => {
		const route = (name: string, kind: 'wan' | 'warp', up: boolean) => ({ name, label: name, kind, up });
		expect(detour([route('ppp0', 'wan', true), route('a', 'warp', false), route('b', 'warp', true)], '')).toBe('b');
		expect(detour([route('b', 'warp', true), route('c', 'warp', true)], 'b')).toBe('c');
		expect(detour([route('ppp0', 'wan', true)], '')).toBe('');
		expect(tunnelRoute([route('ppp0', 'wan', true)], 'ppp0')).toBeUndefined();
	});

	it('wanLabel names the connection', () => {
		const wans = [{ id: 'PPPoE0', label: 'Ростелеком', up: true }];
		expect(wanLabel('auto', wans, [])).toBe(m.tunnel_detail_isp_auto());
		expect(wanLabel({ iface: 'PPPoE0' }, wans, [])).toBe('Ростелеком');
		expect(wanLabel({ tunnel: 't-gone' }, wans, [])).toBe('t-gone');
	});
});

describe('splitConfs', () => {
	it('cuts pasted text into files', () => {
		const a = '[Interface]\nPrivateKey = a\n\n[Peer]\nEndpoint = 1.1.1.1:51820';
		const b = ' [interface]\nPrivateKey = b\n[Peer]\nEndpoint = 2.2.2.2:51820';
		expect(splitConfs(`# мои файлы\n${a}\n\n${b}\n`)).toEqual([a, b.trim()]);
	});

	it('text without a file goes as is, empty text does not go', () => {
		expect(splitConfs(' не то ')).toEqual(['не то']);
		expect(splitConfs(' \n ')).toEqual([]);
	});
});

describe('keyNotice', () => {
	const notice = (over: Partial<ProtonAccount>, codes = {}) => keyNotice(account(over), codes, false);

	it('is silent while all is well', () => expect(notice({})).toBeNull());

	it('an expired key comes before everything else', () => {
		const n = notice({ expired: true, oldKeys: true }, { protonErrorCode: 'freevpn.proton_renew_failed' });
		expect(n).toMatchObject({ tone: 'error', fix: 'rekey' });
		expect(n?.title).toContain('5 января 2027');
	});

	it('a rejected key of own files is replaced with files, not with a guest key', () => {
		expect(notice({ needKey: true, source: 'custom', certExpiresUnix: 0 })).toMatchObject({ tone: 'error', title: m.m_freevpn_proton_key_dead(), fix: 'import' });
		expect(notice({}, { protonErrorCode: 'freevpn.proton_need_key' })).toMatchObject({ tone: 'error', fix: 'rekey' });
	});

	it('moving to the new key goes on its own; a refusal is explained', () => {
		expect(notice({ oldKeys: true })).toMatchObject({ title: m.m_freevpn_proton_moving(), fix: null });
		expect(notice({ oldKeys: true }, { protonMoveErrorCode: 'freevpn.router_refused' })).toMatchObject({
			title: m.m_freevpn_proton_move_failed(),
			text: m.m_freevpn_err_router_refused(),
			fix: 'refresh',
		});
	});

	it('a failed renewal says until when the key works', () => {
		expect(notice({}, { protonErrorCode: 'freevpn.proton_renew_failed' })?.text).toMatch(/до 5 января 2027 г\., /);
	});

	it('the cause comes first; only a replaced address asks for a tunnel', () => {
		const renew = (cause: string) => notice({}, { protonErrorCode: 'freevpn.proton_renew_failed', protonErrorCause: `freevpn.${cause}` })!;
		expect(renew('proton_rate_limited')).toMatchObject({ detour: false, fix: 'refresh' });
		expect(renew('proton_rate_limited').text).toMatch(new RegExp(`^${m.m_freevpn_err_proton_rate_limited()} Нынешний ключ`));
		expect(renew('proton_spoofed').detour).toBe(true);
		expect(notice({ expired: true }, { protonErrorCause: 'freevpn.proton_spoofed' })).toMatchObject({ detour: true, fix: 'rekey' });
		expect(notice({}, { protonErrorCode: 'freevpn.proton_servers_refresh_failed', protonErrorCause: 'freevpn.proton_upstream_error' })?.text).toBe(
			m.m_freevpn_err_proton_upstream_error(),
		);
	});

	it('a move that waits for the server list asks for a tunnel too; one on its way does not', () => {
		const move = (codes = {}) => notice({ oldKeys: true }, { protonErrorCause: 'freevpn.proton_spoofed', ...codes })?.detour;
		expect(move({ protonMoveErrorCode: 'freevpn.proton_servers_empty' })).toBe(true);
		expect(move()).toBe(false);
	});

	it('without a session there is nothing to refresh with', () => {
		expect(notice({ servers: [] })?.fix).toBe('refresh');
		expect(notice({ servers: [], hasSession: false })?.fix).toBeNull();
	});
});
