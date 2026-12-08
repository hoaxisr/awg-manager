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

const existing: AWGTagInfo = { tag: 'nl', label: 'Office', kind: 'managed', iface: 'nwg0', dnsViaInterface: true };
const other: AWGTagInfo = { tag: 'nat', label: 'Native', kind: 'system', iface: 'nwg5' };

function renderModal(outbound?: AWGTagInfo, outbounds: AWGTagInfo[] = [existing]) {
	vi.spyOn(api, 'getAWGOutboundInterfaces').mockResolvedValue([
		{ name: 'nwg0', label: 'Office', kind: 'managed', up: true },
		{ name: 'nwg5', label: 'Native', kind: 'system', up: false },
		{ name: 'nwg6', label: 'Free', kind: 'system', up: true },
	]);
	const onSave = vi.fn().mockResolvedValue(undefined);
	render(AwgOutboundEditModal, { props: { outbound, outbounds, onClose: vi.fn(), onSave } });
	return onSave;
}

async function openIfaces(): Promise<void> {
	const trigger = await screen.findByRole('button', { name: /выбрать интерфейс|Office/ });
	await fireEvent.click(trigger);
}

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

	it('создание: интерфейс, занятый другим выходом, недоступен (один выход на интерфейс)', async () => {
		renderModal(undefined, [existing, other]);
		await openIfaces();
		const opts = await screen.findAllByRole<HTMLButtonElement>('option');
		const byText = (s: string) => opts.find((o) => o.textContent?.includes(s));
		expect(byText('Office')?.disabled).toBe(true);
		expect(byText('Office')?.textContent).toContain('nl');
		expect(byText('Native')?.disabled).toBe(true);
		expect(byText('Free')?.disabled).toBe(false);
	});

	it('правка: свой интерфейс доступен, чужой — нет', async () => {
		renderModal(existing, [existing, other]);
		await openIfaces();
		const opts = await screen.findAllByRole<HTMLButtonElement>('option');
		expect(opts.find((o) => o.textContent?.includes('Office'))?.disabled).toBe(false);
		expect(opts.find((o) => o.textContent?.includes('Native'))?.disabled).toBe(true);
	});

	it('сбой загрузки интерфейсов показывается, а не пустой список', async () => {
		vi.spyOn(api, 'getAWGOutboundInterfaces').mockRejectedValue(new Error('ndms down'));
		render(AwgOutboundEditModal, { props: { outbounds: [], onClose: vi.fn(), onSave: vi.fn() } });
		expect(await screen.findByText(/ndms down/)).toBeTruthy();
	});

	it('создание без интерфейса не сохраняется', async () => {
		const onSave = renderModal();
		await fireEvent.input(screen.getByLabelText('Тег'), { target: { value: 'nl' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Сохранить' }));
		expect(onSave).not.toHaveBeenCalled();
		expect(await screen.findByText('Выберите интерфейс туннеля')).toBeTruthy();
	});
});
