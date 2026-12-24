// Настоящие стор и панель вместе, подменён только API. Строки правятся по номеру:
// правка с экрана, который не перечитали, попала бы в соседнюю.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';

const h = vi.hoisted(() => {
	const fns: Record<string, ReturnType<typeof vi.fn<(...args: never[]) => unknown>>> = {};
	// Неназванные методы отвечают пустым списком: панель читает их десятками.
	const api = new Proxy(fns, { get: (t, name: string) => (t[name] ??= vi.fn(async () => [])) });
	return { api };
});
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });

import { get } from 'svelte/store';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { singboxRouter } from '$lib/stores/singboxRouter';
import ExpertPanel from './ExpertPanel.svelte';

const rule = (domain: string) => ({ domain_suffix: [domain], action: 'route', outbound: 'direct' });
const rewrite = (pattern: string) => ({ pattern, ips: ['10.0.0.2'] });
const button = (name: string) => screen.getByLabelText<HTMLButtonElement>(name);
const stale = `${m.singbox_list_stale()}: роутер занят`;
const outdated = m.sb_router_common_error({ message: m.singbox_list_outdated() });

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
	await open();
	expect(button(m.sb_router_table_delete_aria({ n: 2 }))).toBeTruthy();
});
afterEach(() => {
	cleanup();
	vi.restoreAllMocks();
});

/** Открывает панель и дожидается конца чтения, которое она начала. */
async function open() {
	const before = h.api.singboxRouterListRules.mock.calls.length;
	render(ExpertPanel);
	await waitFor(() => expect(h.api.singboxRouterListRules.mock.calls.length).toBeGreaterThan(before));
	await settled();
}
const settled = () => waitFor(() => expect(get(singboxRouter.loading)).toBe(false));
async function confirmDelete(name: string) {
	await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
	await fireEvent.click(button(name));
	await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: m.common_delete() }));
}
const said = (spy: typeof error) => (spy.mock.calls as unknown[][]).map((call) => String(call[0]));

describe('ExpertPanel: правка прошла, список не перечитался', () => {
	it('правило удалено: видны и это, и причина; по старому списку не удалить и не сдвинуть; после повтора — можно', async () => {
		down = new Error('роутер занят');
		await confirmDelete(m.sb_router_table_delete_aria({ n: 1 }));
		await waitFor(() => expect(said(success)).toContain(m.sb_router_expert_rule_deleted()));
		expect(said(error)).toEqual([stale]);
		expect(screen.getByRole('alert').textContent).toContain(stale);

		await confirmDelete(m.sb_router_table_delete_aria({ n: 1 }));
		await waitFor(() => expect(said(error)).toContain(outdated));
		await settled();
		error.mockClear();
		await fireEvent.click(button(m.sb_router_table_move_up_aria({ n: 2 })));
		await waitFor(() => expect(said(error)).toContain(outdated));
		await settled();
		expect(h.api.singboxRouterDeleteRule).toHaveBeenCalledExactlyOnceWith(1, rule('b.example'));
		expect(h.api.singboxRouterMoveRule).not.toHaveBeenCalled();

		down = null;
		await fireEvent.click(screen.getByRole('button', { name: m.common_retry() }));
		await waitFor(() => expect(screen.queryByRole('alert')).toBeNull());
		expect(screen.queryByText(/b\.example/)).toBeNull();
		await confirmDelete(m.sb_router_table_delete_aria({ n: 1 }));
		await waitFor(() => expect(h.api.singboxRouterDeleteRule).toHaveBeenCalledTimes(2));
		await waitFor(() => expect(screen.queryByText(/c\.example/)).toBeNull());
	});

	it('DNS-перезапись: повторное удаление не стирает соседнюю, вопрос закрыт', async () => {
		down = new Error('роутер занят');
		await confirmDelete(m.routing_singbox_rewrite_delete_aria({ pattern: 'nas.lan' }));
		await waitFor(() => expect(said(success)).toContain(m.routing_singbox_rewrite_deleted({ pattern: 'nas.lan' })));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		await confirmDelete(m.routing_singbox_rewrite_delete_aria({ pattern: 'nas.lan' }));
		await waitFor(() => expect(said(error).some((t) => t.includes(m.singbox_list_outdated()))).toBe(true));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(rewrites).toEqual([rewrite('tv.lan')]);
	});

	it('вернулись на экран, а роутер всё ещё занят — уведомление одно, о новом чтении', async () => {
		down = new Error('роутер занят');
		await singboxRouter.loadAll();
		cleanup();
		error.mockClear();
		await open();
		expect(said(error)).toEqual([stale]);
	});

	it('форма по устаревшему списку: первое «Сохранить» обновляет список, второе проходит, введённое цело', async () => {
		h.api.singboxRouterUpdateDNSRewrite = vi.fn(async () => {});
		down = new Error('роутер занят');
		await singboxRouter.loadAll();
		// Подпись одна у строки и у карандаша в ней.
		await fireEvent.click(screen.getAllByLabelText(m.routing_singbox_rewrite_edit_aria({ pattern: 'tv.lan' }))[0]);
		const dialog = screen.getByRole('dialog');
		const ips = within(dialog).getByLabelText<HTMLInputElement>(m.routing_singbox_rewrite_ips_label());
		await fireEvent.input(ips, { target: { value: '10.0.0.9' } });

		down = null;
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_save() }));
		await waitFor(() => expect(dialog.textContent).toContain(m.singbox_list_outdated()));
		await settled();
		expect(h.api.singboxRouterUpdateDNSRewrite).not.toHaveBeenCalled();
		expect(ips.value).toBe('10.0.0.9');

		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_save() }));
		await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
		expect(h.api.singboxRouterUpdateDNSRewrite).toHaveBeenCalledExactlyOnceWith(1, { pattern: 'tv.lan', ips: ['10.0.0.9'] }, rewrite('tv.lan'));
	});
});

