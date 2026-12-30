import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import DisableAsk from './DisableAsk.svelte';

const getRouterDns = vi.hoisted(() => vi.fn());
vi.mock('./api', () => ({ getRouterDns }));

const DNS = '172.18.0.2';

async function press() {
	const ondisable = vi.fn();
	const { component } = render(DisableAsk, { props: { dns: DNS, ondisable } });
	await component.ask();
	return ondisable;
}

const window = () => screen.queryByText(m.m_shoes_off_text({ dns: DNS }));

describe('выключение маршрутизации', () => {
	beforeEach(() => {
		getRouterDns.mockReset();
	});

	// Мутации: окно всегда; выключить, не дожидаясь ответа.
	it('DNS в роутере не прописан — выключается без вопроса', async () => {
		getRouterDns.mockResolvedValue({ listed: false });
		const ondisable = await press();
		expect(ondisable).toHaveBeenCalledTimes(1);
		expect(window()).toBeNull();
	});

	// Мутации: выключать до ответа окна; подтверждение без `ondisable`.
	it('прописан — сначала окно, выключает только подтверждение', async () => {
		getRouterDns.mockResolvedValue({ listed: true });
		const ondisable = await press();
		expect(window()).toBeTruthy();
		expect(ondisable).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: m.m_shoes_off_confirm() }));
		expect(ondisable).toHaveBeenCalledTimes(1);
	});

	// Мутация: отказ чтения читается как «не прописан».
	it('не прочиталось — окно; отмена ничего не выключает', async () => {
		getRouterDns.mockRejectedValue(new Error('нет ответа'));
		const ondisable = await press();
		expect(window()).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		expect(ondisable).not.toHaveBeenCalled();
	});
});
