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
vi.mock('$lib/utils/xterm-theme', () => ({ buildXtermTheme: () => ({}) }));

import TerminalView from './TerminalView.svelte';

class FakeSocket {
	static OPEN = 1;
	static all: FakeSocket[] = [];
	readyState = 1;
	binaryType = '';
	onopen: ((ev: Event) => void) | null = null;
	onclose: ((ev: CloseEvent) => void) | null = null;
	onerror: ((ev: Event) => void) | null = null;
	onmessage: ((ev: MessageEvent) => void) | null = null;
	constructor() {
		FakeSocket.all.push(this);
		queueMicrotask(() => this.onopen?.(new Event('open')));
	}
	send() {}
	close() {}
	/** Сервер закрыл соединение с кодом code. */
	drop(code: number) {
		this.readyState = 3;
		this.onclose?.({ code } as CloseEvent);
	}
}

// F1042: `exit` — конец сеанса, а не обрыв.
describe('TerminalView: конец сеанса и обрыв', () => {
	const onreconnect = vi.fn(async () => {});

	beforeEach(() => {
		FakeSocket.all = [];
		onreconnect.mockClear();
		vi.stubGlobal('WebSocket', FakeSocket);
		vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
	});
	afterEach(() => {
		cleanup();
		vi.unstubAllGlobals();
	});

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
