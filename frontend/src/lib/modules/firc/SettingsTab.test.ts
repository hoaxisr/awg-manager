import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { flush } from '$lib/test-utils/flush';
import { settingsServer, settingsRes } from './fixtures.test-helper';
import { SettingsDraft } from './settingsDraft.svelte';
import SettingsTab from './SettingsTab.svelte';

const h = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn() }));
vi.mock('./api', () => ({ v1: { get: h.get, put: h.put } }));

const server = settingsServer(h, [
	{ id: 'br0', name: 'Домашняя сеть', role: 'lan' },
	{ id: 'br1', role: 'lan' },
	{ id: 'ppp0', role: 'wan' },
]);
afterEach(() => {
	cleanup();
	vi.resetAllMocks();
});

async function show(props: { readonly?: boolean; on?: boolean } = {}) {
	const draft = new SettingsDraft();
	const onrestart = vi.fn();
	render(SettingsTab, { props: { draft, on: true, onrestart, ...props } });
	await flush();
	return { draft, onrestart };
}
const box = (name: string | RegExp) => screen.getByRole<HTMLInputElement>('checkbox', { name });
const input = (name: string) => screen.getByRole<HTMLInputElement>('textbox', { name });
const button = (name: string) => screen.queryByRole('button', { name });
const press = async (el: Element) => {
	await fireEvent.click(el);
	await flush();
};
const type = async (el: Element, value: string) => {
	await fireEvent.input(el, { target: { value } });
	await flush();
};

describe('закладка «Настройки»', () => {
	// Мутации: не переворачивать; предлагать все интерфейсы; подпись срока постоянной строкой.
	it('shows what is saved in plain words', async () => {
		await show();
		expect(box(new RegExp(m.m_firc_set_stats()))).toBeChecked();
		expect(box(new RegExp(m.m_firc_set_aaaa()))).not.toBeChecked();
		expect(box('Домашняя сеть')).toBeChecked();
		expect(box('br1')).not.toBeChecked();
		expect(screen.queryByRole('checkbox', { name: 'ppp0' })).toBeNull();
		expect(screen.getByText(m.m_firc_set_recheck_hint({ period: m.m_firc_set_hours({ count: 6 }) }))).toBeInTheDocument();
		expect(button(m.common_save())).toBeNull();
	});

	it('saves a network and keeps the unticked one in sight', async () => {
		await show();
		await press(box('Домашняя сеть'));
		await press(box('br1'));
		expect(box('Домашняя сеть')).not.toBeChecked();
		await press(button(m.common_save())!);
		expect(h.put).toHaveBeenCalledWith('/system/settings', { settings: { 'app.link': ['br1'] } });
	});

	it('marks the refused field and says which', async () => {
		await show();
		h.put.mockRejectedValue(new ApiError('firc.daemon', '10 to 3600 seconds', 400, { field: 'app.check.interval' }));
		await type(input(m.m_firc_set_check_interval()), '1');
		await press(button(m.common_save())!);
		expect(input(m.m_firc_set_check_interval())).toHaveAttribute('aria-invalid', 'true');
		expect(input(m.m_firc_set_check_timeout())).not.toHaveAttribute('aria-invalid');
		expect(screen.getByRole('alert')).toHaveTextContent(m.m_firc_set_check_interval());
		expect(button(m.common_save())).toBeEnabled();
	});

	// Мутации: «Сохранить» при чужой правке; писать поверх без согласия.
	it('a foreign edit of the same field: writes over it only when agreed', async () => {
		const { draft } = await show();
		await type(input(m.m_firc_set_check_interval()), '45');
		server.now = settingsRes({ 'app.check.interval': 60 });
		await draft.load();
		await flush();
		expect(button(m.common_save())).toBeDisabled();
		await press(button(m.edit_conflict_force())!);
		expect(h.put).not.toHaveBeenCalled();
		await press(within(screen.getByRole('dialog')).getByRole('button', { name: m.edit_conflict_force() }));
		expect(h.put).toHaveBeenCalledExactlyOnceWith('/system/settings', { settings: { 'app.check.interval': 45 } });
	});

	// Мутация: плашка без `pendingRestart`.
	it('offers a restart only while something waits for it', async () => {
		await show();
		expect(screen.queryByText(m.m_firc_set_need_restart())).toBeNull();
		cleanup();
		server.now = settingsRes({}, ['app.link']);
		const { onrestart } = await show();
		await press(button(m.m_firc_restart())!);
		expect(onrestart).toHaveBeenCalledOnce();
		expect(h.put).not.toHaveBeenCalled();
	});

	it('own server: asks for its address and port', async () => {
		await show();
		expect(screen.queryByRole('textbox', { name: m.m_firc_set_upstream_address() })).toBeNull();
		cleanup();
		server.now = settingsRes({ 'app.dnsProxy.upstream.address': '1.1.1.1' });
		await show();
		expect(input(m.m_firc_set_upstream_address())).toHaveValue('1.1.1.1');
	});

	// Мутация: «Готово» не пишет в черновик.
	it('fine tuning goes into the same draft', async () => {
		const { draft } = await show();
		await press(button(m.m_firc_set_fine_web({ port: '8080' }))!);
		await type(input(m.m_firc_set_port()), '8081');
		expect(draft.dirty).toBe(false);
		await press(button(m.common_done())!);
		expect(draft.changed).toEqual({ 'app.httpWeb.host.port': 8081 });
		expect(button(m.m_firc_set_fine_web({ port: '8081' }))).not.toBeNull();
	});

	// Мутации: оставить поля открытыми; оставить «Сохранить».
	it('read only: seen, not changed', async () => {
		server.now = settingsRes({}, ['app.link']);
		const { draft } = await show({ readonly: true });
		expect(box('br1')).toBeDisabled();
		expect(input(m.m_firc_set_check_url())).toBeDisabled();
		draft.set('app.check.interval', '45');
		await flush();
		expect(button(m.common_save())).toBeNull();
		expect(button(m.m_firc_restart())).toBeNull();
		await press(button(m.m_firc_set_fine_web({ port: '8080' }))!);
		expect(button(m.common_done())).toBeDisabled();
	});

	it('routing off: says so and reads nothing', async () => {
		await show({ on: false });
		expect(screen.getByText(m.m_firc_set_off())).toBeInTheDocument();
		expect(h.get).not.toHaveBeenCalled();
	});

	// Мутации: показывать поле без ключа; не показывать с ключом; слать нетронутое и неизвестное.
	it('asks about foreign DNS only when fircd knows of it', async () => {
		await show();
		expect(screen.queryByRole('checkbox', { name: new RegExp(m.m_firc_set_force53()) })).toBeNull();
		expect(screen.queryByRole('textbox', { name: m.m_firc_set_force53_exclude() })).toBeNull();
		cleanup();
		server.now = settingsRes({ 'app.dnsProxy.forceRemap53': false, 'app.dnsProxy.forceRemap53Exclude': [], 'app.future.key': 'x' });
		await show();
		await press(box(new RegExp(m.m_firc_set_force53())));
		await type(input(m.m_firc_set_force53_exclude()), '9.9.9.9\n2620:FE::fe 10.1.0.0/16\n9.9.9.9');
		await press(button(m.common_save())!);
		expect(h.put).toHaveBeenCalledExactlyOnceWith('/system/settings', {
			settings: { 'app.dnsProxy.forceRemap53': true, 'app.dnsProxy.forceRemap53Exclude': ['9.9.9.9', '2620:fe::fe', '10.1.0.0/16'] },
		});
	});
});
