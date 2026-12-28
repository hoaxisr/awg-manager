import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import DnsServersCard from './DnsServersCard.svelte';

const CF = 'https://1.1.1.1/dns-query';
const GOOGLE = 'https://8.8.8.8/dns-query';

/** Как на странице: правка возвращается черновиком. */
function show(servers: string[], changes: Record<string, unknown> = {}) {
	const onopen = vi.fn();
	const edits: string[][] = [];
	const onchange = (next: string[]) => {
		edits.push(next);
		void view.rerender({ servers: next });
	};
	const view = render(DnsServersCard, { props: { servers, onchange, onopen, ...changes } });
	return { onopen, edits, ...view };
}
const press = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
const tick = (name: string) => fireEvent.click(screen.getByRole('checkbox', { name }));
const ticked = () => screen.getAllByRole('checkbox').filter((x) => (x as HTMLInputElement).checked).map((x) => (x as HTMLInputElement).labels![0].querySelector('span span')!.textContent);
const way = () => ['DoH', 'DoT'].filter((name) => screen.getByRole('button', { name }).getAttribute('aria-pressed') === 'true');
const own = () => [...document.querySelectorAll('[data-row]')].map((r) => r.querySelector('.kv-row')!.textContent!.replace(/\s+/g, ' ').trim());

afterEach(cleanup);

describe('DNS servers', () => {
	it('the known ones are ticks with their addresses and what they are for', () => {
		const { edits } = show([CF, GOOGLE]);
		expect(screen.getAllByRole('checkbox').map((x) => [x.getAttribute('aria-labelledby') && document.getElementById(x.getAttribute('aria-labelledby')!)!.textContent, document.getElementById(x.getAttribute('aria-describedby')!)!.textContent])).toEqual([
			['Cloudflare', '1.1.1.1'],
			['Google', '8.8.8.8'],
			['Quad9', '9.9.9.9 · не открывает опасные сайты'],
			['AdGuard', '94.140.14.14 · убирает рекламу'],
			['Яндекс', '77.88.8.8'],
		]);
		expect([ticked(), way(), own(), edits]).toEqual([['Cloudflare', 'Google'], ['DoH'], [], []]);
	});

	it('ticking and another way go to the draft; one’s own servers stay', async () => {
		const { edits } = show([CF, 'https://dns.example/dns-query']);
		await tick('Quad9');
		await press('DoT');
		await tick('Cloudflare');
		expect(edits).toEqual([
			[CF, 'https://dns.example/dns-query', 'https://9.9.9.9/dns-query'],
			['tls://1.1.1.1', 'https://dns.example/dns-query', 'tls://9.9.9.9'],
			['https://dns.example/dns-query', 'tls://9.9.9.9'],
		]);
		expect([ticked(), way(), own()]).toEqual([['Quad9'], ['DoT'], ['dns.example DoH']]);
	});

	it('with none ticked the way is kept for the next one and changes nothing by itself', async () => {
		const { edits } = show(['https://dns.example/dns-query']);
		expect(way()).toEqual(['DoH']);
		await press('DoT');
		expect([way(), edits]).toEqual([['DoT'], []]);
		await tick('Google');
		await tick('Google');
		expect([way(), edits]).toEqual([['DoT'], [['https://dns.example/dns-query', 'tls://8.8.8.8'], ['https://dns.example/dns-query']]]);
	});

	it('the last known server is ticked again in the way it was asked', async () => {
		const { edits } = show(['tls://1.1.1.1']);
		await tick('Cloudflare');
		await tick('Cloudflare');
		expect([way(), edits]).toEqual([['DoT'], [[], ['tls://1.1.1.1']]]);
	});

	it('a known server asked in another way is one’s own', async () => {
		const { onopen, edits } = show([CF, 'tls://8.8.8.8', 'https://dns.example/my']);
		expect([ticked(), own()]).toEqual([['Cloudflare'], ['8.8.8.8 DoT', 'dns.example/my DoH']]);
		await press('8.8.8.8');
		await press('Добавить свой');
		expect([onopen.mock.calls, edits]).toEqual([[[1], [null]], []]);
	});

	it('an unencrypted server is told at it: noticeably, and not as an error', () => {
		const words = 'Обычный DNS: провайдер может подменять его ответы, и заблокированные сайты тогда не откроются';
		show([CF, 'tls://dns.example', 'h3://dns.example/dns-query']);
		expect(document.querySelector('.notice')).toBeNull();
		cleanup();
		// Движок спрашивает серверы разом и берёт первый ответ: рядом с шифрованным обычный опережает его с подменой.
		show([CF, 'tls://dns.example', 'udp://9.9.9.9', 'tcp://9.9.9.9']);
		expect([...document.querySelectorAll('[data-row]')].map((r) => r.querySelector('.notice.warn')?.textContent!.trim())).toEqual([undefined, words, words]);
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('at the limit nothing is added, what is there can be taken off', async () => {
		const { edits, onopen } = show([CF, GOOGLE, 'https://dns.example/dns-query', 'udp://9.9.9.9'], { max: 4, ways: ['https', 'tls', 'udp'] });
		const box = (name: string) => screen.getByRole<HTMLInputElement>('checkbox', { name });
		const add = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Добавить свой' });
		expect(['Cloudflare', 'Google', 'Quad9', 'AdGuard', 'Яндекс'].map((x) => box(x).disabled)).toEqual([false, false, true, true, true]);
		expect(add()).toBeDisabled();
		expect(screen.getByText('Больше 4 серверов добавить нельзя')).toBeInTheDocument();
		await press('dns.example');
		await tick('Google');
		expect([onopen.mock.calls, edits.length, box('Quad9').disabled, add().disabled]).toEqual([[[2]], 1, false, false]);
		expect(screen.queryByText(/добавить нельзя/)).toBeNull();
	});

	it('a way the engine cannot ask by is not offered', () => {
		show([CF], { ways: ['https', 'udp'] });
		expect(screen.getByRole('button', { name: 'DoH' })).toBeInTheDocument();
		expect(screen.queryByRole('button', { name: 'DoT' })).toBeNull();
	});
});
