import { expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import type { AccessPolicy } from '$lib/types';

const h = vi.hoisted(() => {
	// Сторы темы при импорте обращаются к matchMedia — в jsdom его нет.
	Object.defineProperty(window, 'matchMedia', {
		configurable: true,
		value: () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }),
	});
	return { api: { setAccessPolicyStandalone: vi.fn() } };
});
vi.mock('$lib/api/client', () => ({ api: h.api }));

import PolicyEditView from './PolicyEditView.svelte';

it('Standalone: пока роутер не ответил, видно ожидание и второй щелчок не уходит', async () => {
	let answer = () => {};
	h.api.setAccessPolicyStandalone.mockImplementation(() => new Promise<void>((resolve) => (answer = resolve)));
	const policy = { name: 'Policy0', description: 'home', standalone: false, interfaces: [], deviceCount: 0, isStandard: true } as AccessPolicy;
	const onupdate = vi.fn(async () => {});
	const { container } = render(PolicyEditView, {
		props: { policy, devices: [], globalInterfaces: [], onback: () => {}, onupdate, ondeviceassigned: () => {}, ondeviceunassigned: () => {} },
	});
	const toggle = screen.getByLabelText<HTMLInputElement>('Standalone');
	await fireEvent.click(toggle);
	expect(container.querySelector('.toggle-container.loading')).not.toBeNull();
	await fireEvent.click(toggle);
	expect(h.api.setAccessPolicyStandalone).toHaveBeenCalledExactlyOnceWith('Policy0', true);

	answer();
	await waitFor(() => expect(container.querySelector('.toggle-container.loading')).toBeNull());
	expect(onupdate).toHaveBeenCalledOnce();
});
