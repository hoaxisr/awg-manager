// «Сохранить» окна сервера (вариант А): изменённые группы — существующими
// запросами по очереди; первая ошибка останавливает цепочку, применённое
// не откатывается.
import { describe, expect, it, vi } from 'vitest';
import { m } from '$lib/i18n';
import type { ServersSnapshot } from '$lib/stores/servers';
import {
	newServerDraft,
	saveManagedServer,
	saveSystemServer,
	systemIngressOn,
	type WgSaveDeps,
	type WgServerDraft,
	type WgSystemSaveDeps,
} from './wgServerSave';

const snap: ServersSnapshot = { servers: [], managed: [], managedStats: {} };

function saved(over: Partial<WgServerDraft> = {}): WgServerDraft {
	return {
		description: 'Дом',
		address: '10.8.0.1',
		mask: '24',
		listenPort: 51820,
		mtu: 1376,
		endpoint: '',
		generateAsc: false,
		awg31: false,
		natMode: 'full',
		lanSegments: [],
		policy: 'none',
		ingress: false,
		...over,
	};
}

function deps(over: Partial<WgSaveDeps> = {}) {
	const calls: string[] = [];
	const step = (name: string) => vi.fn(async () => (calls.push(name), snap));
	const api = {
		createManagedServer: vi.fn(async () => (calls.push('create'), { interfaceName: 'Wireguard7' })),
		getManagedServers: vi.fn(async () => []),
		updateManagedServer: step('basic'),
		setManagedServerNATMode: step('nat'),
		setManagedServerLANSegments: step('lan'),
		setManagedServerPolicy: step('policy'),
	};
	const d = {
		id: 'Wireguard5',
		supportsAwg31: false,
		api,
		apply: vi.fn(),
		setIngress: vi.fn(async () => void calls.push('ingress')),
		...over,
	} as unknown as WgSaveDeps;
	return { d, api, calls };
}

function apiError(code: string, message: string): Error {
	return Object.assign(new Error(message), { status: 400, body: { success: false, code, message } });
}

