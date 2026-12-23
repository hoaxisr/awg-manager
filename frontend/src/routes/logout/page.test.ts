import { expect, it, vi } from 'vitest';
import { render } from '@testing-library/svelte';
import { tick } from 'svelte';

const h = vi.hoisted(() => {
	vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
	return { goto: vi.fn(), done: () => {} };
});
vi.mock('$app/navigation', () => ({ goto: h.goto, afterNavigate: () => {} }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/logout') }) };
});
vi.mock('$lib/stores/auth', async (orig) => {
	const real = await orig<typeof import('$lib/stores/auth')>();
	return { ...real, auth: { ...real.auth, logout: () => new Promise<void>((resolve) => (h.done = resolve)) } };
});

import Page from './+page.svelte';

it('logout_then_leaves_address: адрес выхода в истории не остаётся', async () => {
	render(Page);
	await tick();
	expect(h.goto).not.toHaveBeenCalled();
	h.done();
	await vi.waitFor(() => expect(h.goto).toHaveBeenCalledExactlyOnceWith('/', { replaceState: true }));
});
