import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { api } from '$lib/api/client';
import CompositeOutboundEditModal from './CompositeOutboundEditModal.svelte';

class ResizeObserverStub {
	observe(): void {}
	disconnect(): void {}
}
vi.stubGlobal('ResizeObserver', ResizeObserverStub);

describe('CompositeOutboundEditModal', () => {
	it('отказ BIND_AWG_IFACE: подсказка про «Выходы через AWG» из каталога строк', async () => {
		vi.spyOn(api, 'singboxRouterListBindableInterfaces').mockResolvedValue([
			{ name: 'ppp0', id: 'PPPoE0', label: 'PPPoE', up: true, priority: 0 },
		]);
		const err = Object.assign(new Error('raw backend text'), { body: { code: 'BIND_AWG_IFACE' } });
		const onSave = vi.fn().mockRejectedValue(err);
		const outbound = { type: 'direct' as const, tag: 'via-tun', bind_interface: 'ppp0' };
		render(CompositeOutboundEditModal, {
			props: { outbound, outbounds: [outbound], outboundOptions: [], onClose: vi.fn(), onSave },
		});
		await fireEvent.click(screen.getByRole('button', { name: 'Сохранить' }));
		expect(await screen.findByText(/Выходах через AWG/)).toBeTruthy();
		expect(screen.queryByText('raw backend text')).toBeNull();
	});
});
