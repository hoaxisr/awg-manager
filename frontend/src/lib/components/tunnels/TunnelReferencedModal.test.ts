import { describe, it, expect, vi } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import type { TunnelReferencedError } from '$lib/types';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));

import TunnelReferencedModal from './TunnelReferencedModal.svelte';

// Правило TProxy и ссылка из FakeIP-слота — обе плоскости в одной модалке.
const details = {
	routerRules: [1],
	routerOther: ['[fakeip] route.rules[0]'],
} as unknown as TunnelReferencedError;

describe('TunnelReferencedModal', () => {
	it('ссылка на каждую плоскость', () => {
		render(TunnelReferencedModal, { props: { open: true, details, onclose: () => {} } });
		const hrefs = screen.queryAllByRole('link').map((a) => a.getAttribute('href'));
		expect(hrefs).toEqual(['/routing?tab=singbox', '/routing?tab=fakeip']);
	});
});
