// Окна раздела WARP в тестах: настоящие стор, запросы и `WarpWindows`, подменён только `fetch`.
import { vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import type { FreevpnState, FreevpnTargets } from './api';
import { json, request } from './fetch.test-helper';
import { STATE_DONE, TARGETS, parseState, parseTargets } from './fixtures.test-helper';
import { row } from './rows.test-helper';
import type { WarpRow } from './rows';
import { createFreeVpnState } from './state.svelte';
import { WarpWindows as Windows, type WarpWindow } from './warpWindows.svelte';
import WarpWindows from './WarpWindows.svelte';

export interface Server {
	state: FreevpnState;
	targets: FreevpnTargets;
	sent: [string, unknown][];
	/** Ответ на путь вместо `{}`. */
	replies: Record<string, (body: ReturnType<typeof JSON.parse>) => unknown>;
	/** Путь, которому отказано. */
	refused: Record<string, { code: string; details?: unknown }>;
	posts: (path: string) => unknown[];
}

export function fakeServer(): Server {
	const server: Server = {
		state: parseState(STATE_DONE),
		targets: parseTargets(TARGETS),
		sent: [],
		replies: {},
		refused: {},
		posts: (path) => server.sent.filter(([p]) => p === path).map(([, b]) => b),
	};
	vi.stubGlobal('fetch', vi.fn(async (url: string, init: RequestInit = {}) => {
		const { path, body } = request(url, init, server.sent);
		const no = server.refused[path];
		if (no) return json({ ...no, message: 'дословный ответ' }, 409);
		if (server.replies[path]) return json(server.replies[path](body));
		if (path === '/state') return json(server.state);
		if (path === '/targets') return json(server.targets);
		if (path === '/api/tunnels') return json([]);
		if (path === '/api/pingcheck/log') return json({ entries: [], next: 0 });
		return json({});
	}));
	return server;
}

export const settle = () => new Promise((r) => setTimeout(r));
export const press = async (name: string | RegExp) => {
	await fireEvent.click(screen.getByRole('button', { name }));
	await settle();
};
export const dialogText = () => screen.getByRole('dialog').textContent!.replace(/\s+/g, ' ');

/** Открывает окно; `id` пустой — без подключения. */
export async function openWindow(name: WarpWindow, id = '', rows: WarpRow[] = [row()]) {
	const st = createFreeVpnState();
	await st.reload();
	await st.reloadTunnels();
	const windows = new Windows(st);
	const view = render(WarpWindows, { props: { st, windows, rows } });
	windows.show(name, id);
	await tick();
	await settle();
	return { st, windows, ...view };
}
