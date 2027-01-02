// Перевод на средства Keenetic: где виден, что перечислено, отказ и ошибка.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { ConvertPlan, SystemInfo, Tunnel } from '$lib/api/tunnels';
import { ApiError } from '$lib/api/core';
import { tunnel } from '$lib/test-utils/tunnel';
import { m } from '$lib/i18n';

const h = vi.hoisted(() => ({ plan: vi.fn(), convert: vi.fn(), refetch: vi.fn() }));
vi.mock('$lib/api/tunnels', () => ({ convertPlan: h.plan, convert: h.convert }));
vi.mock('$lib/stores/tunnels', () => ({ tunnels: { refetch: h.refetch } }));
vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));

import TunnelStatusPanel from './TunnelStatusPanel.svelte';

const plan = (over: Partial<ConvertPlan> = {}): ConvertPlan => ({
	possible: true,
	policies: [],
	hiddenFromExits: false,
	children: [],
	moved: [],
	...over,
});
const system = (nativewg: boolean, available: boolean) => ({ backends: { nativewg, kernel: { available } } }) as SystemInfo;
const show = (over: Partial<Tunnel> = {}, info: SystemInfo | null = system(true, true)) =>
	render(TunnelStatusPanel, { tunnel: tunnel({ backend: 'kernel', ...over }), info, ondeleted: vi.fn() });
const link = () => screen.queryByRole<HTMLButtonElement>('button', { name: m.tunnel_convert_action() });
const submit = () => screen.queryByRole<HTMLButtonElement>('button', { name: m.tunnel_convert_submit() });
const items = () => screen.getAllByRole('listitem').map((li) => li.textContent!.replace(/\s+/g, ' ').trim());
async function open(p: ConvertPlan) {
	h.plan.mockResolvedValue(p);
	show();
	await fireEvent.click(link()!);
	await (p.possible ? screen.findByRole('button', { name: m.tunnel_convert_submit() }) : screen.findByText(p.refusal!));
}

beforeEach(() => {
	vi.resetAllMocks();
	h.refetch.mockResolvedValue(undefined);
});

describe('перевод на средства Keenetic', () => {
	it('действие только у туннеля через модуль ядра', () => {
		show({ backend: 'nativewg' }, system(true, false));
		expect(link()).toBeNull();
	});

	it('прошивка не умеет — неактивно, причина написана', () => {
		show({}, system(false, false));
		expect(link()!.disabled).toBe(true);
		expect(screen.getByText(new RegExp(m.backend_nativewg_unavailable()))).toBeTruthy();
		expect(screen.queryByText(m.tunnel_convert_offer())).toBeNull();
	});

	it.each([
		['модуль не подходит', system(true, false), 2],
		['модуль подходит', system(true, true), 1],
		['сведений ещё нет', null, 1],
	])('%s: предложений %d', (_, info, n) => {
		show({}, info);
		expect(screen.queryAllByRole('button', { name: m.tunnel_convert_action() })).toHaveLength(n);
		expect(screen.queryByText(m.tunnel_convert_offer()) !== null).toBe(n === 2);
	});

	it('короткий план: только перерыв связи', async () => {
		await open(plan());
		expect(items()).toEqual([m.tunnel_convert_outage()]);
		expect(screen.queryByText(m.tunnel_convert_moved())).toBeNull();
		expect(h.plan).toHaveBeenCalledWith('t1');
	});

	it('полный план: каждая строка из своего поля', async () => {
		await open(
			plan({
				interface: { ndms: 'OpkgTun3', kernel: 'opkgtun3' },
				policies: ['Дом', 'Гости'],
				hiddenFromExits: true,
				children: [{ id: 't-b', name: 'Дочерний' }],
				keepalive: { was: '25-35', becomes: '25' },
				moved: [
					{ kind: 'route', value: '10.20.0.0/16' },
					{ kind: 'route', value: 'default' },
					{ kind: 'dnsRoute', value: 'video' },
					{ kind: 'nameServer', value: '10.9.9.9' },
				],
			}),
		);
		expect(items()).toEqual([
			`${m.tunnel_convert_outage()} ${m.tunnel_convert_outage_children({ names: '«Дочерний»' })}`,
			m.tunnel_convert_interface({ interface: 'OpkgTun3' }),
			m.tunnel_convert_policies({ names: '«Дом» и «Гости»' }),
			m.tunnel_convert_exits(),
			m.tunnel_convert_keepalive({ was: '25-35', becomes: '25' }),
			m.tunnel_convert_route({ value: '10.20.0.0/16' }),
			m.tunnel_convert_route_default(),
			m.tunnel_convert_dns_route({ value: 'video' }),
			m.tunnel_convert_name_server({ value: '10.9.9.9' }),
		]);
		expect(screen.getByRole('heading', { name: m.tunnel_convert_moved() })).toBeTruthy();
	});

	it('одна политика — в единственном числе', async () => {
		await open(plan({ policies: ['Гости'] }));
		expect(items()[1]).toBe(m.tunnel_convert_policy({ names: '«Гости»' }));
	});

	it('отказ: причина вместо подтверждения, кнопки нет', async () => {
		await open(plan({ possible: false, refusal: 'через туннель идёт другой' }));
		expect(screen.getByText('через туннель идёт другой')).toBeTruthy();
		expect(submit()).toBeNull();
		expect(screen.queryByText(m.tunnel_convert_changes())).toBeNull();
	});

	it('план не прочитан: причина, кнопки нет', async () => {
		h.plan.mockRejectedValue(new ApiError('ndms', 'роутер не отвечает', 503));
		show();
		await fireEvent.click(link()!);
		expect((await screen.findByRole('alert')).textContent).toContain('роутер не отвечает');
		expect(submit()).toBeNull();
	});

	it('пока переводит — окно не закрыть, кнопка занята; потом данные перечитаны', async () => {
		let done!: () => void;
		h.convert.mockReturnValue(new Promise<void>((ok) => (done = ok)));
		await open(plan());
		await fireEvent.click(submit()!);
		expect(h.convert).toHaveBeenCalledWith('t1');
		const button = screen.getByRole<HTMLButtonElement>('button', { name: m.tunnel_convert_submit() });
		expect(button.disabled).toBe(true);
		await fireEvent.keyDown(window, { key: 'Escape' });
		await fireEvent.click(screen.getAllByRole('button', { name: m.common_close() })[0]);
		expect(screen.queryByRole('dialog')).not.toBeNull();
		expect(h.refetch).not.toHaveBeenCalled();
		done();
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(h.refetch).toHaveBeenCalled();
	});

	it('ошибка перевода показана, окно не закрыто, можно повторить', async () => {
		h.convert.mockRejectedValue(new ApiError('conflict', 'туннель уже переводится', 409));
		await open(plan());
		await fireEvent.click(submit()!);
		expect((await screen.findByRole('alert')).textContent).toContain('туннель уже переводится');
		expect(screen.queryByRole('dialog')).not.toBeNull();
		expect(submit()!.disabled).toBe(false);
	});
});
