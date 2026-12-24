import { describe, it, expect, vi, afterEach } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import FakeIPPageShell from './FakeIPPageShell.svelte';
import { fakeipConfig } from '$lib/stores/fakeipConfig';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import { m } from '$lib/i18n';

vi.mock('$lib/api/client', () => ({ api: {} }));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/routing') }) };
});

vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
);

afterEach(() => {
	cleanup();
	vi.restoreAllMocks();
});

function show(activeChip: string) {
	return render(FakeIPPageShell, {
		props: {
			title: 'Outbounds',
			chips: [],
			activeChip,
			onChipChange: vi.fn(),
			engineState: 'live',
			onRestart: vi.fn(),
			children: createRawSnippet(() => ({ render: () => '<div data-testid="body"></div>' })),
		},
	});
}

describe('FakeIPPageShell', () => {
	it('сам загружает конфиг FakeIP: прямой заход на чип не видит пустой стор', () => {
		const loadAll = vi.spyOn(fakeipConfig, 'loadAll').mockResolvedValue();
		show('outbounds');
		expect(loadAll).toHaveBeenCalledOnce();
	});

	// F1053: правка FakeIP из другой вкладки или через MCP.
	it('перечитывает конфиг по подсказке singbox.fakeip, а после ухода — нет', async () => {
		const loadAll = vi.spyOn(fakeipConfig, 'loadAll').mockResolvedValue();
		const { unmount } = show('outbounds');
		invalidateResource('singbox.fakeip', 'rules');
		await vi.waitFor(() => expect(loadAll).toHaveBeenCalledTimes(2));

		unmount();
		invalidateResource('singbox.fakeip', 'rules');
		await new Promise((r) => setTimeout(r, LISTENER_COALESCE_MS * 2));
		expect(loadAll).toHaveBeenCalledTimes(2);
	});

	// Методов в моке API нет — чтение списков отказывает само.
	it('списки не прочитались: видны и причина, и раздел', async () => {
		show('dns');
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain(m.singbox_router_load_failed());
		expect(screen.getByTestId('body')).toBeTruthy();
	});
});
