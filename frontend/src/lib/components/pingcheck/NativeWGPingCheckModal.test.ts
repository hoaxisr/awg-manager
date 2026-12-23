import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';

vi.mock('$lib/api/client', () => ({ api: {} }));

import NativeWGPingCheckModal from './NativeWGPingCheckModal.svelte';

afterEach(() => cleanup());

describe('NativeWGPingCheckModal', () => {
	it('у переключателя перезапуска есть имя', () => {
		render(NativeWGPingCheckModal, {
			props: { open: true, tunnelId: 't1', tunnelName: 'NL', status: null, onclose: () => {}, onSaved: () => {}, onRemoved: () => {} },
		});
		expect(screen.getByRole('checkbox', { name: 'Перезапуск при dead' })).toBeTruthy();
	});
});
