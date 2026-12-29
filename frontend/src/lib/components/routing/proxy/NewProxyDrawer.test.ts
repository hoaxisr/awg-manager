import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import NewProxyDrawer from './NewProxyDrawer.svelte';

function show(changes: Record<string, unknown> = {}) {
	const onsave = vi.fn();
	const onclose = vi.fn();
	render(NewProxyDrawer, { props: { onsave, onclose, ...changes } });
	return { onsave, onclose };
}
const add = () => screen.getByRole('button', { name: m.common_add() });
const type = (label: string, value: string) => fireEvent.input(screen.getByLabelText(label), { target: { value } });
afterEach(cleanup);

describe('окно «Новый прокси»', () => {
	// Мутации: пускать без названия или без адреса; отдавать не то, что введено.
	it('gives what was typed once both fields are filled', async () => {
		const { onsave } = show();
		expect(add()).toBeDisabled();
		await type(m.m_proxy_name(), 'Мой');
		expect(add()).toBeDisabled();
		await type(m.m_proxy_url(), 'https://s.example/t');
		await fireEvent.click(add());
		expect(onsave).toHaveBeenCalledExactlyOnceWith({ title: 'Мой', kind: 'subscription', value: 'https://s.example/t' });
	});

	// Мутации: сохранять при замечании; не сбрасывать введённое при смене вида.
	it('keeps the draft the page will not take, and drops it with the other kind', async () => {
		const { onsave } = show({ check: () => 'no' });
		await type(m.m_proxy_name(), 'a');
		await type(m.m_proxy_url(), 'x');
		expect(screen.queryByText('no')).toBeNull();
		await fireEvent.click(add());
		expect(screen.getByText('no')).toBeInTheDocument();
		expect(onsave).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: m.m_proxy_kind_links() }));
		expect(screen.getByLabelText(m.m_proxy_links())).toHaveValue('');
		expect(screen.queryByText('no')).toBeNull();
	});

	// Мутации: не показывать отказ; пускать вторую запись.
	it('shows the refusal and waits out the save', async () => {
		show({ refusal: { text: 'refused', details: 'why' } });
		expect(screen.getByRole('alert')).toHaveTextContent('refused');
		cleanup();
		show({ saving: true });
		await type(m.m_proxy_name(), 'a');
		await type(m.m_proxy_url(), 'x');
		expect(add()).toBeDisabled();
	});
});
