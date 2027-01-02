// Страница терминала: сообщения по фазе, ввод, секреты, уход. Подменены экран (xterm) и Link.
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen as ui, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { get } from 'svelte/store';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import type { Deps, Link } from '$lib/modules/terminal/link';
import type { Phase } from '$lib/modules/terminal';
import Page from './Terminal.svelte';

interface Nav {
	type?: string;
	delta?: number;
	willUnload: boolean;
	from: { route: { id: string } };
	to: { route: { id: string }; url: URL } | null;
	cancel: () => void;
}

const h = vi.hoisted(() => ({
	narrow: false,
	coarse: false,
	before: undefined as undefined | ((nav: Nav) => void),
	after: undefined as undefined | (() => void),
	goto: vi.fn(),
	appCursor: false,
	deps: undefined as undefined | Deps,
	link: undefined as unknown as FakeLink,
	/** Props экрана: `ondata` — ввод с клавиатуры. */
	props: undefined as unknown as {
		ondata: (d: string) => void;
		onresize: (cols: number, rows: number) => void;
		fontSize: number;
		connected: boolean;
	},
	term: {
		write: vi.fn(),
		size: () => ({ cols: 80, rows: 24 }),
		focus: vi.fn(),
		clear: vi.fn(),
		appCursor: () => h.appCursor,
		find: vi.fn(),
		paste: vi.fn(),
		hasText: vi.fn(),
	},
}));

vi.stubGlobal('matchMedia', (query: string) => ({
	matches: (h.narrow && query.includes('max-width')) || (h.coarse && query.includes('coarse')),
	addEventListener() {},
	removeEventListener() {},
}));
vi.mock('$app/navigation', () => ({
	goto: h.goto,
	afterNavigate: (fn: () => void) => (h.after = fn),
	beforeNavigate: (fn: (nav: Nav) => void) => (h.before = fn),
}));
vi.mock('$lib/modules/terminal/TerminalScreen.svelte', () => ({
	default: (_: unknown, props: typeof h.props) => {
		h.props = props;
		return h.term;
	},
}));
vi.mock('$lib/modules/terminal/link', async (orig) => ({
	...(await orig<typeof import('$lib/modules/terminal/link')>()),
	createLink: (deps: Deps) => {
		h.deps = deps;
		return h.link;
	},
}));

/** Сеанс здесь гаснет только в `leave()`, как у настоящего Link. */
function fakeLink() {
	const subs = new Set<() => void>();
	const link = {
		phase: 'connecting' as Phase,
		reason: '',
		exit: null as Link['exit'],
		session: false,
		set(phase: Phase, reason = '') {
			link.phase = phase;
			link.reason = reason;
			for (const fn of subs) fn();
		},
		subscribe: (fn: () => void) => {
			subs.add(fn);
			return () => subs.delete(fn);
		},
		connect: vi.fn(),
		send: vi.fn(),
		resize: vi.fn(),
		leave: vi.fn(() => {
			link.session = false;
			link.set('closed');
		}),
		restart: vi.fn(async () => {}),
		hasSession: () => link.session,
		destroy: vi.fn(),
	};
	return link satisfies Link;
}
type FakeLink = ReturnType<typeof fakeLink>;

const PAGE = '/(m-terminal)/terminal';

/** Переход внутри панели; возвращает, отменила ли его страница. */
function navigate(url: URL, over: Partial<Nav> = {}): boolean {
	const cancel = vi.fn();
	h.before!({ willUnload: false, from: { route: { id: PAGE } }, to: { route: { id: url.pathname }, url }, cancel, ...over });
	return cancel.mock.calls.length > 0;
}

async function flush() {
	for (let i = 0; i < 8; i++) await tick();
}

async function mount(phase: Phase = 'connected') {
	const r = render(Page);
	h.link.set(phase);
	await flush();
	return r;
}

const button = (name: string) => ui.getByRole('button', { name });
const item = (label: string) => ui.queryByRole('menuitem', { name: new RegExp(`^${label}`) });

async function choose(label: string) {
	await fireEvent.click(button(m.m_terminal_menu()));
	await fireEvent.click(item(label)!);
	await flush();
}

const TUNNELS = new URL('http://localhost/tunnels');

