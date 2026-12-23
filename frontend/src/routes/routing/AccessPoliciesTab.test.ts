import { expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { AccessPolicy } from '$lib/types';

const h = vi.hoisted(() => {
	// Сторы темы при импорте обращаются к matchMedia — в jsdom его нет.
	Object.defineProperty(window, 'matchMedia', {
		configurable: true,
		value: () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }),
	});
	return { api: { setAccessPolicyStandalone: vi.fn(async () => {}), listAccessPolicies: vi.fn(), listPolicyDevices: vi.fn(async () => []), listPolicyInterfaces: vi.fn(async () => []) } };
});
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });

import { accessPoliciesStore } from '$lib/stores/routing';
import AccessPoliciesTab from './AccessPoliciesTab.svelte';

it('Standalone ждёт перечитанного списка, а не только ответа роутера', async () => {
	const policy = { name: 'Policy0', description: 'home', standalone: false, interfaces: [], deviceCount: 0, isStandard: true } as AccessPolicy;
	h.api.listAccessPolicies.mockResolvedValue([policy]);
	const { container } = render(AccessPoliciesTab, { props: { accessPolicies: [policy], policyDevices: [], policyInterfaces: [], openPolicy: 'Policy0' } });
	const toggle = await screen.findByLabelText<HTMLInputElement>('Standalone');
	const stop = accessPoliciesStore.subscribe(() => {});
	await waitFor(() => expect(accessPoliciesStore.peek().status).toBe('fresh'));

	let answer = (_rows: AccessPolicy[]) => {};
	h.api.listAccessPolicies.mockClear();
	h.api.listAccessPolicies.mockImplementation(() => new Promise<AccessPolicy[]>((resolve) => (answer = resolve)));
	await fireEvent.click(toggle);
	await waitFor(() => expect(h.api.listAccessPolicies).toHaveBeenCalled());
	await new Promise((r) => setTimeout(r));
	expect(container.querySelector('.toggle-container.loading')).not.toBeNull();

	answer([{ ...policy, standalone: true }]);
	await waitFor(() => expect(container.querySelector('.toggle-container.loading')).toBeNull());
	stop();
});
