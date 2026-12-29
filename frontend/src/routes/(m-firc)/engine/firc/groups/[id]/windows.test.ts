// Окна на странице группы: всё правит черновик.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { describe, expect, it, vi } from 'vitest';
import { fireEvent, screen, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { flush, rule } from '$lib/modules/firc/fixtures.test-helper';
import { button, card, choose, groupPage, h, listMenu, press, save } from '$lib/modules/firc/groupPage.test-helper';
import Page from './+page.svelte';

vi.mock('$lib/modules/firc/api', async (orig) => (await import('$lib/modules/firc/groupPage.test-helper')).apiMock(orig));
vi.mock('$lib/api/tunnels', async () => (await import('$lib/modules/firc/groupPage.test-helper')).tunnelsMock);
vi.mock('$app/navigation', async () => (await import('$lib/modules/firc/groupPage.test-helper')).navigationMock);
vi.mock('$app/stores', async () => (await import('$lib/modules/firc/groupPage.test-helper')).storesMock());

const { open } = groupPage(Page);

describe('окна страницы группы FIRC', () => {
	it('edits a rule in its window', async () => {
		await open();
		await press(button('10.0.0.0/8'));
		await choose(m.m_firc_rule_proto(), 'TCP');
		await fireEvent.input(screen.getByLabelText(m.m_firc_rule_ports()), { target: { value: '443, 80' } });
		await press(button(m.common_done()));
		expect(card(m.m_firc_card_rules())).toHaveTextContent('Адреса, TCP 443,80');
		await save();
		expect(h.put.mock.calls[0][1].rules[1]).toEqual({ id: '10.0.0.0/8', type: 'subnet', rule: '10.0.0.0/8', enable: true, proto: 'tcp', ports: '443,80' });
	});

	// Мутации: писать окном своим запросом; потерять прежние списки и правила; показать адрес.
	it('everything from the windows waits for «Save»', async () => {
		await open();
		const done = (name: string = m.common_done()) => press(within(screen.getByRole('dialog')).getByRole('button', { name }));
		const type = async (label: string, value: string) => {
			await fireEvent.input(screen.getByLabelText(label), { target: { value } });
			await flush();
		};

		await press(button(m.m_firc_name_icon()));
		await type(m.m_firc_new_name(), ' Кино ');
		await press(button(m.icon_pick()));
		await press(button(m.icon_game()));
		await done();

		await press(button(m.common_add()));
		await type(m.m_firc_lines_label(), 'new.example\nytimg.com');
		await done(m.m_firc_add_count({ count: 1 }));

		await press(button(m.m_firc_list_add()));
		await press(button(m.m_firc_list_by_url()));
		await type(m.m_firc_list_url(), 'https://x.example/geosite-youtube.srs');
		expect(screen.getByText(m.m_firc_list_url_known())).toBeInTheDocument();
		await type(m.m_firc_list_url(), 'https://y.example/own.txt?key=SECRET');
		await done(m.common_add());
		expect(card(m.m_firc_card_lists())).toHaveTextContent('own.txt');
		expect(document.body).not.toHaveTextContent('SECRET');

		await press((await listMenu())(m.common_edit()));
		await choose(m.m_firc_list_interval(), m.m_firc_list_manual());
		await choose(m.m_firc_list_via(), m.m_firc_list_via_group());
		await done();

		await press(button(m.common_edit()));
		await press(screen.getByRole('button', { name: m.audience_except() }));
		await press(screen.getByRole('checkbox', { name: 'Телевизор' }));
		await done();

		expect(h.put).not.toHaveBeenCalled();
		expect(h.post).not.toHaveBeenCalled();
		await save();
		expect(h.put).toHaveBeenCalledOnce();
		const body = h.put.mock.calls[0][1];
		expect(body).toMatchObject({ name: 'Кино', icon: 'game', devices: { allow: [], deny: ['10.0.0.2'] } });
		expect(body.rules.map((r: { rule: string }) => r.rule)).toEqual(['ytimg.com', '10.0.0.0/8', 'new.example']);
		expect(body.lists).toEqual([
			{ id: 'l1', url: 'https://x.example/geosite-youtube.srs', interval: 0, fetchVia: 'group' },
			{ id: expect.stringMatching(/^[0-9a-f]{8}$/), url: 'https://y.example/own.txt?key=SECRET', interval: 86400, fetchVia: 'wan' },
		]);
	});

	// Мутации: «Готово» без перемен делает группу изменённой и стирает исключения.
	it('«Done» with nothing changed changes nothing', async () => {
		await open({ devices: { allow: ['10.0.0.2'], deny: ['10.0.0.3'] } });
		await press(button(m.common_edit()));
		await press(within(screen.getByRole('dialog')).getByRole('button', { name: m.common_done() }));
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(button(m.common_save())).toBeNull();
	});
});
