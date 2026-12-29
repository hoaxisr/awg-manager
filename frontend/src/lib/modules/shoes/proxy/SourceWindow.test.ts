import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { proxy } from '../fixtures.test-helper';
import type { Source } from './api';
import { flush } from '$lib/test-utils/flush';
import { press, previewNode, type } from './harness.test-helper';
import SourceWindow from './SourceWindow.svelte';

const h = vi.hoisted(() => ({
	postPreview: vi.fn(),
	addSource: vi.fn(),
	updateSource: vi.fn(),
	createProxy: vi.fn(),
	removeProxy: vi.fn(),
	revealSource: vi.fn(),
}));
vi.mock('./api', async (orig) => ({ ...(await orig<typeof import('./api')>()), ...h }));

const URL_ = 'https://panel.example/sub/SECRET';
const NODES = [previewNode('🇳🇱 NL-1', { countries: ['NL'] }), previewNode('🇩🇪 DE-1', { countries: ['DE'] })];
const preview = (id: string, nodes = NODES) => ({ preview: id, usage: null, skipped: 0, nodes });
const SUB: Source = {
	id: 's1', kind: 'subscription', nodes: 2, host: 'panel.example', profile: 'clash',
	keep: [{ country: 'NL' }], drop: [{ word: 'old' }], refreshHours: 6, fetchedAt: null, error: null, usage: null, skipped: 0, hasHeaders: false,
};

function show(props: Partial<{ proxy: ReturnType<typeof proxy> | null; source: Source | null }> = {}) {
	const onsaved = vi.fn();
	render(SourceWindow, { props: { proxy: proxy(), source: null, model: null, onsaved, onclose: vi.fn(), ...props } });
	return { onsaved };
}
const done = () => screen.getByRole<HTMLButtonElement>('button', { name: m.common_save() });

beforeEach(() => {
	h.postPreview.mockResolvedValue(preview('v1'));
	h.addSource.mockResolvedValue(proxy());
	h.updateSource.mockResolvedValue(proxy());
});
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
});