beforeEach(() => {
	h.link = fakeLink();
	h.narrow = false;
	h.coarse = false;
	h.appCursor = false;
	h.goto.mockReset().mockImplementation(async (url: URL) => void navigate(url));
	for (const fn of [h.term.write, h.term.focus, h.term.clear, h.term.find, h.term.paste]) fn.mockReset();
	h.term.hasText.mockReset().mockReturnValue(true);
	sessionStorage.clear();
	localStorage.clear();
	notifications.clearAll();
});
afterEach(() => {
	cleanup();
	Reflect.deleteProperty(navigator, 'clipboard');
	Reflect.deleteProperty(window, 'visualViewport');
});

describe('сообщения', () => {
	it.each<[Phase, () => string, () => string, boolean]>([
		['lost', m.m_terminal_lost_title, m.m_terminal_connect, false],
		['elsewhere', m.m_terminal_elsewhere_title, m.m_terminal_elsewhere_action, true],
		['taken', m.m_terminal_taken_title, m.m_terminal_taken_action, true],
		['closed', m.m_terminal_state_ended, m.m_terminal_new_session, false],
		['ended', m.m_terminal_state_ended, m.m_terminal_new_session, false],
		['noLogin', m.m_terminal_no_login_title, m.common_retry, false],
	])('notice_per_phase: %s', async (phase, title, action, takeover) => {
		await mount(phase);
		h.link.connect.mockClear();
		const notice = within(ui.getByRole('alert'));
		expect(notice.getByText(title())).toBeInTheDocument();
		await fireEvent.click(notice.getByRole('button', { name: action() }));
		expect(h.link.connect).toHaveBeenCalledExactlyOnceWith({ takeover });
	});

	it('notice_hidden_while_connecting: повтор на экране сообщением не закрыт', async () => {
		await mount('connecting');
		expect(ui.queryByRole('alert')).toBeNull();
		expect(ui.getByRole('status')).toHaveTextContent(m.m_terminal_state_connecting());
		h.link.set('connected');
		await flush();
		expect(ui.queryByRole('alert')).toBeNull();
	});

	it('elsewhere_text_follows_b29', async () => {
		await mount('elsewhere');
		expect(ui.getByRole('alert')).toHaveTextContent('Сеанс продолжится здесь');
		expect(ui.getByRole('alert')).not.toHaveTextContent('прервётся');
	});

	it('lost_reason_in_words', async () => {
		await mount();
		h.link.set('lost', 'stopping');
		await flush();
		expect(ui.getByRole('alert')).toHaveTextContent(m.m_terminal_lost_stopping());
		h.link.set('lost', 'somethingNew');
		await flush();
		expect(ui.getByRole('alert')).toHaveTextContent(m.m_terminal_lost_other());
		expect(ui.getByRole('alert')).not.toHaveTextContent('somethingNew');
	});

	it.each<Phase>(['lost', 'ended', 'closed'])('text_kept_only_if_there_is_text: %s', async (phase) => {
		await mount(phase);
		expect(ui.getByRole('alert')).toHaveTextContent(m.m_terminal_text_kept());
		h.term.hasText.mockReturnValue(false);
		h.link.set(phase);
		await flush();
		expect(ui.getByRole('alert')).not.toHaveTextContent(m.m_terminal_text_kept());
	});
});

describe('связь', () => {
	it('page_connects_once_on_entry', async () => {
		await mount();
		expect(h.link.connect).toHaveBeenCalledExactlyOnceWith();
	});

	it('screen_size_reaches_session', async () => {
		await mount();
		h.props.onresize(100, 30);
		expect(h.link.resize).toHaveBeenCalledExactlyOnceWith(100, 30);
	});

	it('screen_knows_if_connected: от этого зависит Tab', async () => {
		await mount('lost');
		expect(h.props.connected).toBe(false);
		h.link.set('connected');
		await flush();
		expect(h.props.connected).toBe(true);
	});
});