describe('saveManagedServer: правка', () => {
	it('без правок — ни одного запроса', async () => {
		const { d, calls } = deps();
		expect(await saveManagedServer(saved(), saved(), d)).toEqual({ ok: true, id: 'Wireguard5' });
		expect(calls).toEqual([]);
	});

	it('вызываются только изменённые группы, по порядку', async () => {
		const { d, calls, api } = deps();
		const res = await saveManagedServer(saved({ policy: 'Policy0', natMode: 'none' }), saved(), d);
		expect(res.ok).toBe(true);
		expect(calls).toEqual(['nat', 'policy']);
		expect(api.setManagedServerNATMode).toHaveBeenCalledWith('Wireguard5', 'none');
		expect(api.setManagedServerPolicy).toHaveBeenCalledWith('Wireguard5', 'Policy0');
		expect(d.apply).toHaveBeenCalledTimes(2);
	});

	it('basic — один updateManagedServer: адрес, маска, порт, MTU; имя и endpoint — только изменённые', async () => {
		const { d, api } = deps();
		await saveManagedServer(saved({ listenPort: 51821 }), saved(), d);
		expect(api.updateManagedServer).toHaveBeenCalledTimes(1);
		expect(api.updateManagedServer).toHaveBeenCalledWith('Wireguard5', {
			address: '10.8.0.1',
			mask: '24',
			listenPort: 51821,
			mtu: 1376,
		});
		await saveManagedServer(saved({ description: 'Офис', endpoint: 'vpn.example.com' }), saved(), d);
		expect(api.updateManagedServer).toHaveBeenLastCalledWith('Wireguard5', {
			address: '10.8.0.1',
			mask: '24',
			listenPort: 51820,
			mtu: 1376,
			description: 'Офис',
			endpoint: 'vpn.example.com',
		});
	});

	// N3: порт и MTU сменили под открытым окном, пользователь правил только имя.
	it('basic: нетронутые поля — текущие из стора, а не на момент открытия', async () => {
		const { d, api } = deps({ live: saved({ listenPort: 51830, mtu: 1400 }) });
		await saveManagedServer(saved({ description: 'Офис' }), saved(), d);
		expect(api.updateManagedServer).toHaveBeenCalledWith('Wireguard5', {
			address: '10.8.0.1',
			mask: '24',
			listenPort: 51830,
			mtu: 1400,
			description: 'Офис',
		});
	});

	it('basic: изменённое пользователем побеждает текущее', async () => {
		const { d, api } = deps({ live: saved({ listenPort: 51830, mtu: 1400 }) });
		await saveManagedServer(saved({ listenPort: 51840 }), saved(), d);
		expect(api.updateManagedServer).toHaveBeenCalledWith('Wireguard5', expect.objectContaining({ listenPort: 51840, mtu: 1400 }));
	});

	it('пробелы вокруг адреса для клиентов — не правка', async () => {
		const { d, calls } = deps();
		await saveManagedServer(saved({ endpoint: 'vpn.example.com ' }), saved({ endpoint: 'vpn.example.com' }), d);
		expect(calls).toEqual([]);
	});

	it('порядок сегментов LAN — не правка', async () => {
		const { d, calls } = deps();
		await saveManagedServer(saved({ lanSegments: ['b', 'a'] }), saved({ lanSegments: ['a', 'b'] }), d);
		expect(calls).toEqual([]);
	});

	it('ошибка на policy: остановка, applied — применённые изменённые, sing-box не вызван', async () => {
		const { d, api, calls } = deps();
		api.setManagedServerPolicy.mockRejectedValueOnce(new Error('policy busy'));
		const draft = saved({ mtu: 1400, natMode: 'internet-only', lanSegments: ['Home'], policy: 'P', ingress: true });
		const res = await saveManagedServer(draft, saved(), d);
		expect(res).toEqual({ ok: false, id: 'Wireguard5', error: new Error('policy busy'), applied: ['basic', 'nat', 'lan'] });
		expect(calls).toEqual(['basic', 'nat', 'lan']);
		expect(d.setIngress).not.toHaveBeenCalled();
	});

	it('applied — только изменённые группы', async () => {
		const { d, api } = deps();
		api.setManagedServerPolicy.mockRejectedValueOnce(new Error('x'));
		const res = await saveManagedServer(saved({ lanSegments: ['Home'], policy: 'P' }), saved(), d);
		expect(res).toMatchObject({ ok: false, applied: ['lan'] });
	});

	it('sing-box — последним, по id сервера', async () => {
		const { d, calls } = deps();
		await saveManagedServer(saved({ ingress: true, natMode: 'none' }), saved(), d);
		expect(calls).toEqual(['nat', 'ingress']);
		expect(d.setIngress).toHaveBeenCalledWith('Wireguard5', true);
	});
});

