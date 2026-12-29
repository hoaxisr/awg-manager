// Новая группа прямо из выбора направления: в черновик она попадает вместе с тем, из чего создана.
import { button, goTo, h, HOME, open, press, reset, tab } from './page.test-helper';
import { beforeEach, describe, expect, it } from 'vitest';
import { fireEvent, screen, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { Model } from '$lib/modules/shoes';
import { members, model, rule } from '$lib/modules/shoes/fixtures.test-helper';

reset();

const SAVED = model({ rules: [rule({ domainSuffixes: ['a.example'] })] });
const NEW = 'Новая группа…';
beforeEach(() => {
	h.listTunnels.mockResolvedValue([{ id: 't-1', name: 'Хельсинки', enabled: true, state: 'running' }]);
});

const start = () => open(undefined, SAVED);
const radio = (name: string | RegExp) => screen.getByRole<HTMLInputElement>('radio', { name });
const windowTitle = () => screen.queryByRole('dialog', { name: 'Новая группа' });
/** «Отмена» окна: такая же есть и под ним. */
const cancel = async (title: string) => {
	await fireEvent.click(within(screen.getByRole('dialog', { name: title })).getByRole('button', { name: 'Отмена' }));
	await new Promise((r) => setTimeout(r));
};
/** Название и участник, «Готово» окна группы. */
async function fill(title = 'Быстрые') {
	await fireEvent.input(screen.getByRole('textbox', { name: 'Название' }), { target: { value: title } });
	await fireEvent.click(screen.getByRole('checkbox', { name: 'Хельсинки' }));
	await fireEvent.click(screen.getAllByRole('button', { name: 'Готово' }).at(-1)!);
	await new Promise((r) => setTimeout(r));
}
/** Что на самом деле в черновике: уходит по «Сохранить». */
async function saved(): Promise<Model> {
	await press('Сохранить');
	return h.putModel.mock.calls.at(-1)![0] as Model;
}
const groupsOf = (x: Model) => x.groups.map((g) => [g.title, g.members]);
const fromRule = async () => {
	await start();
	await press('Добавить правило');
	await fireEvent.click(screen.getByRole('checkbox', { name: 'YouTube' }));
	await press(NEW);
};

describe('a group made from the choice of a direction', () => {
	// Мутации: созданная не выбирается; не кладётся в черновик; уход в окно сбрасывает отмеченное → красный.
	it('is chosen in the rule and comes to the draft with it', async () => {
		await fromRule();
		expect(windowTitle()).not.toBeNull();
		await fill();
		expect(windowTitle()).toBeNull();
		expect(radio('Быстрые').checked).toBe(true);
		expect(screen.getByRole<HTMLInputElement>('checkbox', { name: 'YouTube' }).checked).toBe(true);
		await press('Готово');
		const sent = await saved();
		expect(groupsOf(sent)).toEqual([['Быстрые', members('t-1')]]);
		expect(sent.rules[1].target).toEqual({ group: sent.groups[0].tag });
	});

	// Мутация: «Отмена» окна выбирает что-то или кладёт группу → красный.
	it('a cancelled window leaves the choice and the draft as they were', async () => {
		await start();
		await press('Добавить правило');
		await fireEvent.click(radio('Напрямую'));
		await press(NEW);
		await cancel('Новая группа');
		// Окно закрыто, правило открыто.
		expect([windowTitle(), radio('Напрямую').checked]).toEqual([null, true]);
		expect(button('Сохранить')).toBeNull();
	});

	// Мутация: `onnewgroup` правила не запоминает черновик → красный.
	it('does not outlive the cancelled rule', async () => {
		await fromRule();
		await fill();
		await press('Отмена');
		expect(button('Сохранить')).toBeNull();
		await tab('Группы');
		expect(button('Изменить группу «Быстрые»')).toBeNull();
	});

	// Мутация: «Всё остальное» не получает созданную, или она уходит вместе с окном → красный.
	it('from «Всё остальное» it is chosen there and stays an ordinary unsaved edit', async () => {
		await start();
		const rest = () => screen.getByRole('button', { name: new RegExp(`^${m.m_shoes_rule_rest()}:`) });
		await fireEvent.click(rest());
		await fireEvent.click(screen.getByRole('option', { name: new RegExp(NEW) }));
		await fill();
		expect(rest()).toHaveTextContent('Быстрые');
		const sent = await saved();
		expect(sent.fallback).toEqual({ group: sent.groups[0].tag });
	});

	const fromSets = async () => {
		await start();
		await tab('Списки');
		await press('Добавить из готовых');
		await fireEvent.click(screen.getByLabelText('Telegram'));
		await fireEvent.click(screen.getByRole('button', { name: m.m_shoes_rule_target() }));
		await fireEvent.click(screen.getByRole('option', { name: new RegExp(NEW) }));
		await fill();
	};

	// Мутации: окно наборов не выбирает созданную; применение отменяет группу → красный.
	it('from the ready sets it is chosen there and goes with the applied sets', async () => {
		await fromSets();
		expect(screen.getByRole('button', { name: m.m_shoes_rule_target() })).toHaveTextContent('Быстрые');
		expect(screen.getByLabelText<HTMLInputElement>('Telegram').checked).toBe(true);
		await press('Добавить');
		// Применённое не уходит с отменённым после правилом.
		await tab('Правила');
		await press('Добавить правило');
		await press('Отмена');
		const sent = await saved();
		expect(groupsOf(sent)).toEqual([['Быстрые', members('t-1')]]);
		expect(sent.rules.at(-1)!.target).toEqual({ group: sent.groups[0].tag });
	});

	// Мутация: закрытие окна наборов без применения оставляет группу → красный.
	it('the ready sets closed without applying take it along', async () => {
		await fromSets();
		await cancel(m.m_shoes_sets_title());
		expect(screen.queryByRole('dialog')).toBeNull();
		expect(button('Сохранить')).toBeNull();
	});

	// Мутация: снятая страница не отменяет добавленное окном наборов → красный.
	it('a page taken away with the ready sets open does not keep it', async () => {
		const { unmount } = await start();
		await tab('Списки');
		await press('Добавить из готовых');
		await fireEvent.click(screen.getByLabelText('Telegram'));
		await fireEvent.click(screen.getByRole('button', { name: m.m_shoes_rule_target() }));
		await fireEvent.click(screen.getByRole('option', { name: new RegExp(NEW) }));
		await fill();
		unmount();
		goTo(HOME);
		await start();
		expect(button('Сохранить')).toBeNull();
	});

	// Мутации: фокус не возвращается к выбору; Escape закрывает и нижнее окно → красный.
	it('Escape closes only the top window and focus returns to the choice', async () => {
		await start();
		await tab('Списки');
		await press('Добавить из готовых');
		await fireEvent.click(screen.getByLabelText('Telegram'));
		const trigger = screen.getByRole('button', { name: m.m_shoes_rule_target() });
		await fireEvent.click(trigger);
		await fireEvent.click(screen.getByRole('option', { name: new RegExp(NEW) }));
		await new Promise((r) => setTimeout(r));
		await fireEvent.keyDown(document.activeElement!, { key: 'Escape' });
		await new Promise((r) => setTimeout(r));
		expect(windowTitle()).toBeNull();
		expect(screen.getByRole('dialog', { name: m.m_shoes_sets_title() })).toBeInTheDocument();
		expect(document.activeElement).toBe(trigger);
	});

	// Мутация: «Новая группа…» только при совпадении поиска или при имеющихся группах → красный.
	it('the action is there without groups and whatever is searched for', async () => {
		h.listTunnels.mockResolvedValue(Array.from({ length: 9 }, (_, i) => ({ id: `t-${i}`, name: `Туннель ${i}`, enabled: true, state: 'running' })));
		await start();
		await press('Добавить правило');
		expect(button(NEW)).not.toBeNull();
		await fireEvent.input(screen.getByRole('searchbox'), { target: { value: 'нет такого' } });
		expect(button(NEW)).not.toBeNull();
		expect(screen.getByText(m.common_nothing_found())).toBeInTheDocument();
	});

	// Мутация: ссылка туннеля из окна группы без туннелей заводит в тупик (окно не закрыть) → красный.
	it('without tunnels the window says where to make one and can be closed', async () => {
		h.listTunnels.mockResolvedValue([]);
		await start();
		await press('Добавить правило');
		await press(NEW);
		expect(within(windowTitle()!).getByRole('link', { name: m.m_shoes_tunnel_create() })).toBeInTheDocument();
		await cancel('Новая группа');
		expect(windowTitle()).toBeNull();
	});
});
