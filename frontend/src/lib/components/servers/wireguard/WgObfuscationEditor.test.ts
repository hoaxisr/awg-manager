// Окно «Обфускация» нашего сервера WireGuard — бывшая страница /servers/managed-asc:
// параметры ASC, генерация (у 3.x — S ≥ 12 и H 1..4), отключение, проверка перед
// записью и прежний запрос setManagedServerASC.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { ASCParams } from '$lib/types';

const api = vi.hoisted(() => ({
	getManagedServerASC: vi.fn(),
	setManagedServerASC: vi.fn(),
	getSystemInfo: vi.fn(),
	generateSignature: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));
const notifications = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn(), warning: vi.fn() }));
vi.mock('$lib/stores/notifications', () => ({ notifications }));
const servers = vi.hoisted(() => ({ applyMutationResponse: vi.fn(), invalidate: vi.fn() }));
vi.mock('$lib/stores/servers', () => ({ servers }));

import WgObfuscationEditor from './WgObfuscationEditor.svelte';

const fresh = { servers: [], managed: [], managedStats: {} };
const basic = (): ASCParams => ({ jc: 4, jmin: 40, jmax: 70, s1: 15, s2: 20, h1: '100', h2: '200', h3: '300', h4: '400' });
const awg31 = () =>
	({
		...basic(),
		s3: 14,
		s4: 13,
		i1: '',
		i2: '',
		i3: '',
		i4: '',
		i5: '',
		h1: '1',
		h2: '2',
		h3: '3',
		h4: '4',
		'header-protection-key': 'HPK=',
		'random-trailers': 1,
	}) as unknown as ASCParams;

function mount(peerCount = 0) {
	const onclose = vi.fn();
	const onsaved = vi.fn();
	render(WgObfuscationEditor, { props: { serverId: 'Wireguard5', name: 'Дом', peerCount, onclose, onsaved } });
	return { onclose, onsaved };
}

const jc = () => document.getElementById('managed-jc') as HTMLInputElement;
const saveBtn = () => screen.getByRole<HTMLButtonElement>('button', { name: m.common_save() });

beforeEach(() => {
	vi.clearAllMocks();
	api.getManagedServerASC.mockResolvedValue(basic());
	api.getSystemInfo.mockResolvedValue({ supportsExtendedASC: false, supportsHRanges: false });
});
afterEach(() => cleanup());

describe('WgObfuscationEditor', () => {
	it('читает параметры сервера и показывает их', async () => {
		mount();
		expect(screen.getByText(m.servers_wg_obf_editor_title({ name: 'Дом' }))).toBeTruthy();
		await waitFor(() => expect(jc().value).toBe('4'));
		expect(api.getManagedServerASC).toHaveBeenCalledWith('Wireguard5');
	});

	it('«Сохранить» — setManagedServerASC с правкой, снимок в стор, окно закрывается', async () => {
		api.setManagedServerASC.mockResolvedValue(fresh);
		const { onclose, onsaved } = mount();
		await waitFor(() => expect(jc().value).toBe('4'));
		await fireEvent.input(jc(), { target: { value: '6' } });
		await fireEvent.click(saveBtn());
		await waitFor(() =>
			expect(api.setManagedServerASC).toHaveBeenCalledWith('Wireguard5', expect.objectContaining({ jc: 6, jmin: 40 })),
		);
		expect(servers.applyMutationResponse).toHaveBeenCalledWith(fresh);
		await waitFor(() => expect(onclose).toHaveBeenCalled());
		expect(onsaved).toHaveBeenCalled();
	});

	it('есть клиенты — предупреждение о новых конфигурациях', async () => {
		api.setManagedServerASC.mockResolvedValue(fresh);
		mount(3);
		await waitFor(() => expect(jc().value).toBe('4'));
		await fireEvent.click(saveBtn());
		await waitFor(() =>
			expect(notifications.warning).toHaveBeenCalledWith(m.servers_asc_clients_reconfigure({ count: 3 }), 12000),
		);
	});

	it('невалидные параметры — без запроса, сообщение в окне', async () => {
		const { onclose } = mount();
		await waitFor(() => expect(jc().value).toBe('4'));
		await fireEvent.input(jc(), { target: { value: '0' } });
		await fireEvent.click(saveBtn());
		expect(await screen.findByRole('alert')).toBeTruthy();
		expect(api.setManagedServerASC).not.toHaveBeenCalled();
		expect(onclose).not.toHaveBeenCalled();
	});

	it('ошибка записи — окно открыто, сообщение в окне', async () => {
		api.setManagedServerASC.mockRejectedValue(new Error('ndms busy'));
		const { onclose } = mount();
		await waitFor(() => expect(jc().value).toBe('4'));
		await fireEvent.click(saveBtn());
		expect((await screen.findByRole('alert')).textContent).toContain('ndms busy');
		expect(onclose).not.toHaveBeenCalled();
	});

	it('правка параметров снимает сообщение об ошибке', async () => {
		mount();
		await waitFor(() => expect(jc().value).toBe('4'));
		await fireEvent.input(jc(), { target: { value: '0' } });
		await fireEvent.click(saveBtn());
		expect(await screen.findByRole('alert')).toBeTruthy();
		await fireEvent.input(jc(), { target: { value: '5' } });
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('чтение не удалось — сообщение, «Сохранить» недоступна', async () => {
		api.getManagedServerASC.mockRejectedValue(new Error('read failed'));
		mount();
		expect(await screen.findByText('read failed')).toBeTruthy();
		expect(saveBtn().disabled).toBe(true);
	});

	it('«Убрать ASC» обнуляет параметры', async () => {
		mount();
		await waitFor(() => expect(jc().value).toBe('4'));
		await fireEvent.click(screen.getByRole('button', { name: m.servers_asc_clear() }));
		expect(jc().value).toBe('0');
	});

	it('сервер 3.1: параметры 3.x только для чтения, генерация держит S ≥ 12 и H 1..4', async () => {
		api.getManagedServerASC.mockResolvedValue(awg31());
		api.getSystemInfo.mockResolvedValue({ supportsExtendedASC: true, supportsHRanges: true });
		api.setManagedServerASC.mockResolvedValue(fresh);
		mount();
		expect(await screen.findByText(m.servers_asc_awg31_readonly())).toBeTruthy();
		expect(screen.getByText('HeaderProtectionKey')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_asc_generate_params() }));
		await fireEvent.click(saveBtn());
		await waitFor(() => expect(api.setManagedServerASC).toHaveBeenCalled());
		const sent = api.setManagedServerASC.mock.calls[0][1] as Record<string, unknown>;
		expect(Number(sent.s3)).toBeGreaterThanOrEqual(12);
		expect(Number(sent.s4)).toBeGreaterThanOrEqual(12);
		expect([sent.h1, sent.h2, sent.h3, sent.h4]).toEqual(['1', '2', '3', '4']);
		expect(sent['header-protection-key']).toBe('HPK=');
	});

	it('правка и закрытие — вопрос «Отменить изменения?»', async () => {
		const { onclose } = mount();
		await waitFor(() => expect(jc().value).toBe('4'));
		await fireEvent.input(jc(), { target: { value: '6' } });
		await fireEvent.click(screen.getByRole('button', { name: m.common_cancel() }));
		expect(await screen.findByText(m.editor_discard_title())).toBeTruthy();
		expect(onclose).not.toHaveBeenCalled();
	});
});
