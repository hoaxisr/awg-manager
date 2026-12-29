// Страница группы целиком: подменены только запросы, `fircd` держит одну правду — `server`.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { catalog, fircStatus, flush, group, list, rule, settingsRes } from '$lib/modules/firc/fixtures.test-helper';
import type { Group } from '$lib/modules/firc/groupTypes';

const h = vi.hoisted(() => ({
	status: vi.fn(),
	get: vi.fn(),
	post: vi.fn(),
	put: vi.fn(),
	patch: vi.fn(),
	sse: vi.fn(),
	goto: vi.fn(),
	leave: null as null | ((nav: unknown) => void),
}));
vi.mock('$lib/modules/firc/api', async (orig) => ({
	...(await orig<typeof import('$lib/modules/firc/api')>()),
	getStatus: h.status,
	v1: { get: h.get, post: h.post, put: h.put, patch: h.patch, sse: h.sse },
}));
vi.mock('$lib/api/tunnels', () => ({ list: async () => [{ name: 'Нидерланды', link: { kernel: 'nwg0', ndms: 'Wireguard0' } }] }));
vi.mock('$app/navigation', () => ({ goto: h.goto, beforeNavigate: (fn: (nav: unknown) => void) => (h.leave = fn), afterNavigate: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { writable } = await import('svelte/store');
	return { page: writable({ url: new URL('http://localhost/engine/firc/groups/a'), params: { id: 'a' } }) };
});

import Page from './+page.svelte';

let server: Group[];
let close: ReturnType<typeof vi.fn>;
const mine = () => server.find((g) => g.id === 'a')!;
const video = (over: Partial<Group> = {}) =>
	group('a', {
		name: 'Видео',
		icon: 'video',
		interface: ['nwg0', 'nwg1'],
		active: 'nwg0',
		rules: [rule('ytimg.com'), rule('10.0.0.0/8', { type: 'subnet' })],
		lists: [list('l1', { url: 'https://x.example/geosite-youtube.srs', rulesTotal: 178 })],
		check: 'https://x.example/',
		interfaces: [
			{ name: 'nwg0', state: 'alive', since: 1, check: 'opens' },
			{ name: 'nwg1', state: 'alive', since: 1, check: 'unknown' },
		],
		...over,
	});

async function open(over: Partial<Group> = {}, status = fircStatus()) {
	server = [video(over)];
	h.status.mockResolvedValue(status);
	render(Page);
	await flush();
}
const button = (name: string) => screen.queryByRole('button', { name });
const press = async (el: Element | null) => {
	await fireEvent.click(el!);
	await flush();
};
const menu = async (name: string) => {
	await press(button(name));
	return (item: string) => screen.queryByRole('menuitem', { name: item });
};
const listMenu = () => menu(m.m_firc_list_actions({ name: 'YouTube' }));
const choose = async (field: string, option: string, root: HTMLElement = document.body) => {
	await press(within(root).getByLabelText(field));
	await press(screen.getByRole('option', { name: new RegExp(`^${option}`) }));
};
const card = (title: string) => screen.getByRole('region', { name: title });
const save = () => press(button(m.common_save()));

beforeEach(() => {
	close = vi.fn();
	h.sse.mockReturnValue(close);
	h.get.mockImplementation(async (path: string) => {
		if (path.startsWith('/groups/a/lists/l1/rules')) return { total: 1, matched: 1, rules: [{ id: 'q', type: 'namespace', rule: 'youtu.be', enable: true }] };
		if (path === '/groups/a/rules/ytimg.com') return mine().rules![0];
		if (path === '/groups/list/catalog') return catalog();
		if (path.startsWith('/groups')) return { groups: server };
		if (path === '/system/hosts') return { hosts: [{ name: 'Телевизор', ip: '10.0.0.2', mac: '', active: true }], peers: [] };
		if (path === '/system/settings') return settingsRes({ 'app.check.serviceInterval': 300 });
		return { interfaces: [{ id: 'nwg0', role: 'tunnel' }, { id: 'nwg1', role: 'tunnel' }, { id: 'nwg2', role: 'tunnel' }], tunnels: [], policies: [], strategies: [] };
	});
	h.put.mockImplementation(async (path: string, body: Partial<Group>) => {
		if (path.startsWith('/groups/a?')) server = server.map((g) => (g.id === 'a' ? { ...g, ...body } : g));
	});
	h.post.mockImplementation(async (path: string, body: Group) => {
		if (path.endsWith('/sync')) server = [{ ...mine(), lists: mine().lists!.map((l) => ({ ...l, sync: { state: 'queued' as const } })) }];
		else if (path.startsWith('/groups?')) server = [...server, { ...body, id: 'copy' }];
		return server.at(-1);
	});
});
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
});

