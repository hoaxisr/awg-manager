// Строки раздела сервера WireGuard. Основные случаи managed (адрес, endpoint,
// WAN IP, выход с сегментами, политика, сводка Jc, посторонний ACL) проверяет
// WgServerSection.test; здесь — ветки, которые там не видны.
import { readFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { ruleFor } from '$lib/test-utils/cssRules';
import type { ManagedServer, WireguardServer } from '$lib/types';

const api = vi.hoisted(() => ({ getManagedServerASC: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api }));

import WgServerRows from './WgServerRows.svelte';

const managed: ManagedServer = {
	interfaceName: 'Wireguard5',
	description: 'Дом',
	address: '10.8.0.1',
	mask: '255.255.255.0',
	listenPort: 51820,
	natMode: 'internet-only',
	policy: '',
	peers: [],
};

function system(over: Partial<WireguardServer> = {}): WireguardServer {
	return {
		id: 'Wireguard0',
		interfaceName: 'Wireguard0',
		description: 'VPN',
		status: 'up',
		connected: true,
		mtu: 1420,
		address: '172.16.6.1',
		mask: '255.255.255.0',
		publicKey: 'pub',
		listenPort: 41495,
		peers: [],
		natMode: 'full',
		policy: 'none',
		...over,
	};
}

const common = { clientHost: '203.0.113.7', wanFailed: false, lanSegmentOptions: [], ascRev: 0 };
const value = (label: string) => screen.getByText(label).closest('.kv-row')!.querySelector('.kv-value')!.textContent?.trim();

beforeEach(() => {
	vi.clearAllMocks();
	api.getManagedServerASC.mockResolvedValue({ jc: 0, jmin: 0, jmax: 0, s1: 0, s2: 0, h1: '', h2: '', h3: '', h4: '' });
});
afterEach(() => cleanup());

describe('WgServerRows: системный', () => {
	it('адрес и порт; NAT включён; политика по умолчанию; строки маскировки нет', () => {
		render(WgServerRows, { props: { kind: 'system', server: system(), ...common } });
		expect(value(m.servers_wg_row_address())).toBe(`172.16.6.1/24 · ${m.servers_wg_port({ port: 41495 })}`);
		expect(value(m.servers_wg_row_endpoint())).toBe('203.0.113.7:41495');
		expect(value(m.servers_wg_row_egress())).toBe(m.servers_wg_egress_nat_on());
		expect(value(m.servers_policy_title())).toBe(m.servers_policy_default());
		expect(screen.queryByText(m.tunnel_detail_tab_obfuscation())).toBeNull();
		expect(api.getManagedServerASC).not.toHaveBeenCalled();
	});

	it('адреса нет (сервер выключен) — прочерк, не «/0»', () => {
		render(WgServerRows, { props: { kind: 'system', server: system({ address: '', mask: '' }), ...common } });
		expect(value(m.servers_wg_row_address())).toBe(`— · ${m.servers_wg_port({ port: 41495 })}`);
	});

	it('длинный адрес для клиентов переносится, а не вылезает из колонки (телефон)', () => {
		render(WgServerRows, { props: { kind: 'system', server: system(), ...common, clientHost: 'impod.netcraze.pro' } });
		const appCss = readFileSync(`${process.cwd()}/src/app.css`, 'utf8');
		const el = screen.getByText(m.servers_wg_row_endpoint()).closest('.kv-row')!.querySelector('.kv-mono');
		expect(ruleFor(appCss, '.kv-mono', el)).toMatch(/overflow-wrap:\s*anywhere/);
	});

	it('без NAT; политика не прочитана — «неизвестно»', () => {
		render(WgServerRows, {
			props: { kind: 'system', server: system({ natMode: 'none', policyKnown: false }), ...common },
		});
		expect(value(m.servers_wg_row_egress())).toBe(m.servers_wg_egress_none());
		expect(value(m.servers_policy_title())).toBe(m.servers_wg_policy_unknown());
	});

	it('адрес для клиентов — KeenDNS: ссылка на домен', () => {
		render(WgServerRows, {
			props: { kind: 'system', server: system({ keenDnsDomain: 'me.keenetic.pro', keenDnsDirect: true }), ...common, clientHost: 'me.keenetic.pro' },
		});
		const a = screen.getByRole<HTMLAnchorElement>('link', { name: 'me.keenetic.pro:41495' });
		expect(a.href).toBe('https://me.keenetic.pro/');
	});
});

describe('WgServerRows: наш сервер', () => {
	it('только интернет; маскировки нет — «без маскировки»', async () => {
		render(WgServerRows, { props: { kind: 'managed', server: managed, ...common } });
		expect(value(m.servers_wg_row_egress())).toBe(m.servers_wg_egress_internet());
		await waitFor(() => expect(screen.getByText(m.servers_wg_obf_none())).toBeTruthy());
	});

	it('ascRev вырос (окно маскировки записало) — сводка перечитывается', async () => {
		const view = render(WgServerRows, { props: { kind: 'managed', server: managed, ...common } });
		await waitFor(() => expect(api.getManagedServerASC).toHaveBeenCalledTimes(1));
		api.getManagedServerASC.mockResolvedValue({ jc: 5, jmin: 40, jmax: 70, s1: 1, s2: 2, h1: '1', h2: '2', h3: '3', h4: '4' });
		await view.rerender({ kind: 'managed', server: managed, ...common, ascRev: 1 });
		await waitFor(() => expect(screen.getByText('Jc 5')).toBeTruthy());
		expect(api.getManagedServerASC).toHaveBeenCalledTimes(2);
	});
});
