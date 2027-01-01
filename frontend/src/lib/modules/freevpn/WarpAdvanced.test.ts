import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { STATE_DONE, TARGETS, parseState, parseTargets } from './fixtures.test-helper';
import { row } from './rows.test-helper';
import { warpRows } from './rows';
import type { FreeVpnState } from './state.svelte';
import WarpAdvanced from './WarpAdvanced.svelte';
import { WarpWindows } from './warpWindows.svelte';

const config = parseState(STATE_DONE).config;
function show(over = {}) {
	const windows = new WarpWindows({ reloadTunnels: vi.fn() } as unknown as FreeVpnState);
	const onadd = vi.fn();
	return { windows, onadd, ...render(WarpAdvanced, { props: { row: row(), config, routes: [], windows, busy: false, onadd, ...over } }) };
}
const value = (label: string) => screen.getByText(label).nextElementSibling?.textContent?.replace(/\s+/g, ' ').trim();

afterEach(cleanup);

describe('WarpAdvanced', () => {
	it('names the skipped servers and lets change them', async () => {
		const { windows, rerender } = show();
		expect(value('Пропускать серверы')).toBe('Москва (DME), Петербург (LED) Изменить');
		await fireEvent.click(screen.getAllByRole('button', { name: 'Изменить' })[0]);
		expect(windows.current).toEqual({ name: 'skip', id: '' });
		await rerender({ config: { ...config, excludeColos: [] } });
		expect(value('Пропускать серверы')).toContain('Не пропускаем ни одного');
	});

	it('names the connection the search goes through and lets change it', async () => {
		const { windows } = show();
		expect(value('Искать сервер через')).toBe('Основное подключение Изменить');
		await fireEvent.click(screen.getAllByRole('button', { name: 'Изменить' })[1]);
		expect(windows.current).toEqual({ name: 'via', id: '' });
	});

	it('names the server and lets pick it by hand, but not while a run is active', async () => {
		const { windows, rerender } = show();
		expect(value('Сервер')).toBe('Хельсинки, 41 мс Выбрать самому');
		const pick = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Выбрать самому' });
		await fireEvent.click(pick());
		expect(windows.current).toEqual({ name: 'server', id: 't-plcaaa' });
		await rerender({ busy: true });
		expect(pick().disabled).toBe(true);
	});

	it('shows the masking and the plan, each with its window', async () => {
		const { targets, obfuscationSources } = parseTargets(TARGETS);
		const [mine] = warpRows(targets, [], parseState(STATE_DONE), obfuscationSources);
		const { windows, rerender } = show({ row: mine });
		expect(value('Маскировка')).toBe('Своя Изменить');
		await fireEvent.click(screen.getAllByRole('button', { name: 'Изменить' })[0]);
		expect(windows.current).toEqual({ name: 'masking', id: mine.id });
		expect(value('Тариф')).toBe('Бесплатный Ввести ключ WARP+');
		await fireEvent.click(screen.getByRole('button', { name: 'Ввести ключ WARP+' }));
		expect(windows.current).toEqual({ name: 'license', id: mine.id });
		expect(screen.getByText(m.m_freevpn_account_kept_hint())).toBeTruthy();
		await rerender({ row: { ...mine, account: { ...mine.account!, warpPlus: true } } });
		expect(value('Тариф')).toBe('WARP+ Ввести ключ WARP+');
		await rerender({ row: { ...mine, account: { ...mine.account!, licenseUnverified: true } } });
		expect(value('Тариф')).toContain('Не подтверждён');
		await rerender({ row: { ...mine, account: { ...mine.account!, hasToken: false } } });
		expect(screen.queryByRole('button', { name: 'Ввести ключ WARP+' })).toBeNull();
		await rerender({ row: { ...mine, masking: undefined } });
		expect(screen.queryByText('Маскировка')).toBeNull();
	});

	it('offers to stop changing the server only for an added tunnel, which has no account rows', async () => {
		const { targets } = parseTargets(TARGETS);
		const [mine] = warpRows([{ ...targets[0], adopted: true }], [], parseState(STATE_DONE), []);
		const { windows, rerender } = show({ row: mine });
		expect(screen.queryByText('Тариф')).toBeNull();
		expect(screen.queryByRole('button', { name: 'Ввести ключ WARP+' })).toBeNull();
		expect(screen.queryByText('Зарегистрирован')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Не менять сервер автоматически' }));
		expect(windows.current).toEqual({ name: 'release', id: mine.id });
		await rerender({ row: row() });
		expect(screen.queryByRole('button', { name: 'Не менять сервер автоматически' })).toBeNull();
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
		expect(container.textContent).not.toMatch(/Аккаунт|Тариф|Адрес|Зарегистрирован/);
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
