import { afterEach, describe, expect, it, vi } from 'vitest';
import { readCard } from './card';
import { ApiError, coreFetch } from './core';

const row = (over: object = {}) => ({ label: 'a', value: 'b', ...over });
const one = (name: string, third: boolean, over: object) => readCard(name, third, { rows: [row(over)] }, 'ru')![0];

afterEach(() => vi.unstubAllGlobals());

describe('readCard', () => {
	// Мутации: без среза; исключение вместо `null`.
	it('пределы', () => {
		expect(readCard('x', false, { rows: Array(12).fill(row()) }, 'ru')).toHaveLength(8);
		const long = one('x', false, { value: 'я'.repeat(300) }).value;
		expect([long.length, long.at(-1)]).toEqual([128, '…']);
		const l10n = { rows: [row({ label: { ru: 'Да', en: 'Yes' } })] };
		expect(readCard('x', false, l10n, 'en')![0].label).toBe('Yes');
		expect(one('x', false, { tone: 'x' }).tone).toBeUndefined();
		expect(one('x', false, { tone: 'warn' }).tone).toBe('warn');
		for (const bad of [{ rows: 'a' }, { rows: [row({ label: 5 })] }, { rows: [null] }, [], null, undefined]) {
			expect(readCard('x', false, bad, 'ru'), JSON.stringify(bad)).toBeNull();
		}
	});

	// Мутации: доверять `href`; проверять только начало строки.
	it('ссылки стороннего — только под /x/<имя>', () => {
		for (const href of ['/x/x-foo', '/x/x-foo/s/de']) expect(one('x-foo', true, { href }).href).toBe(href);
		const bad = [
			'/x/x-bar',
			'/x/x-foobar',
			'/tunnels',
			'https://e.example',
			'//e.example',
			'javascript:alert(1)',
			'/x/x-foo/../../updates',
			'/x/x-foo?a',
			'/x/x-foo#a',
			'/x/x-foo/%2e%2e/a',
			'/x/x-foo/.\t./.\t./updates',
			'/x/x-foo\\..\\..',
		];
		for (const href of bad) {
			const got = one('x-foo', true, { href });
			expect([got.href, got.label], href).toEqual([undefined, 'a']);
		}
	});

	it('ссылки модуля выпуска — пути панели', () => {
		expect(one('freevpn', false, { href: '/free-vpn' }).href).toBe('/free-vpn');
		for (const href of ['/api/modules/x/uninstall', 'https://e.example', '//e.example', '/\\e.example', '/a/../api/x', 'a']) {
			expect(one('freevpn', false, { href }).href, href).toBeUndefined();
		}
	});
});

describe('coreFetch: maxBytes', () => {
	const answer = (body: BodyInit) => vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response(body)));

	// Мутация: читать целиком и мерить после.
	it('длиннее предела — отказ, чтение прекращено', async () => {
		let pulls = 0;
		let cancelled = false;
		answer(
			new ReadableStream({
				pull(c) {
					// Конец — чтобы мутация краснела, а не читала вечно.
					if (++pulls > 20) c.close();
					else c.enqueue(new Uint8Array(10 * 1024));
				},
				cancel: () => void (cancelled = true),
			}),
		);
		await expect(coreFetch('/api/m/x/card', { maxBytes: 16 * 1024 })).rejects.toBeInstanceOf(ApiError);
		expect(cancelled).toBe(true);
		expect(pulls).toBeLessThanOrEqual(3);
	});

	it('в пределах — разобран', async () => {
		answer(JSON.stringify({ a: 'я'.repeat(5000) }));
		expect(await coreFetch('/api/m/x/card', { maxBytes: 16 * 1024 })).toEqual({ a: 'я'.repeat(5000) });
	});
});
