import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { m } from '$lib/i18n';
import { group } from './fixtures.test-helper';
import GroupsTab from './GroupsTab.svelte';
import { CHANGED, GroupsStore } from './groups.svelte';

function show(over: Record<string, unknown> = {}, groups = [group('a', { name: 'Видео' }), group('b', { name: 'Игры', enable: false })]) {
	const store = new GroupsStore();
	store.groups = groups;
	const move = vi.spyOn(store, 'move').mockResolvedValue();
	const toggle = vi.spyOn(store, 'toggle').mockResolvedValue();
	render(GroupsTab, { props: { store, on: true, onopen: vi.fn(), ...over } });
	return { store, move, toggle };
}
const button = (name: string) => screen.queryByRole('button', { name });
const arrow = (up: boolean, group: number) =>
	screen.getByRole('button', { name: (up ? m.m_firc_group_up : m.m_firc_group_down)({ group }) });
const toggleOf = (name: string) => screen.getByRole<HTMLInputElement>('checkbox', { name: m.m_firc_group_toggle({ name }) });
const search = async (value: string) => {
	await fireEvent.input(screen.getByRole('searchbox'), { target: { value } });
	await tick();
};
afterEach(cleanup);

describe('закладка «Группы»', () => {
	it('moves and switches a group', async () => {
		const { move, toggle } = show();
		await fireEvent.click(arrow(true, 2));
		expect(move).toHaveBeenCalledWith('b', 0);
		expect(toggleOf('Игры')).not.toBeChecked();
		await fireEvent.click(toggleOf('Игры'));
		expect(toggle).toHaveBeenCalledWith('b', true);
		expect(button(m.m_firc_bulk())).toBeInTheDocument();
		expect(button(m.m_firc_group_add())).toBeInTheDocument();
		expect(button('Видео')).toBeInTheDocument();
	});

	// Мутации: показать кнопки; не закрыть стрелки или выключатель.
	it('read only: nothing to change', () => {
		show({ readonly: true });
		expect(button(m.m_firc_bulk())).toBeNull();
		expect(button(m.m_firc_group_add())).toBeNull();
		expect(arrow(false, 1)).toBeDisabled();
		expect(toggleOf('Видео')).toBeDisabled();
	});

	it('offers nothing that leads nowhere', () => {
		show({ onopen: undefined }, [group('a', { name: 'Видео' })]);
		expect(button('Видео')).toBeNull();
		expect(screen.getByText('Видео')).toBeInTheDocument();
		// Из одной группы выбирать несколько не из чего.
		expect(button(m.m_firc_bulk())).toBeNull();
	});

	// Мутация: переставлять и при поиске.
	it('searching keeps the place and locks the order', async () => {
		show();
		await search('игр');
		expect(screen.queryByText('Видео')).toBeNull();
		expect(arrow(true, 2)).toBeDisabled();
		// Обе строки на месте: стрелки закрыты поиском, а не тем, что двигать некуда.
		await search('и');
		expect(arrow(false, 1)).toBeDisabled();
		await search('ничего такого');
		expect(screen.getByRole('status')).toHaveTextContent(m.m_firc_search_none());
	});

	// Мутации: переставить при выборе; не выпускать галки при поиске; действовать без выбранных.
	it('picks several and acts on them', async () => {
		const { store } = show();
		const bulk = vi.spyOn(store, 'bulk').mockResolvedValue();
		await fireEvent.click(button(m.m_firc_bulk())!);
		expect(button(m.m_firc_bulk_off())).toBeDisabled();
		await search('игр');
		expect(screen.getByRole('checkbox', { name: 'Игры' })).toBeEnabled();
		await fireEvent.click(screen.getByRole('checkbox', { name: 'Игры' }));
		expect(screen.getByRole('group', { name: m.m_firc_bulk_chosen({ count: 1 }) })).toBeInTheDocument();
		await fireEvent.click(button(m.m_firc_bulk_off())!);
		expect(bulk).toHaveBeenCalledOnce();
		await fireEvent.click(button(m.common_delete())!);
		expect(screen.getByRole('dialog')).toHaveTextContent('Игры');
		expect(bulk).toHaveBeenCalledOnce();
		await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: m.common_delete() }));
		expect(bulk).toHaveBeenCalledTimes(2);
		await fireEvent.click(button(m.common_done())!);
		expect(screen.queryByRole('group', { name: m.m_firc_bulk_chosen({ count: 1 }) })).toBeNull();
		// Та же кнопка и открывает, и закрывает.
		await fireEvent.click(button(m.m_firc_bulk())!);
		await fireEvent.click(button(m.m_firc_bulk())!);
		expect(button(m.m_firc_bulk_off())).toBeNull();
	});

	it('empty, off and refused', async () => {
		show({}, []);
		expect(screen.getByText(m.m_firc_groups_none())).toBeInTheDocument();
		cleanup();
		const { store } = show({ on: false });
		store.error = new Error('x');
		await tick();
		expect(screen.getByText(m.m_firc_groups_off())).toBeInTheDocument();
		expect(screen.queryByRole('alert')).toBeNull();
		expect(screen.queryByRole('searchbox')).toBeNull();
		cleanup();
		const refused = show();
		refused.store.actionError = CHANGED;
		await tick();
		expect(screen.getByRole('alert')).toHaveTextContent(m.m_firc_groups_changed());
	});
});