describe('окно источника shoes', () => {
	// Мутации: сохранить без предпросмотра; не передать условия; не перевыбрать их у предпросмотра.
	it('previews, filters and saves exactly what was chosen', async () => {
		const { onsaved } = show();
		await type(m.m_proxy_url(), URL_);
		expect(done()).toBeDisabled();
		await press(m.m_shoes_proxy_download());
		expect(h.postPreview).toHaveBeenLastCalledWith({ url: URL_, profile: 'clash', headers: [], keep: [], drop: [] });
		await fireEvent.click(document.querySelector('[data-country="DE"]')!);
		await fireEvent.click(document.querySelector('[data-country="DE"]')!);
		await flush();
		expect(h.postPreview).toHaveBeenLastCalledWith({ preview: 'v1', keep: [], drop: [{ country: 'DE' }] });
		await press(m.common_save());
		expect(h.addSource).toHaveBeenCalledExactlyOnceWith('p1', {
			kind: 'subscription', preview: 'v1', keep: [], drop: [{ country: 'DE' }], refreshHours: 24,
		});
		expect(onsaved).toHaveBeenCalledOnce();
		expect(document.body.textContent).not.toContain('SECRET');
	});

	// Мутации: не слать условия при правке без скачивания; подставить пустые.
	it('an edit keeps the conditions and the address, showing neither', async () => {
		show({ source: SUB });
		expect(document.body.innerHTML).not.toContain('SECRET');
		await type(m.m_shoes_proxy_hours(), '12');
		await press(m.common_save());
		expect(h.updateSource).toHaveBeenCalledExactlyOnceWith('p1', 's1', { keep: [{ country: 'NL' }], drop: [{ word: 'old' }], refreshHours: 12 });
		expect(h.revealSource).not.toHaveBeenCalled();
	});

	// Мутации: показывать адрес без нажатия.
	it('the address appears only after «show»', async () => {
		h.revealSource.mockResolvedValue({ url: URL_, headers: [] });
		show({ source: SUB });
		expect(document.body.innerHTML).not.toContain('SECRET');
		await press(m.m_proxy_reveal());
		expect(screen.getByLabelText<HTMLInputElement>(m.m_proxy_url()).value).toBe(URL_);
		expect(h.revealSource).toHaveBeenCalledExactlyOnceWith('p1', 's1');
	});

	// Мутации: пустить http:// в скачивание.
	it('refuses http:// with a reason and downloads nothing', async () => {
		show();
		await type(m.m_proxy_url(), 'http://panel.example/sub');
		expect(screen.getByText(m.m_shoes_proxy_error_https_only())).toBeInTheDocument();
		expect(screen.getByRole('button', { name: m.m_shoes_proxy_download() })).toBeDisabled();
		expect(h.postPreview).not.toHaveBeenCalled();
	});

	// Мутации: оставить пустой прокси после отказа; создавать его заранее.
	it('a new proxy is made with its source and removed when the source is refused', async () => {
		h.createProxy.mockResolvedValue(proxy({ id: 'p9' }));
		h.addSource.mockRejectedValue(new ApiError('shoes.no_links', 'm', 400));
		h.removeProxy.mockResolvedValue(undefined);
		const { onsaved } = show({ proxy: null });
		await type(m.m_proxy_name(), ' Мой ');
		await press(m.m_proxy_kind_links());
		await type(m.m_proxy_links(), 'vless://SECRET');
		expect(h.createProxy).not.toHaveBeenCalled();
		await press(m.common_add());
		expect(h.createProxy).toHaveBeenCalledExactlyOnceWith({ title: 'Мой' });
		expect(h.addSource).toHaveBeenCalledExactlyOnceWith('p9', { kind: 'links', text: 'vless://SECRET' });
		expect(h.removeProxy).toHaveBeenCalledExactlyOnceWith('p9');
		expect(screen.getByRole('alert')).toHaveTextContent(m.m_shoes_proxy_error_no_links());
		expect(onsaved).not.toHaveBeenCalled();
	});

	// Мутации: пускать больше 200.
	it('does not save more than 200 servers', async () => {
		h.postPreview.mockResolvedValue(preview('v1', Array.from({ length: 201 }, (_, i) => previewNode(`n${i}`))));
		show();
		await type(m.m_proxy_url(), URL_);
		await press(m.m_shoes_proxy_download());
		expect(done()).toBeDisabled();
		expect(screen.getByText(m.m_shoes_proxy_error_too_many({ nodes: 201, limit: 200 }))).toBeInTheDocument();
	});

	// Мутации: не замечать, что поле изменили после скачивания.
	it('asks to download again after the address changes', async () => {
		show();
		await type(m.m_proxy_url(), URL_);
		await press(m.m_shoes_proxy_download());
		expect(done()).toBeEnabled();
		await type(m.m_proxy_url(), `${URL_}2`);
		expect(done()).toBeDisabled();
		expect(screen.getByText(m.m_shoes_proxy_download_again())).toBeInTheDocument();
	});

	// Мутации: показывать редкие настройки всегда; не открыть при необычном значении; захлопнуть при возврате к обычному.
	it('keeps the rare settings shut until asked, and open when they are unusual', async () => {
		const hours = () => screen.queryByLabelText(m.m_shoes_proxy_hours());
		show();
		expect(hours()).toBeNull();
		await press(m.m_more_show());
		expect(hours()).toBeInTheDocument();
		cleanup();
		show({ source: SUB });
		expect(hours()).toBeInTheDocument();
		await type(m.m_shoes_proxy_hours(), '24');
		expect(hours()).toBeInTheDocument();
		expect(screen.getByRole('button', { name: m.m_more_hide() })).toBeInTheDocument();
	});

	// Мутации: не открыть настройки, когда у подписки есть свои скрытые заголовки.
	it('opens the settings for a subscription with its own hidden headers', () => {
		show({ source: { ...SUB, refreshHours: 24, hasHeaders: true } as Source });
		expect(screen.getByLabelText(m.m_shoes_proxy_headers())).toHaveValue('');
		expect(screen.getByText(m.m_shoes_proxy_headers_hidden())).toBeInTheDocument();
	});
});
