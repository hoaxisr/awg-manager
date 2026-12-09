import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { api } from '$lib/api/client';
import { singboxStatus } from '$lib/stores/singbox';
import type { SingboxStatus } from '$lib/types';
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

	async function withCapabilities(capabilities: string[]): Promise<void> {
		vi.spyOn(api, 'singboxGetStatus').mockResolvedValue({ installed: true, capabilities } as unknown as SingboxStatus);
		vi.spyOn(api, 'singboxRouterListBindableInterfaces').mockResolvedValue([]);
		vi.spyOn(api, 'singboxRouterDesync2Profiles').mockResolvedValue([{ name: 'split', title: 'split' }]);
		await singboxStatus.refetch();
	}

	// Гейт desync2 (решение 10): ядро без возможности тип не создаёт.
	it('desync2: тип недоступен на ядре без возможности', async () => {
		await withCapabilities(['bandwidth-test-v1']);
		render(CompositeOutboundEditModal, {
			props: { outbounds: [], outboundOptions: [], onClose: vi.fn(), onSave: vi.fn() },
		});
		expect((screen.getByRole('button', { name: 'Desync2' }) as HTMLButtonElement).disabled).toBe(true);
	});

	// profiles и socket форма не правит, но сохранение их не теряет (решение 11).
	it('desync2: сохранение переносит profiles и socket', async () => {
		await withCapabilities(['desync2']);
		const onSave = vi.fn();
		const outbound = {
			type: 'desync2' as const, tag: 'dpi2', preset: 'split',
			profiles: [{ network: 'tcp', stages: [] }], socket: { wsize: 1 },
		};
		render(CompositeOutboundEditModal, {
			props: { outbound, outbounds: [outbound], outboundOptions: [], onClose: vi.fn(), onSave },
		});
		expect((screen.getByRole('button', { name: 'Desync2' }) as HTMLButtonElement).disabled).toBe(false);
		expect(screen.queryByText(/не поддерживает desync2/)).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Сохранить' }));
		expect(onSave).toHaveBeenCalledWith(outbound);
	});
});
