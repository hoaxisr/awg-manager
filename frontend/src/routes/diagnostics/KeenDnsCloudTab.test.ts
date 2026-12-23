import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import '@testing-library/jest-dom/vitest';

const h = vi.hoisted(() => ({ load: vi.fn(), save: vi.fn(), error: vi.fn() }));
vi.mock('$lib/api/client', () => ({ api: { keenDnsCloud: h.load, keenDnsCloudSave: h.save } }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { error: h.error, info: vi.fn(), warning: vi.fn() } }));
vi.mock('$lib/stores/storeRegistry', () => ({ onResourceInvalidated: () => () => {} }));

import KeenDnsCloudTab from './KeenDnsCloudTab.svelte';

const saved = {
	enabled: true,
	interface: 'nwg0',
	status: { enabled: true, active: true, addresses: 1 },
	candidates: [
		{ iface: 'nwg0', label: 'WARP HEL', up: true },
		{ iface: 'nwg1', label: 'NL', up: true },
	],
};
const picker = () => document.querySelector<HTMLButtonElement>('[aria-haspopup="listbox"]')!;

beforeEach(async () => {
	vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
	h.load.mockResolvedValueOnce(saved);
	// Сохранить не вышло, и перечитать настройки тоже: опереться можно только на то, что уже на экране.
	h.load.mockRejectedValue(new Error('нет ответа'));
	h.save.mockRejectedValue(new Error('занято'));
	render(KeenDnsCloudTab);
	await waitFor(() => expect(picker()).toHaveTextContent('WARP HEL'));
});
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
	vi.unstubAllGlobals();
});

async function settled() {
	await waitFor(() => expect(h.error).toHaveBeenCalledTimes(2));
	await waitFor(() => expect(picker().disabled).toBe(false));
}

it('отказ при смене туннеля — в списке прежний', async () => {
	await fireEvent.click(picker());
	await fireEvent.click(screen.getByRole('option', { name: /NL/ }));
	expect(h.save).toHaveBeenCalledWith(true, 'nwg1');
	await settled();
	expect(picker()).toHaveTextContent('WARP HEL');
});

it('отказ при выключении — переключатель остаётся включённым', async () => {
	const toggle = screen.getByRole<HTMLInputElement>('checkbox');
	await fireEvent.click(toggle);
	expect(h.save).toHaveBeenCalledWith(false, 'nwg0');
	await settled();
	expect(toggle.checked).toBe(true);
});
