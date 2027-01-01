// Раздел целиком: настоящие стор и запросы, подменён только `fetch`.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { get } from 'svelte/store';

vi.mock('$app/stores', async () => ({ page: (await import('svelte/store')).writable({ url: new URL('http://router/free-vpn') }) }));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));

import { m } from '$lib/i18n';
import Page from '../../../routes/(m-freevpn)/free-vpn/+page.svelte';
import { notifications } from '$lib/stores/notifications';
import { event } from '$lib/test-utils/coreStream';
import { sys } from '$lib/utils/backendAvailability.test-helper';
import type { AddressHolder, FreevpnState, ScanRoute, TunnelTarget } from './api';
import { STATE_DONE, TARGETS, parseState, parseTargets } from './fixtures.test-helper';
import type { ProtonAccount } from './protonApi';
import { auto, check, down, status } from './rows.test-helper';

const [own] = parseTargets(TARGETS).targets;
const WARP: TunnelTarget = { ...own, mode: 'native' };
const PROTON: TunnelTarget = { ...own, id: 't-p', name: 'ProtonVPN', mode: 'native', isWarp: false, isProton: true, endpoint: '1.1.1.1:51820', colo: 'Amsterdam', addressV4: '10.2.0.2' };
const ACCOUNT: ProtonAccount = {
	source: 'free',
	certExpiresUnix: 1900000000,
	expired: false,
	serversAtUnix: 1,
	hasSession: true,
	servers: [
		{ name: 'NL-FREE#4', country: 'NL', city: 'Amsterdam', load: 10, endpoint: '1.1.1.1:51820' },
		{ name: 'JP-FREE#2', country: 'JP', city: 'Tokyo', load: 20, endpoint: '2.2.2.2:51820' },
	],
};
const WARP_ROUTE: ScanRoute = { name: 'nwg3', label: 'WARP HEL', kind: 'warp', up: true, tunnelId: WARP.id };
const VIA_WARP = { protonApiRoute: { ifname: 'nwg3', dns: ['1.1.1.1', '8.8.8.8'] } };

let state: FreevpnState;
let targets: TunnelTarget[];
let routes: ScanRoute[];
let holders: AddressHolder[];
let checks: ReturnType<typeof check>;
let known: typeof holders;
let sent: [string, unknown][];
const answers = new Map<string, () => Response>();

const json = (body: unknown, code = 200) => new Response(JSON.stringify(body), { status: code });
const refuse = (path: string, code: string, details?: unknown) => answers.set(path, () => json({ code, message: 'дословный ответ', details }, 502));

async function fetchMock(url: string, init: RequestInit = {}): Promise<Response> {
	const path = url.replace('/api/m/freevpn', '').replace(/\?.*/, '');
	const body = init.body ? JSON.parse(String(init.body)) : undefined;
	if (init.method !== 'GET') sent.push([path, body]);
	const reply = answers.get(path);
	if (reply) return reply();
	const replies: Record<string, () => unknown> = {
		'/state': () => state,
		'/targets': () => {
			// Подключения роутера модуль перечитывает только по этой просьбе.
			if (url.includes('fresh=true')) known = holders;
			return { targets, obfuscationSources: [], routes, usedIpv4: known.map((h) => h.address), usedIpv4By: known };
		},
		'/api/tunnels': () => targets.map((t) => ({ id: t.id, name: t.name, wan: t.isProton ? { tunnel: WARP.id } : 'auto', enabled: true, state: 'running', rx: 0, tx: 0, stale: false, check: checks })),
		'/api/wan': () => [{ id: 'PPPoE0', label: 'Ростелеком', up: true }],
		'/api/system': () => sys(true, true),
		'/api/pingcheck/log': () => ({ entries: [], next: 0 }),
		'/config': () => (state = { ...state, config: { ...state.config, protonApiRoute: body.protonApiRoute ?? undefined } }).config,
		'/proton/connect': () => (state = { ...state, proton: ACCOUNT }).proton,
		'/proton/import': () => (state = { ...state, proton: { ...ACCOUNT, source: 'custom' } }).proton,
		'/proton/ping': () => (state = { ...state, proton: { ...ACCOUNT, servers: [{ ...ACCOUNT.servers[1], pingMs: 30 }, ACCOUNT.servers[0]] } }).proton,
		'/proton/delete': () => (state = { ...state, proton: null }) && {},
		'/apply': () => {
			targets = [...targets.filter((t) => !t.isProton), { ...PROTON, endpoint: body.endpoint }];
			return { tunnelId: PROTON.id };
		},
	};
	// Прочего страница от ядра не ждёт: меню — без модулей.
	return replies[path] ? json(replies[path]() ?? {}) : new Response(null, { status: 204 });
}

