import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { Model } from './api';
import AdvancedSection from './AdvancedSection.svelte';
import { model, shoesState } from './fixtures.test-helper';
import { draftOf, type Draft } from './model';

/** Как на странице: правка возвращается черновиком. */
function show(m: Model = model(), changes: Record<string, unknown> = {}) {
	const onopen = vi.fn();
	const edits: Model[] = [];
	const onedit = (d: Draft) => {
		edits.push(d.model);
		void view.rerender({ draft: d });
	};
	const view = render(AdvancedSection, {
		props: { draft: draftOf(m), base: m, state: null, listTitle: (tag: string) => tag, onedit, onopen, ...changes },
	});
	return { onopen, last: () => edits.at(-1)!, ...view };
}
const toggle = () => screen.getByRole('button', { name: /^Дополнительные настройки/ });
const field = (name: string) => screen.getByLabelText<HTMLInputElement>(name);
const type = (name: string, value: string) => fireEvent.input(field(name), { target: { value } });
const NO_SPACE = shoesState({ ruleCacheError: { code: 'noSpace', message: 'why' } });

afterEach(cleanup);

describe('shoes advanced settings', () => {
	it('are folded until asked for', async () => {
		show();
		expect(toggle()).toHaveAttribute('aria-expanded', 'false');
		expect(field('Серверы DNS')).not.toBeVisible();
		await fireEvent.click(toggle());
		expect(toggle()).toHaveAttribute('aria-expanded', 'true');
		expect(field('Серверы DNS')).toBeVisible();
		expect(document.getElementById(toggle().getAttribute('aria-controls')!)).toContainElement(field('IPv4'));
	});

	it('DNS servers are typed without a scheme and what is typed stays', async () => {
		const { last, rerender } = show(model({ dnsServers: ['udp://1.1.1.1'] }));
		expect(field('Серверы DNS').value).toBe('1.1.1.1');
		await type('Серверы DNS', '1.1.1.1, ');
		expect(field('Серверы DNS').value).toBe('1.1.1.1, ');
		// Свою запись поле не переписывает под курсором.
		await type('Серверы DNS', '1.1.1.1 9.9.9.9');
		expect(field('Серверы DNS').value).toBe('1.1.1.1 9.9.9.9');
		await type('Серверы DNS', '1.1.1.1, https://dns.example/dns-query');
		expect(last().dnsServers).toEqual(['udp://1.1.1.1', 'https://dns.example/dns-query']);
		await type('Серверы DNS', '');
		expect(field('Серверы DNS')).toHaveAccessibleDescription('Проверьте адрес сервера DNS');
		// Отмена: поле показывает то, что в черновике.
		await type('Серверы DNS', '8.8.8.8');
		await rerender({ draft: draftOf(model({ dnsServers: ['udp://9.9.9.9'] })) });
		expect(field('Серверы DNS').value).toBe('9.9.9.9');
	});

	it('an encrypted server by an IPv6 address is refused in words', () => {
		show(model({ dnsServers: ['https://[2001:db8::1]/dns-query'] }));
		expect(field('Серверы DNS')).toBeInvalid();
		expect(field('Серверы DNS')).toHaveAccessibleDescription('Шифрованный DNS с адресом IPv6 не поддерживается. Укажите адрес IPv4');
	});

	it('an unencrypted server is told at the field: noticeably, and not as an error', () => {
		const words = /^Адрес с udp:\/\/, tcp:\/\/ или без начала — обычный DNS\./;
		const notice = () => document.querySelector('.notice');
		// По умолчанию серверы шифрованные: хватает строки под полем.
		for (const dnsServers of [model().dnsServers, ['tls://9.9.9.9', 'h3://dns.example/dns-query']]) {
			show(model({ dnsServers }));
			expect(field('Серверы DNS')).toHaveAccessibleDescription(words);
			expect(notice()).toBeNull();
			cleanup();
		}
		// Движок спрашивает серверы разом и берёт первый ответ: рядом с шифрованным обычный опережает его с подменой.
		for (const dnsServers of [['udp://1.1.1.1'], ['tcp://1.1.1.1'], ['https://1.1.1.1/dns-query', 'udp://1.1.1.1']]) {
			show(model({ dnsServers }));
			expect(notice()).toHaveClass('warn');
			expect(notice()).toHaveTextContent(words);
			expect(field('Серверы DNS')).toHaveAccessibleDescription(words);
			expect(field('Серверы DNS')).not.toBeInvalid();
			expect(toggle()).toHaveAccessibleName('Дополнительные настройки');
			expect(toggle()).toHaveAttribute('aria-expanded', 'false');
			cleanup();
		}
	});

	it('an empty IPv6 pool is sent as null', async () => {
		const { last } = show();
		await type('IPv6', ' ');
		expect(last().fakeIp.ipv6Range).toBeNull();
		await type('IPv6', 'fd00::/108');
		expect(last().fakeIp.ipv6Range).toBe('fd00::/108');
	});

	it('an empty IPv4 pool is an error only while the addresses are given out', async () => {
		show(model({ fakeIp: { enabled: true, ipv4Range: '', ipv6Range: null } }));
		expect(field('IPv4')).toHaveAccessibleDescription();
		cleanup();
		show(model({ fakeIp: { enabled: false, ipv4Range: '', ipv6Range: null } }));
		expect(field('IPv4')).not.toHaveAccessibleDescription();
	});

	it('fakeIp.enabled is not changed by editing the pools', async () => {
		for (const enabled of [true, false]) {
			const { last } = show(model({ fakeIp: { enabled, ipv4Range: '198.18.0.0/15', ipv6Range: null } }));
			await type('IPv4', '10.200.0.0/16');
			await type('IPv6', 'fd00::/108');
			await type('IPv6', '');
			expect(last().fakeIp).toEqual({ enabled, ipv4Range: '10.200.0.0/16', ipv6Range: null });
			cleanup();
		}
	});

	it('HTTPS records and own answers', async () => {
		const { last, onopen } = show(model({ rewrites: [{ pattern: 'nas.home', addresses: ['192.168.1.20', '::1'] }] }));
		await fireEvent.click(toggle());
		await fireEvent.click(field('Не отвечать на запросы HTTPS-записей'));
		expect(last().suppressHttps).toBe(true);
		expect(screen.getAllByRole('row')[1]).toHaveTextContent('nas.home Адрес: 192.168.1.20, ::1');
		await fireEvent.click(screen.getByRole('button', { name: 'nas.home' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Добавить имя' }));
		expect(onopen.mock.calls).toEqual([[0], [null]]);
	});

	it('the copies checkbox follows П8', async () => {
		const copies = () => field('Хранить копии на диске, чтобы запускаться без интернета');
		const own = show(model({ ruleCacheDir: '/opt/lists' }));
		expect(copies()).toBeChecked();
		await fireEvent.click(copies());
		expect(own.last().ruleCacheDir).toBeNull();
		await fireEvent.click(copies());
		expect(own.last().ruleCacheDir).toBe('/opt/lists');
		cleanup();
		const none = show();
		await fireEvent.click(copies());
		expect(none.last().ruleCacheDir).toBe('shoes-rules');
	});

	it('a cache warning opens the section; folded again, it marks the link', async () => {
		const { rerender } = show(model({ ruleCacheDir: 'shoes-rules' }), { state: NO_SPACE });
		expect(toggle()).toHaveAttribute('aria-expanded', 'true');
		expect(screen.getByText(/На диске мало места/)).toBeVisible();
		await fireEvent.click(toggle());
		// То же предупреждение в новом ответе свёрнутое не раскрывает.
		await rerender({ state: structuredClone(NO_SPACE) });
		expect(toggle()).toHaveAttribute('aria-expanded', 'false');
		expect(toggle()).toHaveAccessibleName(/На диске мало места/);
		expect(toggle().querySelector('.variant-warning')).not.toBeNull();
		await fireEvent.click(toggle());
		expect(toggle()).toHaveAccessibleName('Дополнительные настройки');
		expect(screen.getByText(/На диске мало места/)).toBeVisible();
		cleanup();
		// Копии уже выключили: говорить не о чем.
		show(model(), { state: NO_SPACE });
		expect(toggle()).toHaveAccessibleName('Дополнительные настройки');
		expect(toggle()).toHaveAttribute('aria-expanded', 'false');
	});

	it('what would not be saved here opens the section and marks it when folded', async () => {
		show(model({ dnsServers: [] }));
		expect(field('Серверы DNS')).toBeVisible();
		await fireEvent.click(toggle());
		expect(toggle()).toHaveAccessibleName(/Проверьте адрес сервера DNS/);
		cleanup();
		// Чужая незаполненность этот раздел не касается.
		show(model({ fallback: { tunnel: '' } }));
		expect(toggle()).toHaveAttribute('aria-expanded', 'false');
	});

	it('a refusal opens the section and stands at its field', async () => {
		const { rerender } = show(model({ rewrites: [{ pattern: 'a.home', addresses: ['::1'] }, { pattern: 'b.home', addresses: ['::1'] }] }));
		await rerender({ error: { place: { section: 'advanced', field: 'fakeIp.ipv6Range' }, text: 'Проверьте диапазон' } });
		expect(toggle()).toHaveAttribute('aria-expanded', 'true');
		expect(field('IPv6')).toHaveAccessibleDescription('Проверьте диапазон');
		expect(field('IPv4')).not.toHaveAccessibleDescription();
		await rerender({ error: { place: { section: 'advanced', index: 1, field: 'rewrites' }, text: 'Проверьте имя' } });
		expect(screen.getAllByRole('row').map((r) => r.textContent!.includes('Проверьте имя'))).toEqual([false, false, true]);
	});
});
