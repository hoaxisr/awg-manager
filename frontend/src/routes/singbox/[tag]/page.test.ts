import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { api } from '$lib/api/client';
import { m } from '$lib/i18n';
import { outboundReferenced } from '$lib/stores/outboundReferenced';
import Page from './+page.svelte';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ params: { tag: 'nl' } }) };
});

beforeEach(() => {
	vi.spyOn(api, 'singboxGetTunnel').mockResolvedValue({
		tag: 'nl',
		outbound: { type: 'socks', tag: 'nl', server: 'a.example', server_port: 1, detour: 'мой-тег' },
	} as never);
	vi.spyOn(api, 'singboxRouterListBindableInterfaces').mockResolvedValue([]);
});
afterEach(() => {
	outboundReferenced.close();
	vi.restoreAllMocks();
});

const save = async () => {
	await fireEvent.click(screen.getAllByRole('button', { name: m.common_save() })[0]);
};
const field = async (label: string) => (await screen.findByLabelText(label)) as HTMLInputElement;

it('пересохранение не теряет выход, которого в форме не трогали', async () => {
	const update = vi.spyOn(api, 'singboxUpdateTunnel').mockResolvedValue([]);
	render(Page);
	await fireEvent.input(await field(m.tunnels_card_server()), { target: { value: 'b.example' } });
	await save();
	expect(update).toHaveBeenCalledWith('nl', expect.objectContaining({ server: 'b.example', detour: 'мой-тег' }));
});

it('отказ сервера по выходу показан человеческим текстом', async () => {
	vi.spyOn(api, 'singboxUpdateTunnel').mockRejectedValue(
		Object.assign(new Error('detour cycle'), { body: { code: 'DETOUR_CYCLE' } }),
	);
	render(Page);
	await fireEvent.input(await field(m.tunnels_card_server()), { target: { value: 'b.example' } });
	await save();
	expect(await screen.findByText(m.singbox_detour_cycle())).toBeTruthy();
});

it('переименование выхода, через который ходят, открывает окно «используется»', async () => {
	const details = { tunnelId: 'nl', deviceProxy: false, routerRules: null, routerOther: null };
	vi.spyOn(api, 'singboxRenameTunnel').mockRejectedValue(
		Object.assign(new Error('tunnel_referenced'), { details }),
	);
	render(Page);
	await fireEvent.input(await field(m.singbox_edit_label_tag()), { target: { value: 'nl2' } });
	await save();
	await vi.waitFor(() => expect(get(outboundReferenced)?.details).toEqual(details));
});
