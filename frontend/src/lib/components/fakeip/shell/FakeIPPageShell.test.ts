import { describe, it, expect, vi, afterEach } from 'vitest';
import { render } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import FakeIPPageShell from './FakeIPPageShell.svelte';
import { fakeipConfig } from '$lib/stores/fakeipConfig';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';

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

afterEach(() => vi.restoreAllMocks());

function renderShell() {
	const loadAll = vi.spyOn(fakeipConfig, 'loadAll').mockResolvedValue();
	const { unmount } = render(FakeIPPageShell, {
		props: {
			title: 'Outbounds',
			chips: [],
			activeChip: 'outbounds',
			onChipChange: vi.fn(),
			engineState: 'live',
			onRestart: vi.fn(),
			children: createRawSnippet(() => ({ render: () => '<div></div>' })),
		},
	});
	return { loadAll, unmount };
}

describe('FakeIPPageShell', () => {
	it('сам загружает конфиг FakeIP: прямой заход на чип не видит пустой стор', () => {
		const { loadAll } = renderShell();
		expect(loadAll).toHaveBeenCalledOnce();
	});

	// F1053: правка FakeIP из другой вкладки или через MCP.
	it('перечитывает конфиг по подсказке singbox.fakeip, а после ухода — нет', async () => {
		const { loadAll, unmount } = renderShell();
		invalidateResource('singbox.fakeip', 'rules');
		await vi.waitFor(() => expect(loadAll).toHaveBeenCalledTimes(2));

		unmount();
		invalidateResource('singbox.fakeip', 'rules');
		await new Promise((r) => setTimeout(r, LISTENER_COALESCE_MS * 2));
		expect(loadAll).toHaveBeenCalledTimes(2);
	});
});