describe('логин и пароль', () => {
	const field = (label: string) => ui.getByLabelText<HTMLInputElement>(label, { selector: 'input' });

	it('secret_sent_only_on_click_b34', async () => {
		sessionStorage.setItem('awgm.terminal.password', 's3cret');
		await mount();
		h.deps!.screen.write(new TextEncoder().encode('Password: '));
		h.deps!.screen.write('Password: ');
		await flush();
		expect(h.term.write).toHaveBeenCalledTimes(2);
		expect(h.link.send).not.toHaveBeenCalled();
		await choose(m.m_terminal_enter_password());
		expect(h.link.send).toHaveBeenCalledExactlyOnceWith('s3cret\r');
	});

	it('secret_prompt_masks_password', async () => {
		await mount();
		await choose(m.m_terminal_enter_password());
		expect(field(m.m_terminal_password())).toHaveAttribute('type', 'password');
		// Клавиши — в поле, а не в оболочку под окном.
		expect(field(m.m_terminal_password())).toHaveFocus();
		await fireEvent.input(field(m.m_terminal_password()), { target: { value: 's3cret' } });
		await fireEvent.click(button(m.m_terminal_enter()));
		await flush();
		expect(h.link.send).toHaveBeenCalledExactlyOnceWith('s3cret\r');
		expect(ui.queryByRole('dialog')).toBeNull();
		expect(document.body.innerHTML).not.toContain('s3cret');
		expect(JSON.stringify(get(notifications))).not.toContain('s3cret');
	});

	it('secret_prompt_shows_login', async () => {
		await mount();
		await choose(m.m_terminal_enter_login());
		expect(field(m.m_terminal_login())).toHaveAttribute('type', 'text');
	});

	it('secret_prompt_cancel_sends_nothing', async () => {
		await mount();
		await choose(m.m_terminal_enter_password());
		await fireEvent.input(field(m.m_terminal_password()), { target: { value: 's3cret' } });
		await fireEvent.click(button(m.common_cancel()));
		await flush();
		expect(ui.queryByRole('dialog')).toBeNull();
		expect(h.link.send).not.toHaveBeenCalled();
		expect(sessionStorage.length).toBe(0);
	});

	it('secret_waits_for_connection', async () => {
		await mount();
		await choose(m.m_terminal_enter_password());
		await fireEvent.input(field(m.m_terminal_password()), { target: { value: 's3cret' } });
		h.link.set('lost', 'noAnswer');
		await flush();
		expect(button(m.m_terminal_enter())).toBeDisabled();
		await fireEvent.submit(field(m.m_terminal_password()).form!);
		await flush();
		expect(field(m.m_terminal_password())).toHaveValue('s3cret');
		expect(ui.getByText(m.m_terminal_wait_connection())).toBeInTheDocument();
		expect(h.link.send).not.toHaveBeenCalled();

		h.link.set('connected');
		await flush();
		await fireEvent.click(button(m.m_terminal_enter()));
		await flush();
		expect(h.link.send).toHaveBeenCalledExactlyOnceWith('s3cret\r');
	});

	it('forget_item_visible_only_with_secrets', async () => {
		await mount();
		await fireEvent.click(button(m.m_terminal_menu()));
		expect(item(m.m_terminal_forget())).toBeNull();
		await fireEvent.click(button(m.m_terminal_menu()));

		await choose(m.m_terminal_enter_login());
		await fireEvent.input(field(m.m_terminal_login()), { target: { value: 'root' } });
		await fireEvent.submit(field(m.m_terminal_login()).form!);
		await flush();
		expect(sessionStorage.length).toBe(1);

		await choose(m.m_terminal_forget());
		expect(sessionStorage.length).toBe(0);
		await fireEvent.click(button(m.m_terminal_menu()));
		expect(item(m.m_terminal_enter_login())).toBeInTheDocument();
		expect(item(m.m_terminal_forget())).toBeNull();
	});
});

