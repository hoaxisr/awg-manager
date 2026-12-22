// Настоящие стор и панель вместе, подменён только API: правка прошла, а список не
// перечитался. Строки правятся по номеру, и повтор по старому экрану стёр бы соседнюю.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';

const h = vi.hoisted(() => {
	const fns: Record<string, ReturnType<typeof vi.fn>> = {};
	// Неназванные методы отвечают пустым списком: панель читает их десятками.
	const api = new Proxy(fns, { get: (t, name: string) => (t[name] ??= vi.fn(async () => [])) });
	return { api };
});
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });

import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import ExpertPanel from './ExpertPanel.svelte';

const rule = (domain: string) => ({ domain_suffix: [domain], action: 'route', outbound: 'direct' });
const rewrite = (pattern: string) => ({ pattern, ips: ['10.0.0.2'] });
const button = (name: string) => screen.getByLabelText<HTMLButtonElement>(name);

let rules: unknown[];
let rewrites: unknown[];
/** Причина, по которой не отвечает чтение списков; null — отвечает. */
let down: Error | null;
let error: ReturnType<typeof vi.spyOn>;
let success: ReturnType<typeof vi.spyOn>;

beforeEach(async () => {
	rules = [rule('a.example'), rule('b.example'), rule('c.example')];
	rewrites = [rewrite('nas.lan'), rewrite('tv.lan')];
	down = null;
	error = vi.spyOn(notifications, 'error');
	success = vi.spyOn(notifications, 'success');
	h.api.singboxRouterStatus = vi.fn(async () => null);
	h.api.singboxRouterGetSettings = vi.fn(async () => null);
	h.api.singboxRouterGetDNSGlobals = vi.fn(async () => ({ final: '', strategy: '' }));
	h.api.singboxRouterGetDNSChainPreset = vi.fn(async () => ({ mode: '' }));
	h.api.singboxRouterStagingStatus = vi.fn(async () => null);
	h.api.listSingboxInbounds = vi.fn(async () => ({ inbounds: [], warnings: [] }));
	h.api.singboxRouterListRules = vi.fn(async () => {
		if (down) throw down;
		return [...rules];
	});
	h.api.singboxRouterListDNSRewrites = vi.fn(async () => [...rewrites]);
	h.api.singboxRouterDeleteRule = vi.fn(async (i: number) => void rules.splice(i, 1));
	h.api.singboxRouterDeleteDNSRewrite = vi.fn(async (i: number) => void rewrites.splice(i, 1));
	h.api.singboxRouterMoveRule = vi.fn(async () => {});
	render(ExpertPanel);
	await waitFor(() => expect(button(m.sb_router_table_delete_aria({ n: 2 }))).toBeTruthy());
});
afterEach(() => {
	cleanup();
	vi.restoreAllMocks();
});

async function confirmDelete(name: string) {
	await fireEvent.click(button(name));
	await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: m.common_delete() }));
}
const said = (spy: typeof error) => (spy.mock.calls as unknown[][]).map((call) => String(call[0]));

describe('ExpertPanel: правка прошла, список не перечитался', () => {
	it('правило удалено: видны и это, и причина; по старому списку не удалить и не сдвинуть; после повтора — можно', async () => {
		down = new Error('роутер занят');
		await confirmDelete(m.sb_router_table_delete_aria({ n: 1 }));
		await waitFor(() => expect(said(success)).toContain(m.sb_router_expert_rule_deleted()));
		const stale = `${m.singbox_list_stale()}: роутер занят`;
		await waitFor(() => expect(said(error)).toEqual([stale]));
		expect(screen.getByText(stale)).toBeTruthy();
		expect(button(m.sb_router_table_delete_aria({ n: 1 })).closest('[inert]')).not.toBeNull();

		// Щелчок, который inert в браузере не пропустил бы: запрет держит и стор.
		await confirmDelete(m.sb_router_table_delete_aria({ n: 1 }));
		await waitFor(() => expect(said(error).at(-1)).toContain(m.singbox_list_outdated()));
		await fireEvent.click(button(m.sb_router_table_move_up_aria({ n: 2 })));
		await waitFor(() => expect(error).toHaveBeenCalledTimes(3));
		expect(h.api.singboxRouterDeleteRule).toHaveBeenCalledExactlyOnceWith(1);
		expect(h.api.singboxRouterMoveRule).not.toHaveBeenCalled();

		down = null;
		await fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));
		await waitFor(() => expect(screen.queryByText(stale)).toBeNull());
		expect(screen.queryByText(/b\.example/)).toBeNull();
		expect(button(m.sb_router_table_delete_aria({ n: 1 })).closest('[inert]')).toBeNull();
		await confirmDelete(m.sb_router_table_delete_aria({ n: 1 }));
		await waitFor(() => expect(h.api.singboxRouterDeleteRule).toHaveBeenCalledTimes(2));
		await waitFor(() => expect(screen.queryByText(/c\.example/)).toBeNull());
	});

	it('DNS-перезапись: то же — второе удаление не стирает соседнюю', async () => {
		down = new Error('роутер занят');
		await confirmDelete(m.routing_singbox_rewrite_delete_aria({ pattern: 'nas.lan' }));
		await waitFor(() => expect(said(success)).toContain(m.routing_singbox_rewrite_deleted({ pattern: 'nas.lan' })));
		await waitFor(() => expect(said(error)).toEqual([`${m.singbox_list_stale()}: роутер занят`]));
		await confirmDelete(m.routing_singbox_rewrite_delete_aria({ pattern: 'nas.lan' }));
		await waitFor(() => expect(said(error).at(-1)).toContain(m.singbox_list_outdated()));
		expect(rewrites).toEqual([rewrite('tv.lan')]);
	});
});
