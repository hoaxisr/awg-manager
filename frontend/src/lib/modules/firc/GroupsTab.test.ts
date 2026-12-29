import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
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
	render(GroupsTab, { props: { store, on: true, onopen: vi.fn(), onadd: vi.fn(), onbulk: vi.fn(), ...over } });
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
		show({ onopen: undefined, onadd: undefined, onbulk: undefined });
		expect(button('Видео')).toBeNull();
		expect(screen.getByText('Видео')).toBeInTheDocument();
		expect(button(m.m_firc_bulk())).toBeNull();
		expect(button(m.m_firc_group_add())).toBeNull();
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