describe('ввод', () => {
	it('sticky_ctrl_applies_once', async () => {
		h.narrow = true;
		await mount();
		await fireEvent.click(button('Ctrl'));
		expect(button('Ctrl')).toHaveAttribute('aria-pressed', 'true');
		// Ответ xterm на запрос программы Ctrl не тратит.
		h.props.ondata('\x1b[0n');
		h.props.ondata('c');
		h.props.ondata('c');
		expect(h.link.send.mock.calls).toEqual([['\x1b[0n'], ['\x03'], ['c']]);
		await flush();
		expect(button('Ctrl')).toHaveAttribute('aria-pressed', 'false');
	});

	it('sticky_ctrl_cyrillic_layout', async () => {
		h.narrow = true;
		await mount();
		await fireEvent.click(button('Ctrl'));
		h.props.ondata('с');
		expect(h.link.send.mock.calls).toEqual([['\x03']]);
	});

	it('sticky_ctrl_waits_for_key_with_code', async () => {
		h.narrow = true;
		await mount();
		await fireEvent.click(button('Ctrl'));
		h.props.ondata('1');
		expect(h.link.send).not.toHaveBeenCalled();
		// Enter — не знак: проходит как есть.
		h.props.ondata('\r');
		h.props.ondata('c');
		expect(h.link.send.mock.calls).toEqual([['\r'], ['\x03']]);
	});

	it('row_key_releases_ctrl', async () => {
		h.narrow = true;
		await mount();
		await fireEvent.click(button('Ctrl'));
		await fireEvent.click(button('Tab'));
		h.props.ondata('c');
		expect(h.link.send.mock.calls).toEqual([['\t'], ['c']]);
	});

	it('arrow_keys_follow_app_cursor_mode', async () => {
		h.narrow = true;
		await mount();
		await fireEvent.click(button(m.m_terminal_key_up()));
		h.appCursor = true;
		await fireEvent.click(button(m.m_terminal_key_left()));
		expect(h.link.send.mock.calls).toEqual([['\x1b[A'], ['\x1bOD']]);
	});

	it('screen_takes_focus_after_transition: SvelteKit уводит его на body', async () => {
		await mount();
		h.term.focus.mockClear();
		h.after!();
		expect(h.term.focus).toHaveBeenCalledOnce();
	});

	it('row_key_keeps_focus_on_screen: нажатие не закрывает экранную клавиатуру', async () => {
		h.narrow = true;
		await mount();
		// `false` — действие по умолчанию (перенос фокуса на кнопку) отменено.
		expect(await fireEvent.mouseDown(button('Esc'))).toBe(false);
	});

	const pasteField = () => ui.getByLabelText<HTMLTextAreaElement>(m.m_terminal_paste_label());

	it.each([
		['без clipboard', undefined],
		['отказ браузера', { readText: () => Promise.reject(new Error('NotAllowedError')) }],
	])('paste_by_hand_without_clipboard_api: %s', async (_, clipboard) => {
		if (clipboard) Object.defineProperty(navigator, 'clipboard', { configurable: true, value: clipboard });
		await mount();
		await choose(m.m_terminal_paste());
		expect(pasteField()).toHaveFocus();
		expect(button(m.m_terminal_paste_send())).toBeDisabled();
		await fireEvent.input(pasteField(), { target: { value: 'a\nb' } });
		await fireEvent.click(button(m.m_terminal_paste_send()));
		await flush();
		expect(h.term.paste).toHaveBeenCalledExactlyOnceWith('a\nb');
		expect(h.link.send).not.toHaveBeenCalled();
		expect(ui.queryByRole('dialog')).toBeNull();
	});

	it('paste_by_hand_cancel_sends_nothing', async () => {
		await mount();
		await choose(m.m_terminal_paste());
		await fireEvent.input(pasteField(), { target: { value: 'x' } });
		await fireEvent.click(button(m.common_cancel()));
		await flush();
		expect(ui.queryByRole('dialog')).toBeNull();
		expect(h.term.paste).not.toHaveBeenCalled();
	});

	/** Буфер, который отдаст текст, когда пользователь разрешит. */
	function slowClipboard() {
		let allow!: (text: string) => void;
		const text = new Promise<string>((resolve) => (allow = resolve));
		Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { readText: () => text } });
		return allow;
	}

	it('paste_kept_when_connection_breaks', async () => {
		const allow = slowClipboard();
		await mount();
		await choose(m.m_terminal_paste());
		h.link.set('lost', 'noAnswer');
		allow('ls');
		await flush();
		expect(h.term.paste).not.toHaveBeenCalled();
		expect(pasteField()).toHaveValue('ls');
		expect(button(m.m_terminal_paste_send())).toBeDisabled();
		h.link.set('connected');
		await flush();
		await fireEvent.click(button(m.m_terminal_paste_send()));
		expect(h.term.paste).toHaveBeenCalledExactlyOnceWith('ls');
	});

	it('paste_after_leaving_does_nothing', async () => {
		const allow = slowClipboard();
		const { unmount } = await mount();
		await choose(m.m_terminal_paste());
		unmount();
		h.term.focus.mockClear();
		allow('ls');
		await flush();
		expect(h.term.paste).not.toHaveBeenCalled();
		expect(h.term.focus).not.toHaveBeenCalled();
	});

	it('paste_goes_through_screen: переводы строк и скобки вставки — дело xterm', async () => {
		Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { readText: async () => 'a\nb' } });
		await mount();
		await choose(m.m_terminal_paste());
		expect(h.term.paste).toHaveBeenCalledExactlyOnceWith('a\nb');
		expect(h.link.send).not.toHaveBeenCalled();
		expect(ui.queryByRole('dialog')).toBeNull();
	});

	it('menu_input_items_disabled_without_connection', async () => {
		await mount('lost');
		await fireEvent.click(button(m.m_terminal_menu()));
		expect(item(m.m_terminal_paste())).toBeDisabled();
		expect(item(m.m_terminal_enter_login())).toBeDisabled();
		expect(item(m.m_terminal_enter_password())).toBeDisabled();
		expect(item(m.m_terminal_restart())).toBeEnabled();
	});

	it('clear_and_restart_reach_session', async () => {
		await mount();
		await choose(m.m_terminal_clear());
		expect(h.term.clear).toHaveBeenCalledOnce();
		expect(h.link.send).toHaveBeenCalledExactlyOnceWith('\x0c');
		await choose(m.m_terminal_restart());
		expect(h.link.restart).toHaveBeenCalledOnce();
	});
});

