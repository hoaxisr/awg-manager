// Настоящие обработчик событий, стор и панель: «Сбросить» черновик меняет и DNS-правила.
import { expect, it, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/svelte';
import type { SSEEventHandlers } from '$lib/api/events';

const h = await vi.hoisted(async () => {
	const { readable } = await import('svelte/store');
	// В jsdom нет matchMedia, а тема читает его при запуске.
	Object.defineProperty(window, 'matchMedia', {
		configurable: true,
		value: () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }),
	});
	const fns: Record<string, ReturnType<typeof vi.fn>> = {};
	const sse: SSEEventHandlers = {};
	return {
		readable,
		api: new Proxy(fns, { get: (t, name: string) => (t[name] ??= vi.fn(async () => [])) }),
		sse,
	};
});
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$lib/api/events', () => ({
	connectSSE: (handlers: SSEEventHandlers) => {
		h.sse = handlers;
		return () => {};
	},
}));
vi.mock('$lib/stores/auth', () => ({
	auth: { ...h.readable({ authDisabled: false }), checkStatus: async () => {}, logout: async () => {} },
	isAuthenticated: h.readable(true),
	isLoading: h.readable(false),
}));
vi.mock('$app/stores', () => ({ page: h.readable({ url: new URL('http://router/routing') }) }));
vi.mock('$lib/components/layout/AppShell.svelte', () => ({ default: () => {} }));
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
vi.stubGlobal('fetch', vi.fn(async () => new Response('{}')));

import { createRawSnippet } from 'svelte';
import ExpertPanel from '$lib/components/sb-router/ExpertPanel.svelte';
import Layout from './+layout.svelte';

it('сервер сообщил о смене правил — DNS-правила на экране новые', async () => {
	let domain = 'draft.example';
	h.api.singboxRouterStatus = vi.fn(async () => null);
	h.api.singboxRouterGetSettings = vi.fn(async () => null);
	h.api.singboxRouterGetDNSGlobals = vi.fn(async () => ({ final: '', strategy: '' }));
	h.api.singboxRouterGetDNSChainPreset = vi.fn(async () => ({ mode: '' }));
	h.api.singboxRouterStagingStatus = vi.fn(async () => null);
	h.api.listSingboxInbounds = vi.fn(async () => ({ inbounds: [], warnings: [] }));
	h.api.singboxRouterListDNSRules = vi.fn(async () => [{ domain_suffix: [domain], action: 'route', server: 'dns-direct' }]);

	render(Layout, { props: { children: createRawSnippet(() => ({ render: () => '<div></div>' })) } });
	render(ExpertPanel);
	await waitFor(() => expect(screen.queryAllByText(/draft\.example/)).not.toHaveLength(0));

	domain = 'live.example';
	h.sse.onResourceInvalidated?.({ resource: 'singbox.router.rules', reason: 'discard' });
	await waitFor(() => expect(screen.queryAllByText(/live\.example/)).not.toHaveLength(0));
	expect(screen.queryAllByText(/draft\.example/)).toHaveLength(0);
});