const settle = () => vi.advanceTimersByTimeAsync(0);
async function open(over: Partial<FreevpnState> = {}, list: TunnelTarget[] = [WARP]) {
	state = { ...state, ...over };
	targets = list;
	render(Page);
	await settle();
}
const buttons = (name: string | RegExp) => screen.queryAllByRole<HTMLButtonElement>('button', { name });
/** Последняя с этим именем: раздел ProtonVPN — под WARP, окно — поверх. */
async function press(name: string | RegExp) {
	const b = buttons(name).at(-1)!;
	expect(b.disabled, String(name)).toBe(false);
	b.click();
	await settle();
}
async function pick(field: string, option: string) {
	await fireEvent.click(buttons(field).at(-1)!);
	await fireEvent.click(screen.getByRole('option', { name: option }));
}
async function agreeAndLogin() {
	screen.getByRole('checkbox', { name: m.m_freevpn_proton_guest_agree() }).click();
	await settle();
	await press('Войти');
}
const text = () => document.body.textContent?.replace(/\s+/g, ' ') ?? '';
const errors = () => get(notifications).filter((n) => n.type === 'error').map((n) => n.message);
const paths = () => sent.map(([path]) => path);

beforeEach(() => {
	vi.useFakeTimers();
	vi.stubGlobal('fetch', vi.fn(fetchMock));
	state = { ...parseState(STATE_DONE), proton: null, autoswap: [auto({ tunnelId: WARP.id }), auto({ tunnelId: PROTON.id })] };
	checks = check();
	routes = [WARP_ROUTE];
	holders = [];
	sent = [];
	answers.clear();
});
afterEach(() => {
	cleanup();
	notifications.clearAll();
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

describe('ProtonVPN sign-in', () => {
	it('needs consent and keeps the route as it is', async () => {
		await open();
		expect(buttons('Войти')[0].disabled).toBe(true);
		await agreeAndLogin();
		expect(sent).toEqual([['/proton/connect', {}]]);
		expect(text()).toContain('Вход выполнен');
	});

	it('a replaced address offers a working tunnel; the route goes with the second try', async () => {
		refuse('/proton/connect', 'freevpn.proton_spoofed');
		await open();
		await agreeAndLogin();
		expect(text()).toContain('Похоже, провайдер подменяет адрес Proton');
		expect(text()).not.toContain('дословный ответ');
		expect(buttons('Войти через')[0].textContent).toContain('WARP HEL');
		answers.clear();
		sent = [];
		await press(m.common_retry());
		expect(sent).toEqual([['/proton/connect', VIA_WARP]]);
	});

	it('a tunnel that did not help is named, another one is offered', async () => {
		refuse('/proton/connect', 'freevpn.proton_spoofed');
		routes = [WARP_ROUTE, { ...WARP_ROUTE, name: 'nwg5', label: 'Дача', kind: 'tunnel', tunnelId: 't-d' }];
		await open();
		await agreeAndLogin();
		await press(m.common_retry());
		expect(text()).toContain('Через «WARP HEL» Proton тоже недоступен');
		expect(buttons('Войти через')[0].textContent).toContain('Дача');
	});

	it('a refusal that is not about the route is retried the same way', async () => {
		refuse('/proton/connect', 'freevpn.proton_spoofed');
		await open();
		await agreeAndLogin();
		refuse('/proton/connect', 'freevpn.proton_rate_limited');
		await press(m.common_retry());
		await press(m.common_retry());
		expect(sent.at(-1)).toEqual(['/proton/connect', VIA_WARP]);
	});

	it('a refusal after the account was saved shows the account and its route', async () => {
		refuse('/proton/connect', 'freevpn.proton_spoofed');
		await open();
		await agreeAndLogin();
		answers.set('/proton/connect', () => {
			state = { ...state, proton: { ...ACCOUNT, servers: [] }, config: { ...state.config, protonApiRoute: VIA_WARP.protonApiRoute } };
			return json({ code: 'freevpn.proton_upstream_error', message: 'x' }, 502);
		});
		await press(m.common_retry());
		expect(text()).toContain(m.m_freevpn_proton_no_servers());
		expect(errors()).toEqual([m.m_freevpn_err_proton_upstream_error()]);
		await press(m.m_more_show());
		expect(text()).toContain(`${m.m_freevpn_proton_via()} WARP HEL`);
	});

	it('a rate limit is about time, not about the route', async () => {
		refuse('/proton/connect', 'freevpn.proton_rate_limited');
		await open();
		await agreeAndLogin();
		expect(text()).toContain(m.m_freevpn_err_proton_rate_limited());
		expect(buttons('Войти через')).toEqual([]);
	});

	it('several files go in one request; a bad one is explained in the window', async () => {
		await open();
		await press(m.m_freevpn_proton_import_open());
		const files = ['a', 'b'].map((k) => new File([`[Interface]\nPrivateKey = ${k}`], `${k}.conf`));
		await fireEvent.change(screen.getByTestId('file-link'), { target: { files } });
		await vi.waitFor(() => expect(text()).toContain('a, b'));
		refuse('/proton/import', 'freevpn.invalid_input');
		await press(m.m_freevpn_proton_import_save());
		expect(sent).toEqual([['/proton/import', { confs: ['[Interface]\nPrivateKey = a', '[Interface]\nPrivateKey = b'] }]]);
		expect(text()).toContain(m.m_freevpn_proton_import_bad());
		refuse('/proton/import', 'freevpn.invalid_input', { conf: 2 });
		await press(m.m_freevpn_proton_import_save());
		expect(text()).toContain('Файл «b» не подошёл');
		// Список после отказа поправили: имя — от отправленного.
		await press(m.m_freevpn_proton_import_clear());
		expect(text()).toContain('Файл «b» не подошёл');
		await fireEvent.input(screen.getByLabelText(m.m_freevpn_proton_import_paste()), { target: { value: 'не то' } });
		refuse('/proton/import', 'freevpn.invalid_input', { conf: 1 });
		await press(m.m_freevpn_proton_import_save());
		expect(text()).toContain('Вставленный текст не подошёл');
		answers.clear();
		await press(m.m_freevpn_proton_import_save());
		expect(screen.queryByRole('dialog')).toBeNull();
	});
});

describe('ProtonVPN connection', () => {
	it('is created with the server and the way that are shown', async () => {
		await open({ proton: ACCOUNT });
		await pick(m.m_freevpn_proton_through(), 'WARP HEL');
		await press(m.m_freevpn_proton_ping());
		expect(sent).toEqual([['/proton/ping', { wan: { tunnel: WARP.id } }]]);
		// Быстрейший встал первым — он и выбран.
		expect(text()).toContain('Токио, Япония');
		await press(m.m_freevpn_proton_connect());
		expect(sent.slice(1)).toEqual([
			['/apply', { action: 'create', provider: 'proton', endpoint: '2.2.2.2:51820', colo: 'Tokyo', mode: 'native', wan: { tunnel: WARP.id }, autoswap: true }],
		]);
		expect(buttons(m.m_freevpn_proton_connect())).toEqual([]);
	});

	it('goes through the tunnel used to sign in', async () => {
		state.config = { ...state.config, ...VIA_WARP };
		await open({ proton: ACCOUNT });
		await press(m.m_freevpn_proton_connect());
		expect(sent[0][1]).toMatchObject({ wan: { tunnel: WARP.id } });
	});

	// Мутация: сведения о роутере до формы не доходят.
	it('goes through the kernel module only where the firmware cannot', async () => {
		answers.set('/api/system', () => json(sys(false, true)));
		await open({ proton: ACCOUNT });
		await press(m.m_freevpn_proton_connect());
		expect(sent.at(-1)?.[1]).toMatchObject({ action: 'create', mode: 'kernel' });
	});

	it('switched off automatic change goes with the request that creates', async () => {
		await open({ proton: ACCOUNT });
		screen.getByRole('checkbox', { name: new RegExp(m.m_freevpn_if_down_toggle()) }).click();
		await settle();
		await press(m.m_freevpn_proton_connect());
		expect(sent).toEqual([['/apply', expect.objectContaining({ autoswap: false })]]);
	});

	it('says who holds the address; the tunnel is a link away', async () => {
		holders = [{ address: '10.2.0.2', name: 'Дача', tunnelId: 't-d' }];
		await open({ proton: ACCOUNT });
		expect(text()).toContain('Адрес 10.2.0.2 уже занят: «Дача».');
		expect(screen.getByRole('link', { name: m.m_freevpn_proton_delete_open() }).getAttribute('href')).toBe('/tunnels/t-d');
	});

	it('an address taken meanwhile is explained after the refusal', async () => {
		await open({ proton: ACCOUNT });
		expect(text()).not.toContain('10.2.0.2');
		refuse('/apply', 'freevpn.address_in_use');
		holders = [{ address: '10.2.0.2', name: 'Proton', interface: 'Wireguard4' }];
		await press(m.m_freevpn_proton_connect());
		expect(text()).toContain('Адрес 10.2.0.2 уже занят: «Proton».');
		expect(screen.queryByRole('link', { name: m.m_freevpn_proton_delete_open() })).toBeNull();
	});

	it('waits while WARP is being set up and while the key is dead', async () => {
		await open({ proton: ACCOUNT, getWarp: { ...state.getWarp, running: true, stage: 'search' } });
		const connect = () => buttons(m.m_freevpn_proton_connect())[0];
		expect(connect().disabled).toBe(true);
		expect(text()).toContain(m.m_freevpn_proton_blocked());
		state = { ...state, getWarp: { ...state.getWarp, running: false }, proton: { ...ACCOUNT, expired: true } };
		await event('freevpn.state');
		expect(connect().disabled).toBe(true);
		expect(text()).toContain(m.m_freevpn_proton_key_first());
	});

	it('the server is changed from the list, measured the way the tunnel goes', async () => {
		await open({ proton: ACCOUNT }, [WARP, PROTON]);
		await press(m.m_freevpn_switch());
		const dialog = screen.getByRole('dialog');
		expect([...dialog.querySelectorAll('tbody tr')].map((tr) => /Сейчас/.test(tr.textContent!))).toEqual([true, false]);
		await press(m.m_freevpn_proton_ping());
		await press(/JP-FREE#2/);
		expect(sent).toEqual([
			['/proton/ping', { wan: { tunnel: WARP.id } }],
			['/apply', { action: 'swap', provider: 'proton', targetId: PROTON.id, mode: 'native', endpoint: '2.2.2.2:51820', colo: 'Tokyo' }],
		]);
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('the list says that nobody answered', async () => {
		answers.set('/proton/ping', () => json(ACCOUNT));
		await open({ proton: ACCOUNT }, [WARP, PROTON]);
		await press(m.m_freevpn_switch());
		await press(m.m_freevpn_proton_ping());
		expect(text()).toContain(m.m_freevpn_proton_silent());
	});

	it('a dead key is the only trouble shown', async () => {
		checks = down();
		await open({ proton: { ...ACCOUNT, expired: true } }, [{ ...PROTON, status: status('no_link') }]);
		expect(text()).toContain('Ключ истёк');
		expect(text()).not.toContain('Сервер не отвечает');
	});
});

describe('ProtonVPN account', () => {
	const more = () => press(m.m_more_show());

	it('a new key is asked for only after a confirmation', async () => {
		await open({ proton: ACCOUNT }, [PROTON]);
		await more();
		await press(m.m_freevpn_proton_rekey());
		expect(text()).toContain('Подключение «ProtonVPN» перейдёт на новый ключ само');
		expect(sent).toEqual([]);
		await press(m.m_freevpn_proton_rekey());
		expect(sent).toEqual([['/proton/connect', {}]]);
	});

	it('files saved in spite of the refusal close the window; busy ones do not', async () => {
		await open({ proton: ACCOUNT }, [PROTON]);
		await more();
		await press(m.m_freevpn_proton_import_open());
		await fireEvent.input(screen.getByLabelText(m.m_freevpn_proton_import_paste()), { target: { value: '[Interface]' } });
		refuse('/proton/import', 'freevpn.scanner_busy');
		await press(m.m_freevpn_proton_import_save());
		expect(screen.getByRole('dialog').textContent).toContain(m.m_freevpn_err_scanner_busy());
		answers.set('/proton/import', () => {
			state = { ...state, proton: { ...ACCOUNT, source: 'custom', serversAtUnix: 2, oldKeys: true } };
			return json({ code: 'freevpn.router_refused', message: 'x' }, 502);
		});
		await press(m.m_freevpn_proton_import_save());
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(errors()).toEqual([m.m_freevpn_err_router_refused()]);
		expect(text()).toContain(m.m_freevpn_proton_moving());
	});

	it('a renewal stopped by a replaced address leads to a tunnel for the requests', async () => {
		await open({ proton: ACCOUNT, protonErrorCode: 'freevpn.proton_renew_failed', protonErrorCause: 'freevpn.proton_spoofed' }, [PROTON]);
		expect(text()).toContain(m.m_freevpn_proton_cause_spoofed());
		await press(m.m_freevpn_proton_cause_pick());
		await pick(m.m_freevpn_group_connection(), 'WARP HEL');
		await press(m.common_save());
		expect(sent).toEqual([['/config', VIA_WARP]]);
		// Туннель выбран, а причина — ещё от прошлого запроса.
		expect(text()).toContain(m.m_freevpn_proton_cause_spoofed_tunnel());
	});

	it('a refused refresh shows what the module has', async () => {
		await open({ proton: ACCOUNT }, [PROTON]);
		await more();
		answers.set('/proton/refresh', () => {
			state = { ...state, proton: { ...ACCOUNT, needKey: true } };
			return json({ code: 'freevpn.conflict', message: 'x' }, 409);
		});
		await press(m.m_freevpn_proton_refresh());
		expect(errors()).toEqual([m.m_freevpn_err_conflict()]);
		expect(text()).toContain(m.m_freevpn_proton_key_dead());
		expect(paths()).toEqual(['/proton/refresh']);
	});

	it('the account is not deleted while a connection uses it', async () => {
		await open({ proton: ACCOUNT }, [PROTON]);
		await more();
		expect(buttons(m.m_freevpn_proton_delete())[0].disabled).toBe(true);
		expect(text()).toContain('Ключом пользуется подключение «ProtonVPN»');
	});

	it('the deleted account gives way to signing in', async () => {
		await open({ proton: ACCOUNT });
		await more();
		await press(m.m_freevpn_proton_delete());
		expect(sent).toEqual([]);
		await press(m.common_delete());
		expect(paths()).toEqual(['/proton/delete']);
		expect(buttons('Войти')).toHaveLength(1);
	});
});