describe('полоса', () => {
	it('narrow_bar_hides_search_and_fullscreen', async () => {
		h.narrow = true;
		await mount();
		expect(ui.queryByRole('button', { name: m.m_terminal_search() })).toBeNull();
		expect(ui.queryByRole('button', { name: m.m_terminal_expand() })).toBeNull();
		expect(button(m.m_terminal_font_smaller())).toBeInTheDocument();
		expect(button(m.m_terminal_menu())).toBeInTheDocument();
		expect(ui.getByRole('group', { name: m.m_terminal_keys() })).toBeInTheDocument();
	});

	it('keys_row_for_finger_on_wide_screen: телефон набок, планшет', async () => {
		h.coarse = true;
		await mount();
		expect(ui.getByRole('group', { name: m.m_terminal_keys() })).toBeInTheDocument();
		expect(button(m.m_terminal_search())).toBeInTheDocument();
	});

	it('wide_bar_has_search_and_fullscreen, ряда клавиш нет', async () => {
		await mount();
		expect(ui.queryByRole('group', { name: m.m_terminal_keys() })).toBeNull();
		await fireEvent.click(button(m.m_terminal_expand()));
		expect(button(m.m_terminal_collapse())).toBeInTheDocument();
		await fireEvent.click(button(m.m_terminal_search()));
		const query = ui.getByRole<HTMLInputElement>('searchbox', { name: m.m_terminal_search() });
		await flush();
		expect(query).toHaveFocus();
		h.term.find.mockReturnValue(false);
		await fireEvent.input(query, { target: { value: 'awg' } });
		await fireEvent.submit(query.form!);
		expect(h.term.find).toHaveBeenCalledExactlyOnceWith('awg');
		expect(ui.getByText(m.m_terminal_search_none())).toBeInTheDocument();
	});

	it('font_size_is_saved_and_bounded', async () => {
		localStorage.setItem('awgm.terminal.fontSize', '23');
		await mount();
		await fireEvent.click(button(m.m_terminal_font_larger()));
		expect(h.props.fontSize).toBe(24);
		expect(localStorage.getItem('awgm.terminal.fontSize')).toBe('24');
		expect(button(m.m_terminal_font_larger())).toBeDisabled();
	});
});

