// То же, что ExpertPanel.test.ts, для списков правил обычного режима и FakeIP: настоящие
// стор и панель. Окно удаления помнит номер строки, поэтому отказ его закрывает.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/svelte';

const h = vi.hoisted(() => {
	const fns: Record<string, ReturnType<typeof vi.fn<(...args: never[]) => unknown>>> = {};
	return { api: new Proxy(fns, { get: (t, name: string) => (t[name] ??= vi.fn(async () => [])) }) };
});
vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
const wizard = vi.hoisted(() => ({ submitWizardEdit: vi.fn(async () => {}) }));
vi.mock('./addWizardActions', async (actual) => ({ ...(await actual<object>()), ...wizard }));
const dnsInfra = vi.hoisted(() => ({ ensureTunnelDnsInfra: vi.fn(async () => {}), syncTunnelDnsRule: vi.fn(async () => {}) }));
vi.mock('./emptyStateActions', async (actual) => ({ ...(await actual<object>()), ...dnsInfra }));
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });

import { get } from 'svelte/store';
import { m } from '$lib/i18n';
import DnsTab from '$lib/components/fakeip/dns/DnsTab.svelte';
import AddWizardPanel from './AddWizardPanel.svelte';
import ExpertPanel from './ExpertPanel.svelte';
import { closeAddWizard, openEditWizard } from './addWizardStore';
import { setMode } from './modeStore';
import { notifications } from '$lib/stores/notifications';
import { fakeipConfig } from '$lib/stores/fakeipConfig';
import { singboxRouter } from '$lib/stores/singboxRouter';
import RoutesTab from '$lib/components/fakeip/routes/RoutesTab.svelte';
import RulesPanel from './RulesPanel.svelte';

const rule = (domain: string) => ({ domain_suffix: [domain], action: 'route' as const, outbound: 'direct' });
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

	// Мутации: читать номера выделенного внутри editRows; выкладывать чтение, пока правка ждёт.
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

/** Следующее чтение списка зависает, пока не вызвать ответ. */
function holdNextRead(list: string): () => void {
	const answer = h.api[list];
	let release = () => {};
	h.api[list] = vi.fn(() => new Promise((r) => (release = () => r(answer()))));
	return () => {
		h.api[list] = answer;
		release();
	};
}

describe.each([
	{ name: 'ExpertPanel', Panel: ExpertPanel, store: singboxRouter, ns: 'singboxRouter' },
	{ name: 'FakeIP DnsTab', Panel: DnsTab, store: fakeipConfig, ns: 'singboxFakeIP' },
])('$name: окно DNS-правила закрыли, пока правка ждёт чтения', ({ Panel, store, ns }) => {
	// Мутация: читать правку из состояния окна уже после ожидания.
	it('правка уходит с тем правилом, с которым окно открыли', async () => {
		const seen = { domain_suffix: ['a.example'], action: 'route', server: 'dns-1' };
		h.api.singboxRouterGetDNSGlobals = vi.fn(async () => ({ final: '', strategy: '' }));
		h.api.singboxFakeIPGetDNSGlobals = vi.fn(async () => ({ final: '', strategy: '' }));
		h.api.singboxRouterGetDNSChainPreset = vi.fn(async () => ({ mode: '' }));
		h.api.listSingboxInbounds = vi.fn(async () => ({ inbounds: [], warnings: [] }));
		h.api[`${ns}ListRules`] = vi.fn(async () => []);
		h.api[`${ns}ListDNSServers`] = vi.fn(async () => [{ tag: 'dns-1', type: 'udp', server: '192.0.2.53' }]);
		h.api[`${ns}ListDNSRules`] = vi.fn(async () => [seen]);
		h.api[`${ns}UpdateDNSRule`] = vi.fn(async () => {});
		render(Panel);
		void store.loadAll();
		await waitFor(() => expect(get(store.dnsRules)).toEqual([seen]));
		await waitFor(() => expect(get(store.loading)).toBe(false));
		await fireEvent.click((await screen.findAllByLabelText(m.sb_router_dns_rule_edit_aria({ n: 1 })))[0]);
		const dialog = screen.getByRole('dialog');

		const release = holdNextRead(`${ns}ListRules`);
		void store.loadAll();
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_save() }));
		await fireEvent.click(within(dialog).getByRole('button', { name: m.common_cancel() }));
		expect(h.api[`${ns}UpdateDNSRule`]).not.toHaveBeenCalled();
		release();
		await waitFor(() => expect(h.api[`${ns}UpdateDNSRule`]).toHaveBeenCalledExactlyOnceWith(0, expect.objectContaining(seen), seen));
	});
});

// Мутации: собирать выбор внутри editRows; выход для DNS читать после записи правила.
it('мастер закрыли, пока правка ждёт чтения, — уходит то, что выбрали', async () => {
	h.api.singboxRouterListRules = vi.fn(async () => [...rules]);
	setMode('beginner');
	openEditWizard(1, rule('b.example'), {
		editMode: 'inline', rulesList: 'b.example', outboundCategory: 'tunnel', tunnelTags: ['vpn-1'],
	});
	render(AddWizardPanel);
	await waitFor(() => expect(get(singboxRouter.loading)).toBe(false));

	const release = holdNextRead('singboxRouterListRules');
	void singboxRouter.loadAll();
	await fireEvent.click(screen.getAllByRole('button', { name: m.sb_router_wizard_save_changes() })[0]);
	closeAddWizard();
	expect(wizard.submitWizardEdit).not.toHaveBeenCalled();
	release();
	await waitFor(() =>
		expect(wizard.submitWizardEdit).toHaveBeenCalledExactlyOnceWith(
			expect.objectContaining({
				ruleIndex: 1, expectedRule: rule('b.example'), editMode: 'inline',
				customFields: { rulesList: 'b.example' }, outboundCategory: 'tunnel', tunnelTags: ['vpn-1'],
			}),
		),
	);
	await waitFor(() => expect(dnsInfra.ensureTunnelDnsInfra).toHaveBeenCalledWith('vpn-1'));
});
