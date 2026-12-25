import { describe, it, expect, vi, beforeEach } from 'vitest';
import pako from 'pako';
import { render, fireEvent, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import ReplaceTunnelConfigModal from './ReplaceTunnelConfigModal.svelte';

const replaceConfig = vi.fn();

vi.mock('$lib/api/client', () => ({
	api: {
		replaceConfig: (...a: unknown[]) => replaceConfig(...a)
	}
}));

const PROPS = {
	open: true,
	tunnelId: 'awg5',
	tunnelName: 'fx-tunnel-old',
	running: false,
	liveState: { kind: 'off', label: 'Выключен', tone: 'muted' } as const,
	backendLabel: 'Через модуль ядра',
	ndmsName: 'OpkgTun5',
	onclose: () => {},
	onreplaced: () => {}
};

/**
 * Ключ Premium в том виде, в каком его распознаёт vpnLinkUnsupportedPortalReason:
 * zlib-сжатый JSON в base64url. Секрета здесь нет — только признак типа ключа.
 */
function premiumVpnKey(): string {
	const raw = pako.deflate(JSON.stringify({ service_type: 'amnezia-premium' }));
	return 'vpn://' + btoa(String.fromCharCode(...raw)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

beforeEach(() => {
	vi.clearAllMocks();
	replaceConfig.mockResolvedValue({ id: 'awg5', warnings: [] });
});

describe('ReplaceTunnelConfigModal', () => {
	it('ключ подписки Amnezia Premium во вкладке ссылки отвергается', async () => {
		render(ReplaceTunnelConfigModal, { props: { ...PROPS } });

		await fireEvent.click(screen.getByRole('button', { name: /Вставить ссылку/ }));
		const field = screen.getByPlaceholderText(/Вставьте vpn:\/\//);
		await fireEvent.input(field, { target: { value: premiumVpnKey() } });

		await waitFor(() => expect(screen.getByText(/Amnezia Premium не поддерживаются/)).toBeTruthy(), {
			timeout: 2000
		});
		// Конфига из ключа не получилось — заменять нечего.
		expect(screen.getByRole('button', { name: 'Заменить' }).hasAttribute('disabled')).toBe(true);
	});

	it('состояние — плашкой того же цвета, что в карточке; о перезапуске — только у включённого', async () => {
		const { rerender } = render(ReplaceTunnelConfigModal, {
			props: { ...PROPS, running: true, liveState: { kind: 'no_link', label: 'Нет связи', tone: 'danger' } as const },
		});
		expect(screen.getByText('Нет связи').closest('.badge')!.classList.contains('state-err')).toBe(true);
		expect(screen.getByText(/Туннель будет остановлен/)).toBeTruthy();
		await rerender({ ...PROPS });
		expect(screen.getByText('Выключен').closest('.badge')!.classList.contains('state-off')).toBe(true);
		expect(screen.queryByText(/Туннель будет остановлен/)).toBeNull();
	});

	it('неизменённое длинное имя не показывает ошибку 256 байт', async () => {
		const longName = 'ф'.repeat(200); // 2 байта UTF-8 на символ → 400 байт
		render(ReplaceTunnelConfigModal, { props: { ...PROPS, tunnelName: longName } });

		expect(screen.queryByText(/длиннее 256 байт/)).toBeNull();
	});

	it('изменённое длинное имя показывает ошибку 256 байт', async () => {
		const longName = 'ф'.repeat(200);
		render(ReplaceTunnelConfigModal, { props: { ...PROPS } });

		const field = screen.getByLabelText('Имя туннеля');
		await fireEvent.input(field, { target: { value: longName } });

		expect(screen.getByText(/длиннее 256 байт/)).toBeTruthy();
	});

	it.each([
		{ name: 'не запустился — причина вместо «заменена»', startError: 'адрес занят' },
		{ name: 'запустился — «заменена»', startError: undefined }
	])('конфигурация заменена, туннель $name', async ({ startError }) => {
		replaceConfig.mockResolvedValue({ id: 'awg5', startError });
		const warning = vi.spyOn(notifications, 'warning');
		const success = vi.spyOn(notifications, 'success');
		const onreplaced = vi.fn();
		render(ReplaceTunnelConfigModal, { props: { ...PROPS, running: true, onreplaced } });

		await fireEvent.click(screen.getByRole('button', { name: m.tunnel_edit_import_tab_paste() }));
		await fireEvent.input(screen.getByPlaceholderText(/\[Interface\]/), { target: { value: '[Interface]' } });
		await fireEvent.click(screen.getByRole('button', { name: 'Заменить' }));

		await waitFor(() => expect(onreplaced).toHaveBeenCalled());
		expect(warning.mock.calls.map((c) => c[0])).toEqual(
			startError ? [m.tunnel_detail_saved_not_started({ reason: startError })] : []
		);
		expect(success.mock.calls.map((c) => c[0])).toEqual(startError ? [] : [m.tunnel_edit_replace_done()]);
	});

	it.each([{ startError: 'адрес занят' }, { startError: undefined }])(
		'замена отклонена, прежний туннель: $startError',
		async ({ startError }) => {
			replaceConfig.mockRejectedValue(Object.assign(new Error('строка 3'), { body: { data: startError && { startError, warnings: ['автозапуск не восстановлен'] } } }));
			const warning = vi.spyOn(notifications, 'warning');
			const error = vi.spyOn(notifications, 'error');
			render(ReplaceTunnelConfigModal, { props: { ...PROPS, running: true } });

			await fireEvent.click(screen.getByRole('button', { name: m.tunnel_edit_import_tab_paste() }));
			await fireEvent.input(screen.getByPlaceholderText(/\[Interface\]/), { target: { value: '[Interface]' } });
			await fireEvent.click(screen.getByRole('button', { name: 'Заменить' }));

			await waitFor(() => expect(error.mock.calls[0]?.[0]).toBe(m.tunnel_edit_replace_failed({ name: PROPS.tunnelName, reason: 'строка 3' })));
			expect(warning.mock.calls.map((c) => c[0])).toEqual(
				startError ? [m.tunnel_edit_replace_failed_not_started({ reason: startError }), 'автозапуск не восстановлен'] : []
			);
		}
	);
});
