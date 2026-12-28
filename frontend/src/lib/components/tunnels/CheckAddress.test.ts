// Общий адрес проверки: черновик, отказ, возврат к исходному.
import { beforeEach, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';

const h = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn() }));
vi.mock('$lib/api/coreSettings', () => ({ getSettings: h.get, putChecks: h.put }));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn() }));

import CheckAddress from './CheckAddress.svelte';

const FIRST = 'http://cp.cloudflare.com/generate_204';
const field = () => screen.findByLabelText<HTMLInputElement>('Адрес проверки');
const type = async (value: string) => fireEvent.input(await field(), { target: { value } });
const save = () => screen.queryByRole<HTMLButtonElement>('button', { name: 'Сохранить' });

beforeEach(() => {
	vi.resetAllMocks();
	h.get.mockResolvedValue({ auth: {}, checks: { url: FIRST } });
	render(CheckAddress);
});

it('записан принятый ядром адрес, а не набранный', async () => {
	expect((await field()).value).toBe(FIRST);
	expect(save()).toBeNull();
	h.put.mockResolvedValue({ url: 'http://a.example/' });
	await type('a.example/');
	await fireEvent.click(save()!);
	expect(h.put).toHaveBeenCalledWith({ url: 'a.example/' });
	await waitFor(() => expect(save()).toBeNull());
	expect((await field()).value).toBe('http://a.example/');
});

it('https не отправляется; отмена возвращает прежний', async () => {
	await type('https://a.example/');
	expect(save()!.disabled).toBe(true);
	await fireEvent.submit((await field()).form!);
	expect(h.put).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Отмена' }));
	expect((await field()).value).toBe(FIRST);
});

it('отказ — текстом, набранное остаётся', async () => {
	h.put.mockRejectedValue(new Error('адрес не годится'));
	await type('http://a_b/');
	await fireEvent.click(save()!);
	await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('адрес не годится'));
	expect((await field()).value).toBe('http://a_b/');
});
