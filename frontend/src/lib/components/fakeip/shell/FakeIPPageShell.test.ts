import { describe, it, expect, vi, afterEach } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { createRawSnippet } from 'svelte';
import FakeIPPageShell from './FakeIPPageShell.svelte';
import { fakeipConfig } from '$lib/stores/fakeipConfig';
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
	render(FakeIPPageShell, {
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

	// Методов в моке API нет — чтение списков отказывает само.
	it.each([
		{ chip: 'dns', locked: true },
		{ chip: 'overview', locked: false },
	])('списки не прочитались: причина видна, раздел $chip закрыт для правок — $locked', async ({ chip, locked }) => {
		show(chip);
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain(m.singbox_router_load_failed());
		expect(screen.getByTestId('body').closest('[inert]') !== null).toBe(locked);
	});
});
