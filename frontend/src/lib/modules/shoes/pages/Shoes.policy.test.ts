// Режим политики доступа на странице целиком; окружение — в `Shoes.test-helper.ts`.
import { button, chip, flush, h, here, navigate, OFF, open, press, reset, tab } from './Shoes.test-helper';
import { describe, expect, it, vi } from 'vitest';
import { fireEvent, screen } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { shoesState } from '$lib/modules/shoes/fixtures.test-helper';
import { model, rule } from '$lib/modules/shoes/fixtures.test-helper';

reset();

const ON = model({ rules: [rule({ domainSuffixes: ['a.example'] })], policy: { enabled: true, rest: 'direct' } });
const restLink = () => screen.queryByRole('button', { name: m.m_shoes_rule_rest() });
const radio = (name: string) => screen.getByRole<HTMLInputElement>('radio', { name });
const sentRest = () => h.putModel.mock.calls[0][0].policy.rest;

describe('shoes page: access policy', () => {
	it('«Всё остальное» is a link only while the mode is on', async () => {
		await open(OFF, model());
		expect(restLink()).toBeNull();
		expect(screen.getByText(m.m_shoes_rule_rest_usual())).toBeInTheDocument();
	});

	it('its row opens a view with only where to send; «Готово» puts it into the draft and focus is back', async () => {
		await open(OFF, ON);
		await press(m.m_shoes_rule_rest());
		expect(here.search).toBe('?rule=rest');
		expect(screen.queryByRole('textbox', { name: 'Сайт, адрес или подсеть' })).toBeNull();
		await fireEvent.click(radio(m.m_shoes_target_block()));
		await press(m.common_done());
		expect(here.search).toBe('');
		expect(restLink()).toHaveFocus();
		await press(m.common_save());
		expect(sentRest()).toBe('block');
	});

	it('leaving it with another choice asks; «Отмена» asks nothing and changes nothing', async () => {
		await open(OFF, ON);
		await press(m.m_shoes_rule_rest());
		await fireEvent.click(radio(m.m_shoes_target_block()));
		await flush();
		expect(navigate('/engine/shoes?tab=lists')).toBe(true);
		await flush();
		expect(screen.getByRole('dialog')).toBeInTheDocument();
		expect(here.search).toBe('?rule=rest');
	});

	it('the switch is on the settings tab and goes to the draft', async () => {
		await open(shoesState(), model());
		await tab(m.m_shoes_settings_title());
		await fireEvent.click(screen.getByRole('checkbox', { name: m.m_shoes_policy_use() }));
		await flush();
		expect(screen.getByText(m.m_shoes_policy_next())).toBeInTheDocument();
		await press(m.common_save());
		expect(h.putModel.mock.calls[0][0].policy).toEqual({ enabled: true, rest: 'direct' });
	});

	it('a refusal about the rest is told at its row on the rules tab', async () => {
		h.putModel.mockRejectedValue(new ApiError('shoes.invalid_model', 'x', 400, { field: 'policy.rest' }));
		await open(OFF, ON);
		await tab(m.m_shoes_settings_title());
		await fireEvent.click(screen.getByRole('checkbox', { name: m.m_shoes_policy_use() }));
		await press(m.common_save());
		expect(chip(m.m_shoes_rules_title())).toHaveTextContent('!');
		expect(screen.getByText(m.m_shoes_field_target())).toBeInTheDocument();
		expect(button(m.common_save())).toBeInTheDocument();
	});

	it('turning shoes off asks about the devices of the saved mode', async () => {
		vi.stubGlobal('fetch', vi.fn(async (url: string) => new Response(url.endsWith('/router-dns') ? '{"listed":false}' : '[]')));
		await open(shoesState(), ON);
		await fireEvent.click(screen.getByRole('checkbox', { name: m.nav_item_engine() }));
		await flush();
		expect(screen.getByText(m.m_shoes_off_policy())).toBeInTheDocument();
		expect(h.disable).not.toHaveBeenCalled();
		vi.unstubAllGlobals();
	});
});