describe('saveManagedServer: создание', () => {
	it('create с полями формы, затем изменённое относительно созданного (NAT full)', async () => {
		const { d, api, calls } = deps({ id: null });
		const draft = { ...newServerDraft(51821), description: 'Офис', natMode: 'none' as const, policy: 'P' };
		const res = await saveManagedServer(draft, null, d);
		expect(res).toEqual({ ok: true, id: 'Wireguard7' });
		expect(calls).toEqual(['create', 'nat', 'policy']);
		expect(api.createManagedServer).toHaveBeenCalledWith({
			address: draft.address,
			mask: draft.mask,
			listenPort: 51821,
			description: 'Офис',
			endpoint: undefined,
			mtu: 1376,
			// Маскировка у нового сервера включена.
			generateAsc: true,
			mode: undefined,
		});
		expect(api.setManagedServerNATMode).toHaveBeenCalledWith('Wireguard7', 'none');
	});

	it('NAT full при создании не отправляется', async () => {
		const { d, calls } = deps({ id: null });
		await saveManagedServer(newServerDraft(51820), null, d);
		expect(calls).toEqual(['create']);
	});

	it('AWG 3.1 — только при generateAsc и поддержке прошивки', async () => {
		const both = { ...newServerDraft(51820), generateAsc: true, awg31: true };
		const a = deps({ id: null, supportsAwg31: true });
		await saveManagedServer(both, null, a.d);
		expect(a.api.createManagedServer.mock.calls[0]).toEqual([expect.objectContaining({ generateAsc: true, mode: '3.1' })]);

		const b = deps({ id: null, supportsAwg31: false });
		await saveManagedServer(both, null, b.d);
		expect((b.api.createManagedServer.mock.calls[0] as unknown[])[0]).toMatchObject({ mode: undefined });

		const c = deps({ id: null, supportsAwg31: true });
		await saveManagedServer({ ...both, generateAsc: false }, null, c.d);
		expect((c.api.createManagedServer.mock.calls[0] as unknown[])[0]).toMatchObject({ generateAsc: false, mode: undefined });
	});

	it('создание + сбой NAT: ok:false с id созданного', async () => {
		const { d, api } = deps({ id: null });
		api.setManagedServerNATMode.mockRejectedValueOnce(new Error('nat failed'));
		const res = await saveManagedServer({ ...newServerDraft(51820), natMode: 'none' }, null, d);
		expect(res).toEqual({ ok: false, id: 'Wireguard7', error: new Error('nat failed'), applied: ['basic'] });
	});

	it('сбой create — id нет, дальше не идёт', async () => {
		const { d, api, calls } = deps({ id: null });
		api.createManagedServer.mockRejectedValueOnce(apiError('CREATE_FAILED', 'нет'));
		const res = await saveManagedServer({ ...newServerDraft(51820), natMode: 'none' }, null, d);
		expect(res).toMatchObject({ ok: false, id: null, applied: [] });
		// Исходная ошибка: по её классу решают, что показать.
		expect(!res.ok && res.error).toMatchObject({ message: 'нет', body: { code: 'CREATE_FAILED' } });
		expect(calls).toEqual([]);
	});

	it('ASC_UNVERIFIED: сервер создан — перечитать список, взять id, продолжить; предупреждение', async () => {
		const { d, api, calls } = deps({ id: null });
		api.createManagedServer.mockRejectedValueOnce(apiError('ASC_UNVERIFIED', 'ASC не сверен'));
		api.getManagedServers.mockResolvedValueOnce([
			{ interfaceName: 'Wireguard5', address: '10.8.0.1', mask: '255.255.255.0', listenPort: 51820 },
			{ interfaceName: 'Wireguard9', address: '10.9.0.1', mask: '255.255.255.0', listenPort: 51821 },
		] as never);
		const draft = { ...newServerDraft(51821), address: '10.9.0.1', policy: 'P' };
		const res = await saveManagedServer(draft, null, d);
		expect(res).toMatchObject({ ok: true, id: 'Wireguard9', unverified: { message: 'ASC не сверен' } });
		expect(calls).toEqual(['policy']);
		expect(api.setManagedServerPolicy).toHaveBeenCalledWith('Wireguard9', 'P');
	});

	it('ASC_UNVERIFIED, а сервер в списке не найден — сообщение «вероятно, создан»', async () => {
		const { d, api } = deps({ id: null });
		api.createManagedServer.mockRejectedValueOnce(apiError('ASC_UNVERIFIED', 'ASC не сверен'));
		const res = await saveManagedServer(newServerDraft(51821), null, d);
		expect(res).toMatchObject({ ok: false, id: null, error: new Error(m.servers_wg_created_not_found()), unverified: { message: 'ASC не сверен' } });
	});

	it('повтор с saved = перечитанный: create не вызывается, шлётся только оставшееся', async () => {
		const { d, api, calls } = deps({ id: 'Wireguard7' });
		const draft = { ...newServerDraft(51820), natMode: 'none' as const };
		const reread = { ...draft, natMode: 'full' as const };
		const res = await saveManagedServer(draft, reread, d);
		expect(res).toEqual({ ok: true, id: 'Wireguard7' });
		expect(api.createManagedServer).not.toHaveBeenCalled();
		expect(calls).toEqual(['nat']);
	});
});

