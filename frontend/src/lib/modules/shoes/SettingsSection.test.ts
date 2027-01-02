import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { Model } from './api';
import { model, shoesState } from './fixtures.test-helper';
import { draftOf, type Draft } from './model';
import SettingsSection from './SettingsSection.svelte';

/** Как на странице: правка возвращается черновиком. */
function show(m: Model = model(), changes: Record<string, unknown> = {}) {
	const onopen = vi.fn();
	const edits: Model[] = [];
	const onedit = (d: Draft) => {
		edits.push(d.model);
		void view.rerender({ draft: d });
	};
	const view = render(SettingsSection, {
		props: { draft: draftOf(m), base: m, state: null, listTitle: (tag: string) => tag, onedit, onopen, ...changes },
	});
	return { onopen, edits, last: () => edits.at(-1)!, ...view };
}
const field = (name: string) => screen.getByLabelText<HTMLInputElement>(name);
const type = (name: string, value: string) => fireEvent.input(field(name), { target: { value } });
const press = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
const NO_SPACE = shoesState({ ruleCacheError: { code: 'noSpace', message: 'why' } });

afterEach(cleanup);

describe('shoes settings', () => {
	it('all of them are in sight, and looking changes nothing', () => {
		const { edits } = show(model({ dnsServers: ['tls://1.1.1.1', 'https://8.8.8.8/dns-query'] }));
		expect(screen.getAllByRole('heading', { level: 2 }).map((h) => h.textContent)).toEqual([
			'Серверы DNS',
			'Политики доступа',
			'Служебные адреса',
			'Свои ответы DNS',
			'Хранение списков',
		]);
		expect(edits).toEqual([]);
	});

	it('turning off a saved policy mode says what the router will do; turned on, what to do next', async () => {
		const saved = model({ policy: { enabled: true, rest: { tunnel: 't-nl' } } });
		const { last } = show(saved);
		expect(screen.getByText(m.m_shoes_policy_next())).toBeInTheDocument();
		expect(screen.queryByText(m.m_shoes_policy_removing())).toBeNull();
		await fireEvent.click(screen.getByRole('checkbox', { name: m.m_shoes_policy_use() }));
		expect(last().policy).toEqual({ enabled: false, rest: 'direct' });
		expect(screen.getByText(m.m_shoes_policy_removing())).toBeInTheDocument();
		expect(screen.queryByText(m.m_shoes_policy_next())).toBeNull();
		cleanup();
		show();
		expect(screen.queryByText(m.m_shoes_policy_removing())).toBeNull();
		expect(screen.queryByText(m.m_shoes_policy_next())).toBeNull();
	});

	it('DNS servers go to the draft and open in a window', async () => {
		const { last, onopen } = show(model({ dnsServers: ['https://1.1.1.1/dns-query', 'tls://dns.example'] }));
		await fireEvent.click(screen.getByRole('checkbox', { name: 'Google' }));
		expect(last().dnsServers).toEqual(['https://1.1.1.1/dns-query', 'tls://dns.example', 'https://8.8.8.8/dns-query']);
		await press('dns.example');
		await press('Добавить свой');
		expect(onopen.mock.calls).toEqual([
			['dns', 1],
			['dns', null],
		]);
	});

	it('what is wrong with the DNS servers is told at them', () => {
		const servers = () => screen.getByRole('group', { name: 'Серверы DNS' });
		show(model({ dnsServers: [] }));
		expect(servers()).toHaveAccessibleDescription(/Проверьте адрес сервера DNS$/);
		cleanup();
		show(model({ dnsServers: ['https://[2001:db8::1]/dns-query'] }));
		expect(servers()).toHaveAccessibleDescription(/Шифрованный DNS с адресом IPv6 не поддерживается. Укажите адрес IPv4$/);
		cleanup();
		show(model(), { error: { place: { section: 'settings', field: 'dnsServers' }, text: 'Отказ' } });
		expect(servers()).toHaveAccessibleDescription(/Отказ$/);
		cleanup();
		show();
		expect(servers()).toHaveAccessibleDescription(/обычно хватает двух\.$/);
	});

	it('an empty IPv6 pool is sent as null', async () => {
		const { last } = show();
		await type('IPv6', ' ');
		expect(last().fakeIp.ipv6Range).toBeNull();
		await type('IPv6', 'fd00::/108');
		expect(last().fakeIp.ipv6Range).toBe('fd00::/108');
	});

	it('an empty IPv4 pool is an error only while the addresses are given out', () => {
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
		await fireEvent.click(field('Убирать записи HTTPS'));
		expect(last().suppressHttps).toBe(true);
		expect(screen.getByRole('button', { name: 'nas.home' }).closest('.kv-row')).toHaveTextContent('nas.home 192.168.1.20, ::1');
		await press('nas.home');
		await press('Добавить домен');
		expect(onopen.mock.calls).toEqual([
			['rewrite', 0],
			['rewrite', null],
		]);
	});

	it('the copies checkbox follows П8', async () => {
		const copies = () => field('Хранить копии на диске');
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

	it('copies that are not kept are told only while they are asked for', () => {
		show(model({ ruleCacheDir: 'shoes-rules' }), { state: NO_SPACE });
		expect(screen.getByText(/На диске мало места/)).toBeVisible();
		cleanup();
		show(model(), { state: NO_SPACE });
		expect(screen.queryByText(/На диске мало места/)).toBeNull();
	});

	it('a refusal stands at its field', async () => {
		const { rerender } = show(model({ rewrites: [{ pattern: 'a.home', addresses: ['::1'] }, { pattern: 'b.home', addresses: ['::1'] }] }));
		await rerender({ error: { place: { section: 'settings', field: 'fakeIp.ipv6Range' }, text: 'Проверьте диапазон' } });
		expect(field('IPv6')).toHaveAccessibleDescription('Проверьте диапазон');
		expect(field('IPv4')).not.toHaveAccessibleDescription();
		await rerender({ error: { place: { section: 'settings', index: 1, field: 'rewrites' }, text: 'Проверьте домен' } });
		const row = (name: string) => screen.getByRole('button', { name }).closest('.kv-row')!.textContent!;
		expect([row('a.home'), row('b.home')].map((t) => t.includes('Проверьте домен'))).toEqual([false, true]);
		await rerender({ error: { place: { section: 'settings', field: 'ruleCacheDir' }, text: 'Сюда нельзя' } });
		expect(screen.getByText('Сюда нельзя').closest('.notice')).toHaveClass('warn');
	});
});
