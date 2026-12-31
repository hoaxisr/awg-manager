import '@testing-library/jest-dom/vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { awgTags } from '$lib/stores/awgTags';
import { singboxTunnels } from '$lib/stores/singbox';
import type { SingboxTunnel } from '$lib/types';
import EgressFields from './EgressFields.svelte';

beforeEach(() => {
	vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} });
	vi.spyOn(api, 'singboxRouterListBindableInterfaces').mockResolvedValue([
		{ name: 'eth3', id: 'ISP', label: 'Провайдер', up: true, priority: 1 },
	]);
	awgTags.applyMutationResponse([{ tag: 'awg-nl', label: 'Нидерланды', kind: 'managed', iface: 'opkgtun0' }]);
	singboxTunnels.applyMutationResponse([{ tag: 'self' }, { tag: 'other' }] as SingboxTunnel[]);
});
afterEach(() => {
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

const via = () => screen.getByRole('button', { name: new RegExp(m.singbox_via_label()) });
// У пикера привязки подписи нет (она в заголовке блока), поэтому он — первая кнопка.
const bind = () => screen.getAllByRole('button')[0];
const option = (name: RegExp | string) => screen.getByRole('option', { name });

it('выбор выхода очищает привязку', async () => {
	const onchange = vi.fn();
	render(EgressFields, { bindInterface: 'eth3', detour: '', onchange });
	await fireEvent.click(via());
	await fireEvent.click(option(/Нидерланды/));
	expect(onchange).toHaveBeenCalledWith('', 'awg-nl');
});

it('выбор привязки очищает выход', async () => {
	const onchange = vi.fn();
	render(EgressFields, { bindInterface: '', detour: 'awg-nl', onchange });
	await vi.waitFor(() => expect(api.singboxRouterListBindableInterfaces).toHaveBeenCalled());
	await fireEvent.click(bind());
	await fireEvent.click(await screen.findByRole('option', { name: /Провайдер/ }));
	expect(onchange).toHaveBeenCalledWith('eth3', '');
});

it('«Напрямую» снимает выход и не трогает привязку', async () => {
	const onchange = vi.fn();
	render(EgressFields, { bindInterface: 'eth3', detour: 'awg-nl', onchange });
	await fireEvent.click(via());
	expect(screen.getAllByRole('option')[0]).toHaveTextContent(m.singbox_via_direct());
	await fireEvent.click(screen.getAllByRole('option')[0]);
	expect(onchange).toHaveBeenCalledWith('eth3', '');
});

it('тег, вписанный руками, показан и выбран', async () => {
	render(EgressFields, { bindInterface: '', detour: 'мой-тег', onchange: vi.fn() });
	const manual = m.singbox_via_manual({ tag: 'мой-тег' });
	expect(via()).toHaveTextContent(manual);
	await fireEvent.click(via());
	expect(option(manual)).toHaveAttribute('aria-selected', 'true');
});

it('себя в списке нет', async () => {
	render(EgressFields, { bindInterface: '', detour: '', selfTag: 'self', onchange: vi.fn() });
	await fireEvent.click(via());
	expect(screen.getAllByRole('option').map((o) => o.textContent?.trim())).toEqual([
		m.singbox_via_direct(),
		'Нидерланды (opkgtun0)',
		'other',
	]);
});

it('пропавший интерфейс привязки назван и помечен недоступным', async () => {
	render(EgressFields, { bindInterface: 'opkgtun9', detour: '', onchange: vi.fn() });
	const label = m.singbox_bind_unavailable({ name: 'opkgtun9' });
	await vi.waitFor(() => expect(bind()).toHaveTextContent(label));
	expect(screen.getByText(m.singbox_bind_unavailable_hint())).toBeTruthy();
});

it('пока список грузится, про недоступность не говорим', () => {
	vi.spyOn(api, 'singboxRouterListBindableInterfaces').mockReturnValue(new Promise(() => {}));
	render(EgressFields, { bindInterface: 'eth3', detour: '', onchange: vi.fn() });
	expect(screen.queryByText(m.singbox_bind_unavailable_hint())).toBeNull();
});

it('интерфейс из списка показан как обычно', async () => {
	render(EgressFields, { bindInterface: 'eth3', detour: '', onchange: vi.fn() });
	await vi.waitFor(() => expect(bind()).toHaveTextContent('Провайдер'));
	expect(screen.queryByText(m.singbox_bind_unavailable_hint())).toBeNull();
});
