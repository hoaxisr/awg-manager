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
	{ name: 'RulesPanel', Panel: RulesPanel, store: singboxRouter, list: 'singboxRouterListRules', del: 'singboxRouterDeleteRule' },
	{ name: 'FakeIP RoutesTab', Panel: RoutesTab, store: fakeipConfig, list: 'singboxFakeIPListRules', del: 'singboxFakeIPDeleteRule' },
])('$name: удаление по устаревшему списку', ({ Panel, store, list, del }) => {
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
});