it('правке отказано, но она успела пройти — список перечитан сам', async () => {
	h.api.singboxRouterDeleteRule = vi.fn(async (i: number) => {
		rules.splice(i, 1);
		throw new Error('роутер не ответил вовремя');
	});
	await confirmDelete(m.sb_router_table_delete_aria({ n: 1 }));
	await waitFor(() => expect(said(error)).toEqual([m.sb_router_common_error({ message: 'роутер не ответил вовремя' })]));
	await waitFor(() => expect(screen.queryByText(/b\.example/)).toBeNull());
	expect(screen.queryAllByText(/c\.example/)).not.toHaveLength(0);
});

// Мутация: не двигать строку до ответа сервера.
it('стрелка вверх дважды подряд — правило поднимается на две строки', async () => {
	let answer = () => {};
	const answered = new Promise<void>((r) => (answer = r));
	h.api.singboxRouterMoveRule = vi.fn(async (from: number, to: number) => {
		await answered;
		rules.splice(to, 0, ...rules.splice(from, 1));
	});
	await fireEvent.click(button(m.sb_router_table_move_up_aria({ n: 2 })));
	await fireEvent.click(button(m.sb_router_table_move_up_aria({ n: 1 })));
	answer();
	await waitFor(() => expect(h.api.singboxRouterMoveRule).toHaveBeenCalledTimes(2));
	expect(h.api.singboxRouterMoveRule.mock.calls).toEqual([[2, 1, rule('c.example')], [1, 0, rule('c.example')]]);
	await settled();
	expect(rules).toEqual([rule('c.example'), rule('a.example'), rule('b.example')]);
	expect(error).not.toHaveBeenCalled();
});

// Мутация: выкладывать на экран чтение, закончившееся под ждущей правкой.
it('стрелка дважды, пока идёт чужое чтение, — строка не возвращается, обе правки проходят', async () => {
	h.api.singboxRouterMoveRule = vi.fn(async (from: number, to: number) => void rules.splice(to, 0, ...rules.splice(from, 1)));
	const answer = h.api.singboxRouterListRules;
	let release = () => {};
	h.api.singboxRouterListRules = vi.fn(() => new Promise((r) => (release = () => r(answer()))));
	void singboxRouter.loadAll();
	await fireEvent.click(button(m.sb_router_table_move_up_aria({ n: 2 })));
	let applied = () => {};
	h.api.singboxRouterMoveRule.mockImplementationOnce(async (from: number, to: number) => {
		await new Promise<void>((r) => (applied = r));
		rules.splice(to, 0, ...rules.splice(from, 1));
	});
	h.api.singboxRouterListRules = answer;
	release();
	await waitFor(() => expect(h.api.singboxRouterMoveRule).toHaveBeenCalledOnce());
	await fireEvent.click(button(m.sb_router_table_move_up_aria({ n: 1 })));
	applied();
	await waitFor(() => expect(h.api.singboxRouterMoveRule).toHaveBeenCalledTimes(2));
	expect(h.api.singboxRouterMoveRule.mock.calls).toEqual([[2, 1, rule('c.example')], [1, 0, rule('c.example')]]);
	await settled();
	expect(rules).toEqual([rule('c.example'), rule('a.example'), rule('b.example')]);
	expect(error).not.toHaveBeenCalled();
});