describe('saveSystemServer', () => {
	function sysDeps(over: Partial<WgSystemSaveDeps> = {}) {
		const calls: string[] = [];
		const step = (name: string) => vi.fn(async () => (calls.push(name), snap));
		const api = {
			setWireguardServerEndpoint: step('basic'),
			setWireguardServerNATEnabled: step('nat'),
			setWireguardServerPolicy: step('policy'),
		};
		const d: WgSystemSaveDeps = {
			id: 'Wireguard0',
			natKnown: true,
			policyKnown: true,
			api,
			apply: vi.fn(),
			setIngress: vi.fn(async () => void calls.push('ingress')),
			...over,
		};
		return { d, api, calls };
	}

	it('порядок: endpoint → NAT → политика → sing-box', async () => {
		const { d, api, calls } = sysDeps();
		const res = await saveSystemServer(
			saved({ endpoint: 'vpn.example.com', natMode: 'none', policy: 'P', ingress: true }),
			saved(),
			d,
		);
		expect(res).toEqual({ ok: true, id: 'Wireguard0' });
		expect(calls).toEqual(['basic', 'nat', 'policy', 'ingress']);
		expect(api.setWireguardServerEndpoint).toHaveBeenCalledWith('Wireguard0', 'vpn.example.com');
		expect(api.setWireguardServerNATEnabled).toHaveBeenCalledWith('Wireguard0', false);
		expect(d.setIngress).toHaveBeenCalledWith('Wireguard0', true);
	});

	it('NAT и политика не прочитаны — заглушки не отправляются, и это не «Сохранено»', async () => {
		const { d, calls } = sysDeps({ natKnown: false, policyKnown: false });
		const res = await saveSystemServer(saved({ natMode: 'none', policy: 'P', ingress: true }), saved(), d);
		expect(calls).toEqual(['ingress']);
		expect(res).toEqual({
			ok: false,
			id: 'Wireguard0',
			error: new Error(m.servers_wg_unsent_unread({ fields: `${m.servers_wg_nat_label()}, ${m.servers_policy_title()}` })),
			applied: ['ingress'],
		});
	});

	it('упал шаг и придержана непрочитанная правка — сообщение называет оба', async () => {
		const { d, api } = sysDeps({ natKnown: false });
		api.setWireguardServerPolicy.mockRejectedValueOnce(new Error('policy busy'));
		const res = await saveSystemServer(saved({ natMode: 'none', policy: 'P' }), saved(), d);
		expect(res).toEqual({
			ok: false,
			id: 'Wireguard0',
			error: new Error('policy busy'),
			held: m.servers_wg_unsent_unread({ fields: m.servers_wg_nat_label() }),
			applied: [],
		});
	});

	it('не прочитано, но и не изменено — обычный успех', async () => {
		const { d } = sysDeps({ natKnown: false, policyKnown: false });
		expect(await saveSystemServer(saved({ endpoint: 'a.example.com' }), saved(), d)).toEqual({ ok: true, id: 'Wireguard0' });
	});

	it('первая ошибка останавливает цепочку', async () => {
		const { d, api, calls } = sysDeps();
		api.setWireguardServerNATEnabled.mockRejectedValueOnce(new Error('nat'));
		const res = await saveSystemServer(saved({ endpoint: 'a.example.com', natMode: 'none', policy: 'P' }), saved(), d);
		expect(res).toEqual({ ok: false, id: 'Wireguard0', error: new Error('nat'), applied: ['basic'] });
		expect(calls).toEqual(['basic']);
	});
});

describe('systemIngressOn', () => {
	// iface:<id> (имя NDMS) бэкенд не маршрутизирует и вычищает сам.
	it('только по имени интерфейса ядра', () => {
		const s = { id: 'Wireguard0', interfaceName: 'nwg0' };
		expect(systemIngressOn(['iface:nwg0'], s)).toBe(true);
		expect(systemIngressOn(['iface:Wireguard0'], s)).toBe(false);
	});
});