describe('страница группы FIRC', () => {
	it('shows what the group does', async () => {
		await open({ devices: { deny: ['10.0.0.2'] } });
		expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('Видео');
		expect(screen.getByRole('link', { name: m.nav_item_engine() })).toHaveAttribute('href', '/engine/firc');
		expect(within(card(m.m_firc_card_target())).getByText('AmneziaWG. Работает')).toBeInTheDocument();
		expect(card(m.audience_title())).toHaveTextContent('Телевизор');
		expect(card(m.m_firc_card_check())).toHaveTextContent('Проверяется каждые 5 минут');
		// Чистая группа: сохранять нечего.
		expect(button(m.common_save())).toBeNull();
	});

	it('writes only the edited part and is clean again', async () => {
		await open();
		await press(screen.getByRole('checkbox', { name: m.m_firc_dns_cloudflare() }));
		await save();
		expect(h.put).toHaveBeenCalledExactlyOnceWith('/groups/a?save=true', { id: 'a', name: 'Видео', interface: ['nwg0', 'nwg1'], enable: true, cloudflare: true });
		expect(button(m.common_save())).toBeNull();
	});

	// Мутации: оставить у просмотра хоть одну правку; спрятать правила списка.
	it('view only: everything is seen, nothing is changed', async () => {
		await open({}, fircStatus({ owner: 'user', running: false }));
		for (const name of [m.common_save(), m.m_firc_list_add(), m.common_add(), m.common_edit(), m.m_firc_name_icon(), m.m_firc_group_actions(), m.m_firc_list_actions({ name: 'YouTube' }), m.m_firc_rule_actions({ rule: 'ytimg.com' }), m.m_firc_tunnel_add(), 'ytimg.com'])
			expect(button(name)).toBeNull();
		for (const box of screen.getAllByRole('checkbox')) expect(box).toBeDisabled();
		for (const field of [m.m_firc_target_kind(), m.m_firc_dns_mode(), m.m_firc_check_url()]) expect(screen.getByLabelText(field)).toBeDisabled();
		await press(button('YouTube'));
		const drawer = within(screen.getByRole('dialog'));
		expect(drawer.getByText('youtu.be')).toBeInTheDocument();
		expect(drawer.getByRole('checkbox')).toBeDisabled();
	});

	it('leaving with unsaved edits asks', async () => {
		await open();
		const go = () => {
			const nav = { type: 'link', cancel: vi.fn(), to: { url: new URL('http://localhost/engine/firc'), route: { id: 'list' }, params: {} }, from: { url: new URL('http://localhost/x'), route: { id: 'one' }, params: { id: 'a' } } };
			h.leave!(nav);
			return nav.cancel;
		};
		expect(go()).not.toHaveBeenCalled();
		await press((await listMenu())(m.common_delete()));
		expect(go()).toHaveBeenCalledOnce();
		await flush();
		expect(screen.getByText(m.m_firc_leave_text())).toBeInTheDocument();
		await press(button(m.tunnel_unsaved_confirm()));
		expect(h.goto).toHaveBeenCalledOnce();
		expect(h.put).not.toHaveBeenCalled();
	});

	// Мутации: терять поле отказа; говорить о нём не в той карточке; показать адрес.
	it('a refusal is told at the bar and in its card', async () => {
		await open();
		h.put.mockRejectedValueOnce(new ApiError('firc.daemon', 'bad answer https://x.example/?key=SECRET', 400, { field: 'rules[0].answer' }));
		await press((await menu(m.m_firc_rule_actions({ rule: 'ytimg.com' })))(m.m_firc_rule_down()));
		const shown = (Element.prototype.scrollIntoView = vi.fn());
		await save();
		expect(shown.mock.contexts).toEqual([card(m.m_firc_card_rules())]);
		expect(screen.getByRole('alert')).toHaveTextContent(m.m_firc_save_refused({ place: m.m_firc_card_rules() }));
		// Правило — по новому порядку: такой и отправили.
		expect(card(m.m_firc_card_rules())).toHaveTextContent('10.0.0.0/8: bad answer …');
		expect(document.body).not.toHaveTextContent('SECRET');
		expect(button(m.common_save())).toBeEnabled();
	});

	it('a foreign edit of the same field: take it or write over', async () => {
		await open();
		await press(screen.getByRole('checkbox', { name: m.m_firc_dns_fallback() }));
		server = [video({ resolve: { tunnel: false, server: '', fallback: true } })];
		await save();
		expect(h.put).not.toHaveBeenCalled();
		expect(screen.getByText(m.edit_conflict())).toBeInTheDocument();
		expect(button(m.common_save())).toBeDisabled();
		await press(button(m.edit_conflict_take()));
		expect(button(m.common_save())).toBeNull();
		expect(screen.getByLabelText(m.m_firc_dns_mode())).toHaveTextContent(m.m_firc_dns_off());

		await choose(m.m_firc_dns_mode(), m.m_firc_dns_auto());
		server = [video({ resolve: { tunnel: true, server: '9.9.9.9', fallback: true } })];
		await save();
		expect(h.put).not.toHaveBeenCalled();
		await press(button(m.edit_conflict_force()));
		await press(within(screen.getByRole('dialog')).getByRole('button', { name: m.edit_conflict_force() }));
		expect(h.put.mock.calls[0][1].resolve).toEqual({ tunnel: true, server: '', fallback: true });
		expect(button(m.common_save())).toBeNull();
	});

	// Мутации: оставить DNS и проверку у «Заблокировать»; не остановить сохранение без туннеля.
	it('blocking: no tunnels, no DNS, no check; the way of answering', async () => {
		await open();
		await choose(m.m_firc_target_kind(), m.m_firc_target_block());
		expect([screen.queryByRole('region', { name: m.m_firc_card_dns() }), screen.queryByRole('region', { name: m.m_firc_card_check() })]).toEqual([null, null]);
		await choose(m.m_firc_block_answer(), m.m_firc_block_nxdomain());
		await save();
		expect(h.put.mock.calls[0][1]).toMatchObject({ interface: 'block', block: 'nxdomain' });

		await choose(m.m_firc_target_kind(), m.m_firc_target_tunnels());
		expect(button(m.common_save())).toBeDisabled();
		expect(card(m.m_firc_card_target())).toHaveTextContent(m.m_firc_problem_no_tunnel());
		await press(button(m.m_firc_tunnel_pick()));
		await press(screen.getByRole('option', { name: /^nwg2/ }));
		expect(button(m.common_save())).toBeEnabled();
	});

	it('a backup tunnel is added, moved up and saved in that order', async () => {
		await open();
		await press(button(m.m_firc_tunnel_add()));
		await press(screen.getByRole('option', { name: /^nwg2/ }));
		await press(button(m.m_firc_tunnel_up({ name: 'nwg2' })));
		await press(button(m.m_firc_tunnel_remove({ name: 'Нидерланды' })));
		await save();
		expect(h.put.mock.calls[0][1].interface).toEqual(['nwg2', 'nwg1']);
	});

	// Мутации: открывать поток без скачивания; не закрывать; открывать заново после обрыва.
	it('follows the download while it lasts, over one stream', async () => {
		await open();
		expect(h.sse).not.toHaveBeenCalled();
		await press((await listMenu())(m.m_firc_list_refresh()));
		expect(h.post).toHaveBeenCalledWith('/groups/a/lists/l1/sync');
		expect(h.sse).toHaveBeenCalledExactlyOnceWith('/groups/a/sync/events', ['progress', 'done'], expect.anything());
		const on = h.sse.mock.calls[0][2];
		on('progress', { list: { ...mine().lists![0], sync: { state: 'fetching', progress: { stage: 'fetch', bytes: 1, total: 4 } } } });
		await flush();
		expect(card(m.m_firc_card_lists())).toHaveTextContent('Скачивается: 25%');
		expect(close).not.toHaveBeenCalled();
		on('done', { list: { ...mine().lists![0], rulesTotal: 180, sync: { state: 'idle' } } });
		await flush();
		expect(card(m.m_firc_card_lists())).toHaveTextContent('180 правил');
		expect(close).toHaveBeenCalled();
		expect(h.sse).toHaveBeenCalledOnce();
	});

	it('closes the stream with the page', async () => {
		await open({ lists: [list('l1', { sync: { state: 'fetching' } })] });
		expect(h.sse).toHaveBeenCalledOnce();
		cleanup();
		expect(close).toHaveBeenCalledOnce();
	});

	it('a rule inside a list is switched at once', async () => {
		await open();
		await press(button('YouTube'));
		expect(h.get).toHaveBeenCalledWith('/groups/a/lists/l1/rules?q=&offset=0&limit=100');
		await press(screen.getByRole('checkbox', { name: m.m_firc_rule_toggle({ rule: 'youtu.be' }) }));
		expect(h.patch).toHaveBeenCalledExactlyOnceWith('/groups/a/lists/l1/rules?save=true', { rules: [{ id: 'q', enable: false }] });
		expect(screen.getByRole('checkbox', { name: m.m_firc_rule_toggle({ rule: 'youtu.be' }) })).not.toBeChecked();
	});

	it('edits a rule in its window', async () => {
		await open();
		await press(button('10.0.0.0/8'));
		await choose(m.m_firc_rule_proto(), 'TCP');
		await fireEvent.input(screen.getByLabelText(m.m_firc_rule_ports()), { target: { value: '443, 80' } });
		await press(button(m.common_done()));
		expect(card(m.m_firc_card_rules())).toHaveTextContent('Адреса, TCP 443,80');
		await save();
		expect(h.put.mock.calls[0][1].rules[1]).toEqual({ id: '10.0.0.0/8', type: 'subnet', rule: '10.0.0.0/8', enable: true, proto: 'tcp', ports: '443,80' });
	});

	it('says which group above already has the rule', async () => {
		await open();
		cleanup();
		server = [group('up', { name: 'Верхняя', rules: [rule('ytimg.com', { id: 'u' })] }), video()];
		render(Page);
		await flush();
		expect(card(m.m_firc_card_rules())).toHaveTextContent(m.m_firc_overlap_group({ name: 'Верхняя' }));
	});

	// Мутации: копировать несохранённое; уйти, не дождавшись новой группы.
	it('copies the saved group and opens the copy', async () => {
		await open();
		const item = await menu(m.m_firc_group_actions());
		await press(item(m.m_firc_copy()));
		expect(h.post).toHaveBeenCalledWith('/groups?save=true', expect.objectContaining({ name: 'Видео (копия)', enable: false }));
		expect(h.goto).toHaveBeenCalledWith('/engine/firc/groups/copy');
		await press(screen.getByRole('checkbox', { name: m.m_firc_dns_cloudflare() }));
		expect((await menu(m.m_firc_group_actions()))(m.m_firc_copy())).toBeDisabled();
	});

	// Мутации: предлагать на основном; предлагать, когда основной мёртв.
	it('returns to the main tunnel', async () => {
		await open();
		expect(button(m.m_firc_move_up())).toBeNull();
		cleanup();
		await open({ active: 'nwg1' });
		h.post.mockRejectedValueOnce(new ApiError('firc.daemon', 'nwg0 is not alive', 409));
		await press(button(m.m_firc_move_up()));
		expect(h.post).toHaveBeenCalledWith('/groups/a/move-up');
		expect(screen.getByRole('alert')).toHaveTextContent(m.m_firc_move_up_failed());
		cleanup();
		await open({ active: 'nwg1', interfaces: [{ name: 'nwg0', state: 'dead' }] });
		expect(button(m.m_firc_move_up())).toBeNull();
	});

	it('own DNS server goes to fircd in its form', async () => {
		await open();
		await choose(m.m_firc_dns_mode(), m.m_firc_dns_own());
		await press(button(m.dns_own_add()));
		await choose(m.dns_way(), m.dns_way_udp(), screen.getByRole('dialog'));
		await fireEvent.input(screen.getByLabelText(m.common_address()), { target: { value: '9.9.9.9' } });
		await press(button(m.common_done()));
		await save();
		expect(h.put.mock.calls[0][1].resolve).toEqual({ tunnel: true, server: 'https://1.1.1.1/dns-query,9.9.9.9', fallback: true });
	});

	it('a deleted group and routing off', async () => {
		await open();
		cleanup();
		server = [];
		render(Page);
		await flush();
		expect(screen.getByText(m.m_firc_group_missing())).toBeInTheDocument();
		cleanup();
		h.get.mockClear();
		await open({}, fircStatus({ running: false }));
		expect(screen.getByText(m.m_firc_groups_off())).toBeInTheDocument();
		expect(h.get).not.toHaveBeenCalled();
	});

	// Мутации: писать окном своим запросом; потерять прежние списки и правила; показать адрес.
	it('everything from the windows waits for «Save»', async () => {
		await open();
		const done = (name: string = m.common_done()) => press(within(screen.getByRole('dialog')).getByRole('button', { name }));
		const type = async (label: string, value: string) => {
			await fireEvent.input(screen.getByLabelText(label), { target: { value } });
			await flush();
		};

		await press(button(m.m_firc_name_icon()));
		await type(m.m_firc_new_name(), ' Кино ');
		await press(button(m.icon_pick()));
		await press(button(m.icon_game()));
		await done();

		await press(button(m.common_add()));
		await type(m.m_firc_lines_label(), 'new.example\nytimg.com');
		await done(m.m_firc_add_count({ count: 1 }));

		await press(button(m.m_firc_list_add()));
		await press(button(m.m_firc_list_by_url()));
		await type(m.m_firc_list_url(), 'https://x.example/geosite-youtube.srs');
		expect(screen.getByText(m.m_firc_list_url_known())).toBeInTheDocument();
		await type(m.m_firc_list_url(), 'https://y.example/own.txt?key=SECRET');
		await done(m.common_add());
		expect(card(m.m_firc_card_lists())).toHaveTextContent('own.txt');
		expect(document.body).not.toHaveTextContent('SECRET');

		await press((await listMenu())(m.common_edit()));
		await choose(m.m_firc_list_interval(), m.m_firc_list_manual());
		await choose(m.m_firc_list_via(), m.m_firc_list_via_group());
		await done();

		await press(button(m.common_edit()));
		await press(screen.getByRole('button', { name: m.audience_except() }));
		await press(screen.getByRole('checkbox', { name: 'Телевизор' }));
		await done();

		expect(h.put).not.toHaveBeenCalled();
		expect(h.post).not.toHaveBeenCalled();
		await save();
		expect(h.put).toHaveBeenCalledOnce();
		const body = h.put.mock.calls[0][1];
		expect(body).toMatchObject({ name: 'Кино', icon: 'game', devices: { allow: [], deny: ['10.0.0.2'] } });
		expect(body.rules.map((r: { rule: string }) => r.rule)).toEqual(['ytimg.com', '10.0.0.0/8', 'new.example']);
		expect(body.lists).toEqual([
			{ id: 'l1', url: 'https://x.example/geosite-youtube.srs', interval: 0, fetchVia: 'group' },
			{ id: expect.stringMatching(/^[0-9a-f]{8}$/), url: 'https://y.example/own.txt?key=SECRET', interval: 86400, fetchVia: 'wan' },
		]);
	});

	// Мутации: «Готово» без перемен делает группу изменённой и стирает исключения.
	it('«Done» with nothing changed changes nothing', async () => {
		await open({ devices: { allow: ['10.0.0.2'], deny: ['10.0.0.3'] } });
		await press(button(m.common_edit()));
		await press(within(screen.getByRole('dialog')).getByRole('button', { name: m.common_done() }));
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(button(m.common_save())).toBeNull();
	});
});
