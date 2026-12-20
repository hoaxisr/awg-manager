import { it, expect, vi, afterEach } from 'vitest';
import { render, fireEvent, cleanup, waitFor } from '@testing-library/svelte';
import { flushSync } from 'svelte';
import { api } from '$lib/api/client';
import { locale, m } from '$lib/i18n';
import Modal from './FlowRuleModal.svelte';
import { emptyFilters, patchFilters, hostKey, reconcile } from '$lib/utils/connectionsView';
afterEach(() => {
	cleanup();
	vi.restoreAllMocks();
	locale.set('ru');
});
it('keeps target identity and prevents another write after losing the response', async () => {
	vi.spyOn(api, 'flowGroups').mockResolvedValue([
		{ id: 'one', revision: 'a', interface: ['wg0'], limited: false, name: 'Group', enable: true },
	]);
	const save = vi.spyOn(api, 'addFlowGroup').mockRejectedValue(new Error('network'));
	const onSaving = vi.fn();
	const ui = render(Modal, {
		props: {
			flowId: 'selected',
			engine: 'firc',
			domain: 'EXAMPLE.ORG.',
			mode: '',
			transport: false,
			disabled: false,
			onSaving,
			onclose: vi.fn(),
		},
	});
	await ui.findByText(/Group · wg0/);
	const [scope, dest] = ui.getAllByRole('combobox');
	await fireEvent.change(scope, { target: { value: 'suffix' } });
	await fireEvent.change(dest, { target: { value: 'one' } });
	const button = ui.getByRole('button', { name: m.ip_inspect_quick_add_submit() });
	await fireEvent.click(button);
	await waitFor(() =>
		expect(save).toHaveBeenCalledWith({
			flowId: 'selected',
			group: 'one',
			kind: 'suffix',
			value: 'example.org',
			revision: 'a',
			confirmed: false,
		}),
	);
	expect((button as HTMLButtonElement).disabled).toBe(true);
	expect(onSaving.mock.calls).toEqual([[true], [false]]);
});
it('clears incompatible exits, preserving client and protocol', () => {
	const f = patchFilters(
		{ ...emptyFilters(), proxy: true, clientKey: 'phone', protocol: 'udp', mode: 'http', routeKey: 'sb:any' },
		{ groupId: 'f' },
	);
	expect(f).toMatchObject({
		proxy: false,
		engine: 'firc',
		mode: '',
		clientKey: 'phone',
		protocol: 'udp',
		routeKey: '',
	});
	expect(
		reconcile(f, {
			active: 'singbox',
			configured: 'singbox',
			mode: 'tproxy',
			clash: 'available',
			state: 'active',
			firc: false,
			singbox: true,
			selection: false,
		}),
	).toMatchObject({ engine: '', groupId: '', clientKey: 'phone' });
	expect(hostKey({ domain: 'Example.org.' } as Parameters<typeof hostKey>[0])).toBe('dns:example.org');
});

it('keeps load and submit error messages reactive across locale switches', async () => {
	vi.spyOn(api, 'flowGroups').mockRejectedValueOnce(new Error('offline'));
	const loadUi = render(Modal, {
		props: {
			flowId: 'load-err',
			engine: 'firc',
			domain: 'example.org',
			mode: '',
			transport: false,
			disabled: false,
			onSaving: vi.fn(),
			onclose: vi.fn(),
		},
	});
	const loadAlert = await loadUi.findByRole('alert');
	expect(loadAlert.textContent).toBe('Профиль изменился или недоступен. Откройте форму заново.');
	locale.set('en');
	flushSync();
	expect(loadAlert.textContent).toBe('Profile changed or unavailable. Reopen this form.');
	loadUi.unmount();

	locale.set('ru');
	vi.spyOn(api, 'flowGroups').mockResolvedValueOnce([
		{ id: 'one', revision: 'a', interface: ['wg0'], limited: false, name: 'Group', enable: true },
	]);
	vi.spyOn(api, 'addFlowGroup').mockRejectedValueOnce({
		body: { code: 'FLOW_SHADOW', data: { position: 2, outbound: 'proxy' } },
	});
	const submitUi = render(Modal, {
		props: {
			flowId: 'save-err',
			engine: 'firc',
			domain: 'example.org',
			mode: '',
			transport: false,
			disabled: false,
			onSaving: vi.fn(),
			onclose: vi.fn(),
		},
	});
	await submitUi.findByText(/Group · wg0/);
	const [, dest] = submitUi.getAllByRole('combobox');
	await fireEvent.change(dest, { target: { value: 'one' } });
	await fireEvent.click(submitUi.getByRole('button', { name: m.ip_inspect_quick_add_submit() }));
	const saveAlert = await submitUi.findByRole('alert');
	expect(saveAlert.textContent).toBe('Ранее срабатывает правило #2 → proxy');
	locale.set('en');
	flushSync();
	expect(saveAlert.textContent).toBe('An earlier rule takes priority #2 → proxy');
	submitUi.unmount();
});
