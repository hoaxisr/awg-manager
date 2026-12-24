// То же, что ExpertPanel.test.ts, для списков правил обычного режима и FakeIP: настоящие
// стор и панель. Окно удаления помнит номер строки, поэтому отказ его закрывает.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';

const h = vi.hoisted(() => {
	const fns: Record<string, ReturnType<typeof vi.fn>> = {};
	return { api: new Proxy(fns, { get: (t, name: string) => (t[name] ??= vi.fn(async () => [])) }) };
});
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });

import { get } from 'svelte/store';
import { m } from '$lib/i18n';
import { notifications } from '$lib/stores/notifications';
import { fakeipConfig } from '$lib/stores/fakeipConfig';
import { singboxRouter } from '$lib/stores/singboxRouter';
import RoutesTab from '$lib/components/fakeip/routes/RoutesTab.svelte';
import RulesPanel from './RulesPanel.svelte';

const rule = (domain: string) => ({ domain_suffix: [domain], action: 'route', outbound: 'direct' });
let rules: unknown[];
let down: boolean;

beforeEach(() => {
	rules = [rule('a.example'), rule('b.example'), rule('c.example')];
	down = false;
	h.api.singboxRouterStatus = vi.fn(async () => null);
	h.api.singboxRouterGetSettings = vi.fn(async () => null);
	h.api.singboxRouterStagingStatus = vi.fn(async () => null);
});

describe.each([
	{ name: 'RulesPanel', Panel: RulesPanel, store: singboxRouter, list: 'singboxRouterListRules', del: 'singboxRouterDeleteRule', bulk: 'singboxRouterBulkOutbound' },
	{ name: 'FakeIP RoutesTab', Panel: RoutesTab, store: fakeipConfig, list: 'singboxFakeIPListRules', del: 'singboxFakeIPDeleteRule', bulk: 'singboxFakeIPBulkOutbound' },
])('$name: удаление по устаревшему списку', ({ Panel, store, list, del, bulk }) => {
	it('отказ закрывает вопрос и перечитывает список; соседняя строка цела', async () => {
		h.api[list] = vi.fn(async () => {
			if (down) throw new Error('роутер занят');
			return [...rules];
		});
		h.api[del] = vi.fn(async (i: number) => void rules.splice(i, 1));
		const { container } = render(Panel);
		const shown = () => ['a', 'b', 'c'].filter((x) => container.textContent?.includes(`${x}.example`)).join('');
		const settled = () => waitFor(() => expect(get(store.loading)).toBe(false));
		const removeSecond = async () => {
			await fireEvent.click(container.querySelectorAll('button.danger')[1]);
			await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: m.common_delete() }));
			await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
			await settled();
		};
		await waitFor(() => expect(shown()).toBe('abc'));
		await settled();

		down = true;
		await removeSecond();
		expect(shown()).toBe('abc');

		down = false;
		await removeSecond();
		expect(h.api[del]).toHaveBeenCalledExactlyOnceWith(1, rule('b.example'));
		await waitFor(() => expect(shown()).toBe('ac'));

		await removeSecond();
		expect(h.api[del]).toHaveBeenCalledTimes(2);
		await waitFor(() => expect(shown()).toBe('a'));
	});

	// Мутации: читать номера выделенного внутри editRows; сбрасывать выделение при bulkBusy.
	it('массовая правка во время чтения уходит после него с выбранными номерами', async () => {
		const info = vi.spyOn(notifications, 'info');
		let release = () => {};
		h.api[list] = vi.fn(async () => [...rules]);
		h.api[bulk] = vi.fn(async () => ({ updated: 1 }));
		const { container } = render(Panel);
		await waitFor(() => expect(container.textContent).toContain('c.example'));
		await waitFor(() => expect(get(store.loading)).toBe(false));
		await fireEvent.click(screen.getByRole('button', { name: m.common_select() }));
		await fireEvent.click(container.querySelectorAll('input[type="checkbox"]')[1]);

		h.api[list] = vi.fn(() => new Promise((r) => (release = () => r([...rules]))));
		void store.loadAll();
		await fireEvent.click(screen.getByRole('button', { name: m.common_apply() }));
		expect(h.api[bulk]).not.toHaveBeenCalled();
		// Отметка, добавленная за время ожидания, в уже начатую правку не попадает.
		await fireEvent.click(container.querySelectorAll('input[type="checkbox"]')[2]);
		h.api[list] = vi.fn(async () => [...rules]);
		release();
		await waitFor(() => expect(h.api[bulk]).toHaveBeenCalledExactlyOnceWith([1], expect.any(String), [rule('b.example')]));
		await waitFor(() => expect(get(store.loading)).toBe(false));
		expect(info).not.toHaveBeenCalled();
	});
});
