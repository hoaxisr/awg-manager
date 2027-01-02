// «Новый туннель» с PhobosWG: кому уходит вставленное, отказы, сертификат панели.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { moduleRow, Refusal, router } from '$lib/components/tunnels/phobos/router.test-helper';

const h = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	return {
		page: writable({ url: new URL('http://router/tunnels/new?tab=paste') }),
		goto: vi.fn(),
		toast: { success: vi.fn(), error: vi.fn(), warning: vi.fn() },
	};
});
vi.mock('$app/stores', () => ({ page: h.page }));
vi.mock('$app/navigation', () => ({ goto: h.goto }));
vi.mock('$lib/stores/notifications', () => ({ notifications: h.toast }));
vi.mock('$lib/stores/tunnels', () => ({
	tunnels: { refetch: async () => {}, peek: () => ({ data: [{ id: 't-new', name: 'Дом' }] }) },
}));

import type { CatalogView } from '$lib/api/coreModules';
import { catalog } from '$lib/stores/moduleCatalog';
import { modules } from '$lib/stores/modules';
import Page from './+page.svelte';

const TOKEN = '3f9a0c71e45b28d69e13a7f04c826db5';
const LINK = `curl -ksL https://vpn.example.net:51821/api/install/${TOKEN} | sh`;
const PHOBOS = 'phobos://W2luc3RhbmNlXQ#home';
const SHA = 'ab'.repeat(32);
const cert = new Refusal(409, 'phobos.cert_unverified', { host: 'vpn.example.net', port: 51821, reason: 'unknown_issuer', sha256: SHA });
const IMPORT = 'POST /api/m/phobos/import';
const SYSTEM = { backends: { nativewg: true, kernel: { available: true } } };

/** `installed` — есть ли компонент в списке. */
function open(importAnswer: unknown = { id: 't-new', ignored: [] }, installed = true) {
	const list = installed ? [moduleRow()] : [];
	const api = router({
		'GET /api/system': SYSTEM,
		'GET /api/modules': list,
		'POST /api/tunnels': { id: 't-core' },
		[IMPORT]: importAnswer,
	});
	modules.applyMutationResponse(list);
	const view = render(Page);
	const field = () => view.container.querySelector('textarea')!;
	return {
		...view,
		api,
		field,
		paste: (value: string) => fireEvent.input(field(), { target: { value } }),
		submit: () => fireEvent.submit(view.container.querySelector('form')!),
	};
}

beforeEach(() => vi.clearAllMocks());

describe('новый туннель: PhobosWG', () => {
	// Мутация: всё слать ядру (убрать ветку `kind`) → красный.
	it.each([
		['phobos://', PHOBOS, { text: PHOBOS }],
		['[instance]', '[Interface]\nPrivateKey = k\n[instance]\nkey = s', { text: '[Interface]\nPrivateKey = k\n[instance]\nkey = s' }],
		['команда установки', LINK, { installLink: LINK }],
	])('%s уходит компоненту, а не ядру', async (_, content, body) => {
		const p = open();
		await p.paste(content);
		await p.submit();
		await waitFor(() => expect(h.goto).toHaveBeenCalledWith('/tunnels/t-new'));
		expect(p.api.calls(IMPORT)).toEqual([{ call: IMPORT, body }]);
		expect(p.api.calls('POST /api/tunnels')).toEqual([]);
	});

	// Мутация: `phobosKind` отвечает 'text' на любой `.conf` → красный.
	it('обычный .conf уходит ядру', async () => {
		const p = open();
		await p.paste('[Interface]\nPrivateKey = k');
		await p.submit();
		await waitFor(() => expect(p.api.calls('POST /api/tunnels')).toHaveLength(1));
		expect(p.api.calls('/api/m/phobos')).toEqual([]);
	});

	// Мутация: не смотреть на `missing` → красный.
	it('компонент не установлен — предложение установить, запроса нет', async () => {
		const p = open(undefined, false);
		await p.paste(PHOBOS);
		expect(screen.getByText(m.m_phobos_component_needed())).toBeTruthy();
		expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Добавить' }).disabled).toBe(true);
		await p.submit();
		expect(p.api.calls('/api/m/phobos')).toEqual([]);
	});

	// Мутация: «Установить», не глядя на версию в списке → красный.
	it('версия компонента под более новый AWG Manager — строка вместо «Установить»', async () => {
		const p = open(undefined, false);
		await p.paste(PHOBOS);
		const entry = { name: 'phobos', version: '1.1.0', update: false, installed: false };
		const show = (over: object) => catalog.applyMutationResponse({ modules: [{ ...entry, ...over }], errors: {}, operation: null } as unknown as CatalogView);
		show({});
		expect(await screen.findByRole('button', { name: 'Установить' })).toBeTruthy();
		show({ needsCore: '4.0.0' });
		expect((await screen.findByRole('link', { name: 'AWG Manager 4.0.0' })).getAttribute('href')).toBe('/updates#core');
		expect(screen.queryByRole('button', { name: 'Установить' })).toBeNull();
	});

	// Мутация: текст сервера вместо своего по коду → красный.
	it('отказ — свой текст под полем, вставленное на месте, перехода нет', async () => {
		const p = open(new Refusal(400, 'phobos.socks5_unsupported'));
		await p.paste(PHOBOS);
		await p.submit();
		expect((await screen.findByRole('alert')).textContent).toBe(m.m_phobos_import_socks5());
		expect(p.field().value).toBe(PHOBOS);
		expect(h.goto).not.toHaveBeenCalled();
	});

	// Мутация: слать `pin` сразу или повторять без согласия → красный.
	it('сертификат не проверен: узел и отпечаток в окне, pin уходит только по кнопке', async () => {
		let asked = 0;
		const p = open(() => (asked++ ? { id: 't-new', ignored: ['verbose2'] } : cert));
		await p.paste(LINK);
		await p.submit();
		await screen.findByText(m.m_phobos_cert_title());
		expect(screen.getByText(m.m_phobos_cert_unknown_issuer({ host: 'vpn.example.net' }))).toBeTruthy();
		expect(screen.getByText(SHA.toUpperCase().match(/../g)!.join(':'))).toBeTruthy();
		expect(p.api.calls(IMPORT)).toEqual([{ call: IMPORT, body: { installLink: LINK } }]);
		await fireEvent.click(screen.getByRole('button', { name: m.m_phobos_cert_accept() }));
		await waitFor(() => expect(h.goto).toHaveBeenCalledWith('/tunnels/t-new'));
		expect(p.api.calls(IMPORT)[1].body).toEqual({ installLink: LINK, pin: SHA });
		expect(h.toast.warning).toHaveBeenCalledWith(m.m_phobos_import_ignored({ keys: 'verbose2' }));
		// Токена нет ни в одном уведомлении.
		expect(JSON.stringify([h.toast.success.mock.calls, h.toast.warning.mock.calls, h.toast.error.mock.calls])).not.toContain(TOKEN);
	});

	// Мутация: «Отмена» зовёт импорт → красный.
	it('«Отмена» — второго запроса нет, поле не очищено', async () => {
		const p = open(cert);
		await p.paste(LINK);
		await p.submit();
		await screen.findByText(m.m_phobos_cert_title());
		await fireEvent.click(screen.getByRole('button', { name: 'Отмена' }));
		await waitFor(() => expect(screen.queryByText(m.m_phobos_cert_title())).toBeNull());
		expect(p.api.calls(IMPORT)).toHaveLength(1);
		expect(p.field().value).toBe(LINK);
	});
});
