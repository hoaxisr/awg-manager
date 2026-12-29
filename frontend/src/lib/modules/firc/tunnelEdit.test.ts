import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { addedTunnel, missedSites, newProxyProblem, tunnelOf } from './tunnelEdit';
import { tunnel } from './fixtures.test-helper';

const sub = (value: string, title = 'a') => ({ title, kind: 'subscription' as const, value });
const links = (value: string) => ({ title: 'a', kind: 'links' as const, value });

describe('новый прокси', () => {
	// Мутации: пускать любую схему; считать знаки вместо байт; отдавать введённое в замечание.
	it('refuses what fircd would, never quoting it', () => {
		expect(newProxyProblem(sub(' https://u:p@s.example/t '))).toBeNull();
		expect(newProxyProblem(sub('ftp://secret'))).toBe(m.m_firc_proxy_bad_url());
		expect(newProxyProblem(sub('http://a b'))).toBe(m.m_firc_proxy_bad_url());
		expect(newProxyProblem(links('vless://a\n\n hy2://b\ntt://?abc'))).toBeNull();
		expect(newProxyProblem(links('vless://a\nss://b'))).toBe(m.m_firc_proxy_bad_link());
		expect(newProxyProblem(sub('https://s.example', 'я'.repeat(31)))).toBeNull();
		expect(newProxyProblem(sub('https://s.example', 'я'.repeat(32)))).toBe(m.m_firc_proxy_long_name());
	});

	// Мутации: одна ссылка на всё поле; имя подписки из названия.
	it('makes a source per link, or one subscription', () => {
		expect(tunnelOf(links('vless://a\nhy2://b'))).toEqual({
			description: 'a',
			sources: [
				{ kind: 'link', link: 'vless://a' },
				{ kind: 'link', link: 'hy2://b' },
			],
		});
		expect(tunnelOf(sub(' https://s.example ', ' Мой '))).toEqual({
			description: 'Мой',
			sources: [{ kind: 'subscription', name: 'Subscription', url: 'https://s.example' }],
		});
	});

	// Мутации: номер или id заняты; `opkgtun` не считать занявшим номер; ядро у обхода.
	it('takes a free id and device', () => {
		const all = [tunnel('tunnel1', { device: 'tunvless1' }), tunnel('x', { device: 'opkgtun0' })];
		expect(addedTunnel(all, { description: 'd', sources: [] })).toEqual({
			id: 'tunnel2',
			device: 'tunvless2',
			enable: true,
			description: 'd',
			sources: [],
			advanced: { kernelTcp: true },
		});
		expect(addedTunnel([], { description: 'd', desync: true })).toEqual({
			id: 'tunnel1',
			device: 'tunvless0',
			enable: true,
			description: 'd',
			desync: true,
		});
	});

	// Мутации: считать протоколы отдельно; считать имя с удачей по другому протоколу или закрытое для QUIC.
	it('counts sites with no method', () => {
		expect(
			missedSites([
				{ key: 'a', wins: 0 },
				{ key: 'a', wins: 0 },
				{ key: 'b', wins: 0 },
				{ key: 'b', wins: 2 },
				{ key: 'c', wins: 0, closed: true },
				{ key: 'd', wins: 1 },
			]),
		).toBe(1);
	});
});
