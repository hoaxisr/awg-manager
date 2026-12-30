// Страница целиком: запросы — подменой, стор и компоненты — настоящие.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import type { FircStatus } from '$lib/modules/firc';
import { flush } from '$lib/test-utils/flush';
import { autolistState, candidate, fircStatus, settingsRes } from '$lib/modules/firc/fixtures.test-helper';

const h = vi.hoisted(() => ({
	getStatus: vi.fn(),
	disable: vi.fn(),
	adopt: vi.fn(),
	giveBack: vi.fn(),
	install: vi.fn(),
	upgrade: vi.fn(),
	get: vi.fn(),
	put: vi.fn(),
	restart: vi.fn(),
	goto: vi.fn(),
}));
vi.mock('$lib/modules/firc/api', async (orig) => ({
	...(await orig<typeof import('$lib/modules/firc/api')>()),
	getStatus: h.getStatus,
	disable: h.disable,
	adopt: h.adopt,
	giveBack: h.giveBack,
	restart: h.restart,
	install: h.install,
	upgrade: h.upgrade,
	v1: { get: h.get, put: h.put },
}));
vi.mock('$lib/api/tunnels', () => ({ list: async () => [] }));
vi.mock('$app/navigation', () => ({ goto: h.goto, beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { writable } = await import('svelte/store');
	return { page: writable({ url: new URL('http://localhost/engine/firc') }) };
});

import Page from './+page.svelte';
import { page as location$ } from '$app/stores';
import type { Writable } from 'svelte/store';

const address = location$ as unknown as Writable<{ url: URL }>;
const goTo = (to: string) => address.set({ url: new URL(to, 'http://localhost') });

async function open(status: FircStatus = fircStatus()) {
	h.getStatus.mockResolvedValue(status);
	const r = render(Page);
	await flush();
	return r;
}
const button = (name: string) => screen.queryByRole('button', { name });
const item = (name: string) => screen.queryByRole('menuitem', { name });
const press = async (el: Element) => {
	await fireEvent.click(el);
	await flush();
};
const openMenu = () => press(screen.getByRole('button', { name: m.m_firc_actions() }));
const toggle = () => screen.getByRole<HTMLInputElement>('checkbox', { name: m.m_firc_toggle() });
const selected = () => document.querySelector('.tab-row .tab.active')?.firstChild?.textContent?.trim();
const groupsTab = () => screen.getByRole('button', { name: new RegExp(`^${m.m_firc_tab_groups()}`) });

/** `fircd`: что отдаёт каждое чтение. */
const answer = (groups: unknown[], found: string[] = [], pendingRestart: string[] = []) =>
	h.get.mockImplementation(async (path: string) => {
		if (path === '/system/autolist') return autolistState({ candidates: found.map((d) => candidate(d)) });
		if (path === '/system/settings') return settingsRes({ 'app.autolist.enabled': true }, pendingRestart);
		return { groups, interfaces: [], tunnels: [], hosts: [] };
	});

beforeEach(() => {
	goTo('/engine/firc');
	answer([{ id: 'x', interface: 'nwg0' }]);
});
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
});

