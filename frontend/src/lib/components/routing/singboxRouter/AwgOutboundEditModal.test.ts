import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { api } from '$lib/api/client';
import AwgOutboundEditModal from './AwgOutboundEditModal.svelte';
import type { AWGTagInfo } from '$lib/types';

class ResizeObserverStub {
	observe(): void {}
	disconnect(): void {}
}
vi.stubGlobal('ResizeObserver', ResizeObserverStub);

function renderModal(outbound?: AWGTagInfo) {
	vi.spyOn(api, 'getAWGOutboundInterfaces').mockResolvedValue([
		{ name: 'nwg0', label: 'Office', kind: 'managed', up: true },
		{ name: 'nwg5', label: 'Native', kind: 'system', up: false },
	]);
	const onSave = vi.fn().mockResolvedValue(undefined);
	render(AwgOutboundEditModal, { props: { outbound, onClose: vi.fn(), onSave } });
	return onSave;
}

const existing: AWGTagInfo = { tag: 'nl', label: 'Office', kind: 'managed', iface: 'nwg0', dnsViaInterface: true };

describe('AwgOutboundEditModal', () => {
	it('правка: флажок DNS берётся из outbound и уходит в запрос', async () => {
		const onSave = renderModal(existing);
		const box = screen.getByRole<HTMLInputElement>('checkbox', { name: /DNS через этот интерфейс/ });
		expect(box.checked).toBe(true);
		await fireEvent.click(screen.getByRole('button', { name: 'Сохранить' }));
		expect(onSave).toHaveBeenCalledWith({ tag: 'nl', bind_interface: 'nwg0', dns_via_interface: true });
	});

	it('правка: снятие флажка и переименование', async () => {
		const onSave = renderModal(existing);
		await fireEvent.click(screen.getByRole('checkbox', { name: /DNS через этот интерфейс/ }));
		await fireEvent.input(screen.getByLabelText('Тег'), { target: { value: 'nl2' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Сохранить' }));
		expect(onSave).toHaveBeenCalledWith({ tag: 'nl2', bind_interface: 'nwg0', dns_via_interface: false });
	});

	it('создание без интерфейса не сохраняется', async () => {
		const onSave = renderModal();
		await fireEvent.input(screen.getByLabelText('Тег'), { target: { value: 'nl' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Сохранить' }));
		expect(onSave).not.toHaveBeenCalled();
		expect(await screen.findByText('Выберите интерфейс туннеля')).toBeTruthy();
	});
});