describe('уход', () => {
	it('leave_dialog_only_with_session_b17', async () => {
		await mount();
		expect(navigate(TUNNELS)).toBe(false);
		await flush();
		expect(ui.queryByRole('dialog')).toBeNull();

		h.link.session = true;
		expect(navigate(TUNNELS)).toBe(true);
		await flush();
		// Клавиши — в окно, а не в оболочку под ним.
		expect(ui.getByRole('dialog', { name: m.m_terminal_leave_title() })).toContainElement(document.activeElement as HTMLElement);
		await fireEvent.click(button(m.routing_page_stay()));
		expect(ui.queryByRole('dialog')).toBeNull();
		expect(h.link.leave).not.toHaveBeenCalled();
		expect(h.goto).not.toHaveBeenCalled();
	});

	it('leave_closes_session_and_goes_at_once_n4', async () => {
		await mount();
		h.link.session = true;
		navigate(TUNNELS);
		await flush();
		let cancelled: boolean | undefined;
		h.goto.mockImplementation(async (url: URL) => void (cancelled = navigate(url)));
		await fireEvent.click(button(m.m_terminal_leave_action()));
		expect(h.link.leave).toHaveBeenCalledOnce();
		expect(h.goto).toHaveBeenCalledExactlyOnceWith(TUNNELS);
		expect(cancelled).toBe(false);
	});

	it('back_button_steps_history', async () => {
		const go = vi.spyOn(history, 'go').mockImplementation(() => {});
		const back = vi.spyOn(history, 'back').mockImplementation(() => {});
		await mount();
		h.link.session = true;
		expect(navigate(TUNNELS, { type: 'popstate', delta: -1 })).toBe(true);
		await flush();
		await fireEvent.click(button(m.m_terminal_leave_action()));
		expect(h.link.leave).toHaveBeenCalledOnce();
		expect(go).toHaveBeenCalledExactlyOnceWith(-1);
		expect(back).not.toHaveBeenCalled();
		expect(h.goto).not.toHaveBeenCalled();
		go.mockRestore();
		back.mockRestore();
	});

	it('same_page_and_unload_ask_no_dialog', async () => {
		await mount();
		h.link.session = true;
		expect(navigate(new URL('http://localhost/terminal'), { to: { route: { id: PAGE }, url: TUNNELS } })).toBe(false);
		expect(navigate(TUNNELS, { willUnload: true })).toBe(false);
	});

	it('unload_asks_only_with_session', async () => {
		await mount();
		const asked = () => !window.dispatchEvent(new Event('beforeunload', { cancelable: true }));
		expect(asked()).toBe(false);
		h.link.session = true;
		expect(asked()).toBe(true);
		expect(h.link.leave).not.toHaveBeenCalled();
	});

	it('page_removed_by_shell_keeps_session_b16', async () => {
		const { unmount } = await mount();
		h.link.session = true;
		unmount();
		expect(h.link.leave).not.toHaveBeenCalled();
		expect(h.link.destroy).toHaveBeenCalledOnce();
	});

	it('transition_that_came_back_is_not_leaving', async () => {
		const { unmount } = await mount('connecting');
		navigate(TUNNELS);
		h.after!();
		h.link.session = true;
		unmount();
		expect(h.link.leave).not.toHaveBeenCalled();
	});

	it('session_started_during_transition_is_closed', async () => {
		const { unmount } = await mount('connecting');
		expect(navigate(TUNNELS)).toBe(false);
		h.link.session = true;
		h.term.hasText.mockClear();
		unmount();
		expect(h.link.leave).toHaveBeenCalledOnce();
		// Экрана уже нет.
		expect(h.term.hasText).not.toHaveBeenCalled();
		expect(h.link.leave.mock.invocationCallOrder[0]).toBeLessThan(h.link.destroy.mock.invocationCallOrder[0]);
	});
});

it('page_fits_above_screen_keyboard', async () => {
	const view = Object.assign(new EventTarget(), { height: 640, scale: 1, offsetTop: 0 });
	Object.defineProperty(window, 'visualViewport', { configurable: true, value: view });
	const { container } = await mount();
	const root = container.querySelector<HTMLElement>('.terminal-page')!;
	vi.spyOn(root.parentElement!, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 64, 320, 576));
	Object.assign(view, { height: 300, offsetTop: 40 });
	view.dispatchEvent(new Event('resize'));
	await flush();
	expect(root.style.getPropertyValue('--covered')).toBe('340px');
	expect(root.style.top).toBe('40px');
	// Увеличение щипком — не клавиатура.
	Object.assign(view, { height: 330, scale: 2, offsetTop: 100 });
	view.dispatchEvent(new Event('scroll'));
	await flush();
	expect(root.style.getPropertyValue('--covered')).toBe('0px');
	expect(root.style.top).toBe('0px');
});