describe('страница маршрутизации FIRC', () => {
	it('tells that the policy filter does not act while the service runs', async () => {
		await open();
		expect(screen.getByText(m.common_policy_filter_off())).toBeInTheDocument();
		cleanup();
		await open(fircStatus({ running: false }));
		expect(screen.queryByText(m.common_policy_filter_off())).toBeNull();
	});

	it('shows the version without the package release and switches routing off', async () => {
		await open();
		expect(screen.getByText('FIRC 0.11.0')).toBeInTheDocument();
		expect(toggle()).toBeChecked();
		await press(toggle());
		expect(h.disable).toHaveBeenCalledOnce();
		await openMenu();
		expect(item(m.m_firc_give_back())).toBeInTheDocument();
	});

	const absent = fircStatus({ state: 'absent', version: undefined, owner: 'user', running: false });
	const outdated = fircStatus({ state: 'unsupported', version: '0.9.0', running: false });
	const UPGRADE = 'opkg update && opkg upgrade firc';

	// Мутации: показывать закладки без пакета; звать `upgrade` вместо `install`; молчать о прошлом отказе.
	it('absent: installs from the panel instead of tabs', async () => {
		await open({ ...absent, op: { busy: false, error: 'нет места' } });
		expect(screen.getByText(m.m_firc_absent_title())).toBeInTheDocument();
		expect(screen.getByText(m.m_firc_absent_text())).toBeInTheDocument();
		expect(document.querySelector('.tab-row')).toBeNull();
		expect(screen.getByText('нет места')).toBeInTheDocument();
		await press(button(m.m_firc_install())!);
		expect(h.install).toHaveBeenCalledOnce();
		expect(h.upgrade).not.toHaveBeenCalled();
	});

	// Мутация: оставить кнопку при идущей операции.
	it.each([
		['install', absent, m.m_firc_install()],
		['upgrade', outdated, m.m_firc_upgrade()],
	] as const)('opened in the middle of %s: shows it, nothing to press', async (action, status, name) => {
		await open({ ...status, op: { busy: true, action } });
		expect(screen.getByRole('status')).toHaveTextContent(action === 'install' ? m.m_firc_op_install() : m.m_firc_op_upgrade());
		expect(button(name)).toBeNull();
	});

	it('outdated: updates its own package', async () => {
		await open(outdated);
		expect(screen.getByText(m.m_firc_outdated_title())).toBeInTheDocument();
		expect(screen.getByText(m.m_firc_outdated_text({ min: '0.11.0' }))).toBeInTheDocument();
		expect(document.querySelector('.tab-row')).toBeNull();
		expect(screen.queryByText(UPGRADE)).toBeNull();
		await press(button(m.m_firc_upgrade())!);
		expect(h.upgrade).toHaveBeenCalledOnce();
	});

	// Мутации: не смотреть на владельца; не смотреть на пакет.
	it.each([
		['a standalone service', { ...outdated, owner: 'user' as const }],
		['fircd without a package', { ...outdated, version: undefined }],
	])('outdated %s: only a command for the router', async (_, status) => {
		await open(status);
		expect(screen.getByText(UPGRADE)).toBeInTheDocument();
		expect(button(m.m_firc_upgrade())).toBeNull();
	});

	// Мутации: убрать пункт; показывать «последнюю версию» отказом; не закрывать пункт на время операции.
	it('updates from the menu, the latest version is not a failure', async () => {
		h.upgrade.mockRejectedValue(new ApiError('firc.up_to_date', 'в репозитории 0.11.0-1', 409));
		await open();
		await openMenu();
		await press(item(m.m_firc_upgrade())!);
		expect(h.upgrade).toHaveBeenCalledOnce();
		expect(screen.getByText(m.m_firc_up_to_date())).toBeInTheDocument();
		expect(screen.queryByRole('alert')).toBeNull();
		cleanup();
		await open(fircStatus({ op: { busy: true, action: 'upgrade' } }));
		expect(toggle()).toBeDisabled();
		await openMenu();
		expect(item(m.m_firc_upgrade())).toBeDisabled();
	});

	// Мутации: не закрывать выключатель; показывать «Вернуть» при чужой службе.
	it('standalone service: read only until handed over', async () => {
		await open(fircStatus({ owner: 'user', running: false }));
		expect(screen.getByText(m.m_firc_own_title())).toBeInTheDocument();
		expect(toggle()).toBeDisabled();
		await openMenu();
		expect(item(m.m_firc_save_groups())).toBeInTheDocument();
		for (const name of [m.m_firc_give_back(), m.m_firc_restart(), m.m_firc_upgrade(), m.m_firc_load_groups()]) expect(item(name)).toBeNull();

		await press(screen.getByRole('button', { name: m.m_firc_adopt() }));
		expect(h.adopt).not.toHaveBeenCalled();
		const confirm = screen.getAllByRole('button', { name: m.m_firc_adopt() });
		await press(confirm[confirm.length - 1]);
		expect(h.adopt).toHaveBeenCalledOnce();
	});

	// Мутации: назвать остановленную службу «Выключена» или «Не отвечает»; не сказать, как запустить.
	it('says that a silent standalone service is stopped', async () => {
		h.get.mockRejectedValue(new Error('refused'));
		await open(fircStatus({ owner: 'user', running: false }));
		expect(screen.getByText(m.m_firc_state_stopped())).toBeInTheDocument();
		expect(screen.getByText(m.m_firc_stopped_title())).toBeInTheDocument();
		expect(screen.getByText('/opt/etc/init.d/S99firc start')).toBeInTheDocument();
		expect(screen.queryByText(m.m_firc_own_title())).toBeNull();
		expect(screen.queryByText(m.m_firc_state_off())).toBeNull();
	});

	// Мутация: возвращать службе без вопроса.
	it('returns to the service only after confirmation', async () => {
		await open();
		await openMenu();
		await press(item(m.m_firc_give_back())!);
		expect(h.giveBack).not.toHaveBeenCalled();
		await press(screen.getByRole('button', { name: m.m_firc_give_back() }));
		expect(h.giveBack).toHaveBeenCalledOnce();
	});

	// Мутация: предлагать перезапуск выключенной; прятать его у упавшей.
	it.each([
		['off', { running: false }, false],
		['crashed', { running: false, lastError: 'fircd не запущен' }, true],
	])('restart when %s', async (_, over, offered) => {
		await open(fircStatus(over));
		await openMenu();
		expect(item(m.m_firc_restart())!.hasAttribute('disabled')).toBe(!offered);
	});

	it('words the refusal and keeps what the module said', async () => {
		await open();
		h.disable.mockRejectedValue(new ApiError('firc.busy', 'идёт другая операция', 409));
		await press(toggle());
		expect(screen.getByRole('alert')).toHaveTextContent(m.m_firc_error_busy());
		expect(screen.getByRole('alert')).toHaveTextContent('идёт другая операция');
	});

	it('tells about the last failed operation', async () => {
		await open(fircStatus({ running: false, lastError: 'fircd не запущен' }));
		expect(screen.getByText(m.m_firc_last_error())).toBeInTheDocument();
		expect(screen.getByText('fircd не запущен')).toBeInTheDocument();
	});

	// Мутация: незнакомое значение оставить как есть → выбранной закладки нет.
	it('keeps the tab in the address, an unknown one falls back to groups', async () => {
		goTo('/engine/firc?tab=nonsense');
		await open();
		expect(selected()).toBe(m.m_firc_tab_groups());
		goTo('/engine/firc?tab=journal');
		await flush();
		expect(selected()).toBe(m.m_firc_tab_journal());
		await press(screen.getByRole('button', { name: m.m_firc_tab_settings() }));
		expect(h.goto).toHaveBeenCalledWith('/engine/firc?tab=settings', expect.anything());
	});

	// Мутации: не отдать вид из адреса; потерять закладку при смене вида.
	it('keeps the journal view in the address', async () => {
		goTo('/engine/firc?tab=journal&view=leaks');
		await open();
		expect(screen.getByText(m.m_firc_jr_leaks_title())).toBeInTheDocument();
		await press(screen.getByRole('button', { name: m.m_firc_jr_view_events() }));
		expect(h.goto).toHaveBeenCalledWith('/engine/firc?tab=journal&view=events', expect.anything());
	});

	// Мутации: писать файл без вопроса; принять любой файл.
	it('loads groups from a file after confirmation', async () => {
		const { container } = await open();
		const input = container.querySelector<HTMLInputElement>('input[type="file"]')!;
		const choose = async (text: string) => {
			Object.defineProperty(input, 'files', { configurable: true, value: [{ text: async () => text }] });
			await press(input);
			await fireEvent.change(input);
			await flush();
		};
		await choose('not json');
		expect(screen.getByRole('alert')).toHaveTextContent(m.m_firc_load_bad());
		await choose('{"groups":[{"id":"a"}]}');
		expect(h.put).not.toHaveBeenCalled();
		await press(screen.getByRole('button', { name: m.m_firc_load_confirm() }));
		expect(h.put).toHaveBeenCalledWith('/groups?save=true', { groups: [{ id: 'a' }] });
	});

	// Мутации: не читать группы на другой закладке; показывать число у выключенной.
	it('counts the groups on the tab, whatever tab is open', async () => {
		answer([{ id: 'a', interface: 'nwg0' }, { id: 'b', interface: 'nwg0' }]);
		goTo('/engine/firc?tab=journal');
		await open();
		expect(groupsTab()).toHaveTextContent('2');
		// Выключили на открытой странице: прочитанное раньше — уже не число групп.
		h.getStatus.mockResolvedValue(fircStatus({ running: false }));
		await press(toggle());
		expect(groupsTab()).not.toHaveTextContent('2');
		cleanup();
		h.get.mockClear();
		await open(fircStatus({ running: false }));
		expect(groupsTab()).not.toHaveTextContent('2');
		expect(h.get).not.toHaveBeenCalled();
	});

	it('the group name opens its page', async () => {
		answer([{ id: 'x', name: 'Видео', interface: 'nwg0' }]);
		await open();
		await press(button('Видео')!);
		expect(h.goto).toHaveBeenCalledExactlyOnceWith('/engine/firc/groups/x');
	});

	it('counts what waits on «не открываются» and opens it', async () => {
		answer([], ['a.org', 'b.org', 'c.org']);
		goTo('/engine/firc?tab=unopened');
		await open();
		expect(screen.getByRole('button', { name: new RegExp(`^${m.m_firc_tab_unopened()}`) })).toHaveTextContent('3');
		expect(screen.getByText('a.org')).toBeInTheDocument();
	});

	// Мутации: не звать действие модуля; потерять правки при переходе между закладками.
	it('settings: restarts through the module, the draft outlives a tab change', async () => {
		answer([], [], ['app.link']);
		goTo('/engine/firc?tab=settings');
		await open();
		await press(screen.getByRole('button', { name: m.m_firc_restart() }));
		expect(h.restart).toHaveBeenCalledOnce();
		const url = () => screen.getByRole<HTMLInputElement>('textbox', { name: m.m_firc_set_check_url() });
		await fireEvent.input(url(), { target: { value: 'http://other.test' } });
		goTo('/engine/firc');
		await flush();
		goTo('/engine/firc?tab=settings');
		await flush();
		expect(url()).toHaveValue('http://other.test');
	});

	it('routing off: says so instead of an error', async () => {
		await open(fircStatus({ running: false }));
		expect(screen.getByText(m.m_firc_groups_off())).toBeInTheDocument();
		expect(screen.queryByRole('alert')).toBeNull();
	});
});
