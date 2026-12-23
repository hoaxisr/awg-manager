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
import Page from './+page.svelte';

interface Nav {
	willUnload: boolean;
	from: { route: { id: string } };
	to: { route: { id: string }; url: URL } | null;
	cancel: () => void;
}

const h = vi.hoisted(() => ({
	narrow: false,
	before: undefined as undefined | ((nav: Nav) => void),
	after: undefined as undefined | (() => void),
	goto: vi.fn(),
	appCursor: false,
	deps: undefined as undefined | Deps,
	link: undefined as unknown as FakeLink,
	/** Props экрана: `ondata` — ввод с клавиатуры. */
	props: undefined as unknown as { ondata: (d: string) => void; fontSize: number },
	term: {
		write: vi.fn(),
		size: () => ({ cols: 80, rows: 24 }),
		focus: vi.fn(),
		clear: vi.fn(),
		appCursor: () => h.appCursor,
		find: vi.fn(),
		paste: vi.fn(),
	},
}));

vi.stubGlobal('matchMedia', (query: string) => ({
	matches: h.narrow && query.includes('max-width'),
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
	h.link.connect.mockClear();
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
	h.appCursor = false;
	h.goto.mockReset().mockImplementation(async (url: URL) => void navigate(url));
	for (const fn of [h.term.write, h.term.focus, h.term.clear, h.term.find, h.term.paste]) fn.mockReset();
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

	it('paste_without_clipboard_api_hints', async () => {
		await mount();
		await choose(m.m_terminal_paste());
		expect(get(notifications).map((n) => n.message)).toEqual([expect.stringContaining('Ctrl+Shift+V')]);
		expect(h.link.send).not.toHaveBeenCalled();
	});

	it('paste_goes_through_screen: переводы строк и скобки вставки — дело xterm', async () => {
		Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { readText: async () => 'a\nb' } });
		await mount();
		await choose(m.m_terminal_paste());
		expect(h.term.paste).toHaveBeenCalledExactlyOnceWith('a\nb');
		expect(h.link.send).not.toHaveBeenCalled();
		expect(get(notifications)).toEqual([]);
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

	it('wide_bar_has_search_and_fullscreen, ряда клавиш нет', async () => {
		await mount();
		expect(ui.queryByRole('group', { name: m.m_terminal_keys() })).toBeNull();
		await fireEvent.click(button(m.m_terminal_expand()));
		expect(button(m.m_terminal_collapse())).toBeInTheDocument();
		await fireEvent.click(button(m.m_terminal_search()));
		const query = ui.getByRole<HTMLInputElement>('searchbox', { name: m.m_terminal_search() });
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
		const dialog = within(ui.getByRole('dialog', { name: m.m_terminal_leave_title() }));
		const stay = dialog.getByRole('button', { name: m.routing_page_stay() });
		expect(stay).toHaveFocus();
		await fireEvent.click(stay);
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
		// Последняя: у крестика окна то же имя.
		await fireEvent.click(ui.getAllByRole('button', { name: m.common_close() }).at(-1)!);
		expect(h.link.leave).toHaveBeenCalledOnce();
		expect(h.goto).toHaveBeenCalledExactlyOnceWith(TUNNELS);
		expect(cancelled).toBe(false);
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

	it('session_started_during_transition_is_closed', async () => {
		const { unmount } = await mount('connecting');
		expect(navigate(TUNNELS)).toBe(false);
		h.link.session = true;
		unmount();
		expect(h.link.leave).toHaveBeenCalledOnce();
		expect(h.link.leave.mock.invocationCallOrder[0]).toBeLessThan(h.link.destroy.mock.invocationCallOrder[0]);
	});
});

it('page_fits_above_screen_keyboard', async () => {
	const view = Object.assign(new EventTarget(), { height: 640, scale: 1, offsetTop: 0 });
	Object.defineProperty(window, 'visualViewport', { configurable: true, value: view });
	const { container } = await mount();
	const root = container.querySelector<HTMLElement>('.terminal')!;
	Object.assign(view, { height: 300, offsetTop: 40 });
	view.dispatchEvent(new Event('resize'));
	await flush();
	expect(root.style.getPropertyValue('--visible')).toBe('300px');
	expect(root.style.top).toBe('40px');
	// Увеличение щипком — не клавиатура.
	Object.assign(view, { height: 320, scale: 2, offsetTop: 100 });
	view.dispatchEvent(new Event('scroll'));
	await flush();
	expect(root.style.getPropertyValue('--visible')).toBe('640px');
	expect(root.style.top).toBe('0px');
});
