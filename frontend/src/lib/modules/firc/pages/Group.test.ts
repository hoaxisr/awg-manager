// Страница группы целиком; окна — в `windows.test.ts`.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, screen, within } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { flush } from '$lib/test-utils/flush';
import { fircStatus, group, list, rule } from '$lib/modules/firc/fixtures.test-helper';
import { button, card, choose, groupPage, h, listMenu, menu, mine, press, save, video } from '$lib/modules/firc/groupPage.test-helper';

const { open, show } = groupPage();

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
		for (const name of [m.common_save(), m.m_firc_list_add(), m.common_add(), m.common_edit(), m.m_proxy_name_icon(), m.m_firc_group_actions(), m.m_firc_list_actions({ name: 'YouTube' }), m.m_firc_rule_actions({ rule: 'ytimg.com' }), m.m_firc_tunnel_add(), 'ytimg.com'])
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
		h.server = [video({ resolve: { tunnel: false, server: '', fallback: true } })];
		await save();
		expect(h.put).not.toHaveBeenCalled();
		expect(screen.getByText(m.edit_conflict())).toBeInTheDocument();
		expect(button(m.common_save())).toBeDisabled();
		await press(button(m.edit_conflict_take()));
		expect(button(m.common_save())).toBeNull();
		expect(screen.getByLabelText(m.m_firc_dns_mode())).toHaveTextContent(m.m_firc_dns_off());

		await choose(m.m_firc_dns_mode(), m.m_firc_dns_auto());
		h.server = [video({ resolve: { tunnel: true, server: '9.9.9.9', fallback: true } })];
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

	// Мутации: добавить вместо замены; потерять место; предложить уже выбранный; потерять фокус.
	it('the only tunnel is changed in its row, a backup keeps its place', async () => {
		const change = (name: string) => button(`${m.m_firc_tunnel_change()}: ${name}`);
		await open({ interface: 'nwg0' });
		await press(change('Нидерланды'));
		await press(screen.getByRole('option', { name: /^nwg2/ }));
		expect(change('nwg2')).toHaveFocus();
		await save();
		expect(h.put.mock.calls[0][1].interface).toBe('nwg2');
		cleanup();
		await open();
		await press(change('Нидерланды'));
		expect(screen.queryByRole('option', { name: /^nwg1/ })).toBeNull();
		await press(screen.getByRole('option', { name: /^nwg2/ }));
		await save();
		expect(h.put.mock.calls[1][1].interface).toEqual(['nwg2', 'nwg1']);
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
		expect(h.close).not.toHaveBeenCalled();
		on('done', { list: { ...mine().lists![0], rulesTotal: 180, sync: { state: 'idle' } } });
		await flush();
		expect(card(m.m_firc_card_lists())).toHaveTextContent('180 правил');
		expect(h.close).toHaveBeenCalled();
		expect(h.sse).toHaveBeenCalledOnce();
	});

	it('closes the stream with the page', async () => {
		await open({ lists: [list('l1', { sync: { state: 'fetching' } })] });
		expect(h.sse).toHaveBeenCalledOnce();
		cleanup();
		expect(h.close).toHaveBeenCalledOnce();
	});

	it('a rule inside a list is switched at once', async () => {
		await open();
		await press(button('YouTube'));
		expect(h.get).toHaveBeenCalledWith('/groups/a/lists/l1/rules?q=&offset=0&limit=100');
		await press(screen.getByRole('checkbox', { name: m.m_firc_rule_toggle({ rule: 'youtu.be' }) }));
		expect(h.patch).toHaveBeenCalledExactlyOnceWith('/groups/a/lists/l1/rules?save=true', { rules: [{ id: 'q', enable: false }] });
		expect(screen.getByRole('checkbox', { name: m.m_firc_rule_toggle({ rule: 'youtu.be' }) })).not.toBeChecked();
	});

	// Мутации: открыть длинную развёрнутой; короткую — свёрнутой; не раскрыть при добавлении.
	it('own sites fold: a long card opens folded and says how many', async () => {
		const long = Array.from({ length: 11 }, (_, i) => rule(`s${i}.example`));
		await open({ rules: long });
		const rules = () => within(card(m.m_firc_card_rules()));
		const title = () => rules().getByRole('button', { name: m.m_firc_card_rules() });
		expect(title()).toHaveAttribute('aria-expanded', 'false');
		expect(rules().getByText(m.m_firc_count_sites({ count: 11 }))).toBeInTheDocument();
		expect(button('s0.example')).toBeNull();
		await press(title());
		expect(button('s0.example')).toBeInTheDocument();
		await press(title());
		await press(rules().getByRole('button', { name: m.common_add() }));
		expect(title()).toHaveAttribute('aria-expanded', 'true');
		cleanup();
		await open({ rules: long.slice(1) });
		expect(title()).toHaveAttribute('aria-expanded', 'true');
	});

	it('says which group above already has the rule', async () => {
		await open();
		cleanup();
		h.server = [group('up', { name: 'Верхняя', rules: [rule('ytimg.com', { id: 'u' })] }), video()];
		await show();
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

	// Мутации: удалить без вопроса; уйти при отказе; спросить о правках удалённой.
	it('deletes the group after a question and goes back to the list', async () => {
		await open();
		const ask = async () => press((await menu(m.m_firc_group_actions()))(m.common_delete()));
		const agree = () => press(within(screen.getByRole('dialog')).getByRole('button', { name: m.common_delete() }));
		await ask();
		expect(screen.getByRole('dialog')).toHaveTextContent('Видео');
		expect(h.del).not.toHaveBeenCalled();
		h.del.mockRejectedValueOnce(new ApiError('firc.daemon', 'нет', 400));
		await agree();
		expect(h.goto).not.toHaveBeenCalled();
		expect(screen.getByRole('alert')).toHaveTextContent(m.m_firc_group_delete_failed());
		await press(screen.getByRole('checkbox', { name: m.m_firc_dns_cloudflare() }));
		await ask();
		await agree();
		expect(h.del).toHaveBeenLastCalledWith('/groups/a?save=true');
		expect(h.goto).toHaveBeenCalledExactlyOnceWith('/engine/firc');
		expect(button(m.common_save())).toBeNull();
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
		h.server = [];
		await show();
		expect(screen.getByText(m.m_firc_group_missing())).toBeInTheDocument();
		cleanup();
		h.get.mockClear();
		await open({}, fircStatus({ running: false }));
		expect(screen.getByText(m.m_firc_groups_off())).toBeInTheDocument();
		expect(h.get).not.toHaveBeenCalled();
	});
});
