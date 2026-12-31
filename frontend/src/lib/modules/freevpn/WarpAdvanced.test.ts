import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { STATE_DONE, TARGETS, parseState, parseTargets } from './fixtures.test-helper';
import { row } from './rows.test-helper';
import { warpRows } from './rows';
import WarpAdvanced from './WarpAdvanced.svelte';

function show(over = {}) {
	const on = { onskip: vi.fn(), onvia: vi.fn(), onadd: vi.fn() };
	return { ...on, ...render(WarpAdvanced, { props: { row: row(), skip: 'Москва (DME)', via: 'Основное подключение', busy: false, ...on, ...over } }) };
}
const value = (label: string) => screen.getByText(label).nextElementSibling?.textContent?.replace(/\s+/g, ' ').trim();

afterEach(cleanup);

describe('WarpAdvanced', () => {
	it('names the skipped servers and lets change them', async () => {
		const { onskip, rerender } = show();
		expect(value('Пропускать серверы')).toBe('Москва (DME) Изменить');
		await fireEvent.click(screen.getAllByRole('button', { name: 'Изменить' })[0]);
		expect(onskip).toHaveBeenCalledTimes(1);
		await rerender({ skip: '' });
		expect(value('Пропускать серверы')).toContain('Не пропускаем ни одного');
	});

	it('names the connection the search goes through and lets change it', async () => {
		const { onvia } = show();
		expect(value('Искать сервер через')).toBe('Основное подключение Изменить');
		await fireEvent.click(screen.getAllByRole('button', { name: 'Изменить' })[1]);
		expect(onvia).toHaveBeenCalledTimes(1);
	});

	it('account rows of a connection with its own account show its data', () => {
		const state = parseState(STATE_DONE);
		const { targets } = parseTargets(TARGETS);
		const own = { ...state.account!, id: 'second', publicKey: 'other', createdAtUnix: Date.UTC(2025, 0, 15, 12) / 1000 };
		const [mine] = warpRows(targets, [], { ...state, tunnelAccounts: [{ tunnelMode: 'kernel', tunnelId: targets[0].id, account: own }] }, []);
		show({ row: mine });
		expect(value('Адрес в туннеле')).toBe('172.16.0.2');
		expect(value('Зарегистрирован')).toMatch(/^15 января 2025/);
		cleanup();
		show();
		expect(value('Зарегистрирован')).toMatch(/2026/);
	});

	it('says nothing about an account it does not know', () => {
		const { container } = show({ row: row({ account: null, addressV4: '' }) });
		expect(container.textContent).not.toMatch(/Аккаунт|Адрес|Зарегистрирован/);
	});

	it('adds the second connection unless a run is active or there are more already', async () => {
		const { onadd, rerender, container } = show();
		const add = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Добавить второй WARP' });
		await fireEvent.click(add());
		expect(onadd).toHaveBeenCalledTimes(1);
		await rerender({ busy: true });
		expect(add().disabled).toBe(true);
		await rerender({ onadd: undefined });
		expect(container.textContent).not.toContain(m.m_freevpn_group_another());
	});
});
