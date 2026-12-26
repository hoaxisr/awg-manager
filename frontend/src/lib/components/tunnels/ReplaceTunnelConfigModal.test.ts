import { describe, it, expect, vi, beforeEach } from 'vitest';
import pako from 'pako';
import { render, fireEvent, screen, waitFor } from '@testing-library/svelte';
import type { Tunnel } from '$lib/api/tunnels';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import ReplaceTunnelConfigModal from './ReplaceTunnelConfigModal.svelte';

const h = vi.hoisted(() => ({ edit: vi.fn(), success: vi.fn(), error: vi.fn() }));
vi.mock('$lib/api/tunnels', async (original) => ({
	...(await original<typeof import('$lib/api/tunnels')>()),
	edit: h.edit,
}));
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: h.success, error: h.error, warning: vi.fn() } }));

const tunnel = (over: Partial<Tunnel> = {}) =>
	({
		id: 't-aaaaaa',
		name: 'fx-tunnel-old',
		backend: 'kernel',
		link: { ndms: 'OpkgTun5', kernel: 'opkgtun5' },
		state: 'stopped',
		stale: false,
		check: { state: 'off' },
		...over,
	}) as Tunnel;

const PROPS = { open: true, tunnel: tunnel(), dirty: false, onclose: () => {}, onreplaced: () => {} };

/**
 * Ключ Premium в том виде, в каком его распознаёт vpnLinkUnsupportedPortalReason:
 * zlib-сжатый JSON в base64url. Секрета здесь нет — только признак типа ключа.
 */
function premiumVpnKey(): string {
	const raw = pako.deflate(JSON.stringify({ service_type: 'amnezia-premium' }));
	return 'vpn://' + btoa(String.fromCharCode(...raw)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

async function paste(text: string) {
	await fireEvent.click(screen.getByRole('button', { name: m.tunnel_edit_import_tab_paste() }));
	await fireEvent.input(screen.getByPlaceholderText(/\[Interface\]/), { target: { value: text } });
	await fireEvent.click(screen.getByRole('button', { name: 'Заменить' }));
}

beforeEach(() => {
	vi.resetAllMocks();
});

describe('ReplaceTunnelConfigModal', () => {
	it('ключ подписки Amnezia Premium во вкладке ссылки отвергается', async () => {
		render(ReplaceTunnelConfigModal, { props: PROPS });

		await fireEvent.click(screen.getByRole('button', { name: /Вставить ссылку/ }));
		const field = screen.getByPlaceholderText(/Вставьте vpn:\/\//);
		await fireEvent.input(field, { target: { value: premiumVpnKey() } });

		await waitFor(() => expect(screen.getByText(/Amnezia Premium не поддерживаются/)).toBeTruthy(), {
			timeout: 2000,
		});
		// Конфига из ключа не получилось — заменять нечего.
		expect(screen.getByRole('button', { name: 'Заменить' }).hasAttribute('disabled')).toBe(true);
	});

	it('предупреждает о замене целиком; о правках на странице — только когда они есть', async () => {
		const { rerender } = render(ReplaceTunnelConfigModal, { props: PROPS });
		expect(screen.getByText(new RegExp('заменятся целиком'))).toBeTruthy();
		expect(screen.queryByText(new RegExp('Несохранённые правки'))).toBeNull();
		await rerender({ ...PROPS, dirty: true });
		expect(screen.getByText(new RegExp('Несохранённые правки'))).toBeTruthy();
	});

	it('неизменённое длинное имя ошибки не даёт, изменённое — даёт', async () => {
		const longName = 'ф'.repeat(200); // 400 байт
		render(ReplaceTunnelConfigModal, { props: { ...PROPS, tunnel: tunnel({ name: longName }) } });
		expect(screen.queryByText(/длиннее 256 байт/)).toBeNull();
		await fireEvent.input(screen.getByLabelText('Имя туннеля'), { target: { value: longName + 'ф' } });
		expect(screen.getByText(/длиннее 256 байт/)).toBeTruthy();
	});

	it('PUT несёт conf, имя — только изменённое', async () => {
		h.edit.mockResolvedValue(undefined);
		const onreplaced = vi.fn();
		render(ReplaceTunnelConfigModal, { props: { ...PROPS, onreplaced } });
		await paste('[Interface]');
		await waitFor(() => expect(onreplaced).toHaveBeenCalled());
		expect(h.edit).toHaveBeenCalledWith('t-aaaaaa', { conf: '[Interface]' });
		expect(h.success).toHaveBeenCalledWith(m.tunnel_edit_replace_done());
	});

	it('отказ ядра — его текстом в окне, окно не закрывается', async () => {
		h.edit.mockRejectedValue(new ApiError('invalid_body', 'conf: нет PrivateKey', 400));
		const onclose = vi.fn();
		render(ReplaceTunnelConfigModal, { props: { ...PROPS, onclose } });
		await paste('[Interface]');
		const said = m.tunnel_edit_replace_failed({ name: 'fx-tunnel-old', reason: 'conf: нет PrivateKey' });
		await waitFor(() => expect(screen.getByRole('alert').textContent).toBe(said));
		expect(h.error).not.toHaveBeenCalled();
		expect(onclose).not.toHaveBeenCalled();
	});

	it('поле вставки находится по подписи на рамке', async () => {
		render(ReplaceTunnelConfigModal, { props: PROPS });
		await fireEvent.click(screen.getByRole('button', { name: m.tunnel_edit_import_tab_paste() }));
		expect(screen.getByLabelText(m.tunnel_new_conf_title()).tagName).toBe('TEXTAREA');
	});
});
