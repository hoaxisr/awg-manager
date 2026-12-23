import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';

vi.mock('@xterm/xterm', () => ({
	Terminal: class {
		cols = 80;
		rows = 24;
		options = {};
		loadAddon() {}
		open() {}
		onData() {}
		onResize() {}
		write() {}
		writeln() {}
		clear() {}
		dispose() {}
	},
}));
vi.mock('@xterm/addon-fit', () => ({ FitAddon: class { fit() {} } }));
vi.mock('$lib/stores/theme', async () => ({
	theme: (await import('svelte/store')).readable({}),
	resolveThemeTokens: () => ({}),
}));
const { terminalStatus } = vi.hoisted(() => ({ terminalStatus: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api: { terminalStatus } }));
vi.mock('$lib/utils/xterm-theme', () => ({ buildXtermTheme: () => ({}) }));

import TerminalView from './TerminalView.svelte';

class FakeSocket {
	static OPEN = 1;
	static all: FakeSocket[] = [];
	/** Сервер отвечает на рукопожатие отказом (409). */
	static refuse = false;
	readyState = 1;
	binaryType = '';
	onopen: ((ev: Event) => void) | null = null;
	onclose: ((ev: CloseEvent) => void) | null = null;
	onerror: ((ev: Event) => void) | null = null;
	onmessage: ((ev: MessageEvent) => void) | null = null;
	constructor() {
		FakeSocket.all.push(this);
		queueMicrotask(() => {
			if (!FakeSocket.refuse) return this.onopen?.(new Event('open'));
			this.onerror?.(new Event('error'));
			this.drop(1006);
		});
	}
	send() {}
	close() {}
	/** Сервер закрыл соединение с кодом code. */
	drop(code: number) {
		this.readyState = 3;
		this.onclose?.({ code } as CloseEvent);
	}
}

beforeEach(() => {
	FakeSocket.all = [];
	FakeSocket.refuse = false;
	vi.stubGlobal('WebSocket', FakeSocket);
	vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
});
afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
});

// F1042: `exit` — конец сеанса, а не обрыв.
describe('TerminalView: конец сеанса и обрыв', () => {
	const onreconnect = vi.fn(async () => {});

	beforeEach(() => onreconnect.mockClear());

	async function connected() {
		render(TerminalView, { props: { onreconnect } });
		await waitFor(() => expect(FakeSocket.all).toHaveLength(1));
		// onopen → connectSocket → termInstance: ждём, пока компонент дочитает подключение.
		await new Promise((r) => setTimeout(r));
		return FakeSocket.all[0];
	}

	it('код 4000 — сам не переподключается, новый сеанс по кнопке', async () => {
		(await connected()).drop(4000);
		const button = await screen.findByRole('button', { name: m.terminal_view_new_session() });
		expect(screen.getByText(m.terminal_view_ended())).toBeInTheDocument();
		await new Promise((r) => setTimeout(r));
		expect(onreconnect).not.toHaveBeenCalled();
		expect(FakeSocket.all).toHaveLength(1);

		await fireEvent.click(button);
		await waitFor(() => expect(FakeSocket.all).toHaveLength(2));
		expect(screen.queryByText(m.terminal_view_ended())).not.toBeInTheDocument();
	});

	it('обрыв без кода — переподключается сам (#588)', async () => {
		(await connected()).drop(1006);
		await waitFor(() => expect(FakeSocket.all).toHaveLength(2));
		expect(onreconnect).toHaveBeenCalledOnce();
		expect(screen.queryByText(m.terminal_view_ended())).not.toBeInTheDocument();
	});
});

// Причину отказа рукопожатия браузер не отдаёт — её называет состояние терминала.
describe('TerminalView: подключиться не удалось', () => {
	async function refused(status: () => Promise<unknown>) {
		FakeSocket.refuse = true;
		terminalStatus.mockReset().mockImplementation(status);
		const onbusy = vi.fn();
		const onerror = vi.fn();
		const onreconnect = vi.fn(async () => {});
		render(TerminalView, { props: { onbusy, onerror, onreconnect } });
		await waitFor(() => expect(onbusy.mock.calls.length + onerror.mock.calls.length).toBe(1));
		expect(FakeSocket.all).toHaveLength(1);
		expect(onreconnect).not.toHaveBeenCalled();
		return { onbusy, onerror };
	}

	it('сеанс открыт в другой вкладке — «занят», а не ошибка', async () => {
		const { onbusy, onerror } = await refused(async () => ({ installed: true, running: true, sessionActive: true }));
		expect(onbusy).toHaveBeenCalledOnce();
		expect(onerror).not.toHaveBeenCalled();
	});

	it('сеанс свободен или состояние не прочитать — ошибка подключения', async () => {
		for (const status of [
			async () => ({ installed: true, running: true, sessionActive: false }),
			async () => Promise.reject(new Error('down')),
		]) {
			FakeSocket.all = [];
			const { onbusy, onerror } = await refused(status);
			expect(onerror).toHaveBeenCalledExactlyOnceWith(m.terminal_view_err_connect());
			expect(onbusy).not.toHaveBeenCalled();
			cleanup();
		}
	});
});
