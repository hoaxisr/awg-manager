import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { AutolistStore } from './autolist.svelte';
import type { AutolistState } from './autolistApi';
import { autolistState, candidate, group } from './fixtures.test-helper';
import UnopenedTab from './UnopenedTab.svelte';

const groups = [
	group('g', { name: 'Видео', rules: [{ id: 'r', type: 'namespace', rule: 'd.org', enable: true, autolist: 'd.org' }] }),
];

function show(over: Partial<AutolistState> = {}, props: Record<string, unknown> = {}, enabled = true) {
	const store = new AutolistStore();
	store.state = autolistState({ candidates: [candidate('a.org'), candidate('c.net', { state: 'checking' })], enabled, ...over });
	store.settings = { enabled, mode: 'candidates', group: 'g', exclude: [] };
	const spies = {
		add: vi.spyOn(store, 'add').mockResolvedValue(),
		remove: vi.spyOn(store, 'remove').mockResolvedValue(),
		never: vi.spyOn(store, 'never').mockResolvedValue(),
		probe: vi.spyOn(store, 'probe').mockResolvedValue(),
		setEnabled: vi.spyOn(store, 'setEnabled').mockResolvedValue(),
		recheck: vi.spyOn(store, 'recheck').mockResolvedValue(),
	};
	render(UnopenedTab, { props: { store, groups, on: true, ...props } });
	return { store, ...spies };
}
const addButtons = () => screen.queryAllByRole('button', { name: m.m_firc_un_add() });
const button = (name: string) => screen.queryByRole('button', { name });
const toggle = () => screen.getByRole<HTMLInputElement>('checkbox', { name: m.m_firc_un_search() });
const menu = async (site: string, item: string) => {
	await fireEvent.click(screen.getByRole('button', { name: m.m_firc_un_actions({ site }) }));
	await fireEvent.click(screen.getByRole('menuitem', { name: item }));
};
afterEach(cleanup);

describe('закладка «Не открываются»', () => {
	it('adds, never offers, checks again and removes', async () => {
		const s = show();
		const [first, checking] = addButtons();
		expect(checking).toBeDisabled();
		await fireEvent.click(first);
		expect(s.add).toHaveBeenCalledWith('a.org');
		await menu('a.org', m.m_firc_un_never());
		expect(s.never).toHaveBeenCalledWith('a.org');
		await menu('a.org', m.m_firc_un_probe());
		expect(s.probe).toHaveBeenCalledWith('a.org', 'a.org');
		await fireEvent.click(button(m.m_firc_un_remove())!);
		expect(s.remove).toHaveBeenCalledWith('g', 'r', 'd.org');
		await fireEvent.click(button(m.m_firc_un_recheck())!);
		expect(s.recheck).toHaveBeenCalledOnce();
		await fireEvent.click(toggle());
		expect(s.setEnabled).toHaveBeenCalledWith(false);
	});

	// Мутации: показать кнопки; не закрыть выключатель.
	it('read only: nothing to do', () => {
		show({}, { readonly: true });
		expect(addButtons()).toHaveLength(0);
		expect(button(m.m_firc_un_remove())).toBeNull();
		expect(button(m.m_firc_un_recheck())).toBeNull();
		expect(button(m.m_firc_un_actions({ site: 'a.org' }))).toBeNull();
		expect(toggle()).toBeDisabled();
		expect(screen.getByText('a.org')).toBeInTheDocument();
	});

	it('switched off: says so and keeps what is added', () => {
		show({ candidates: [], running: false }, {}, false);
		expect(screen.getByText(m.m_firc_un_disabled())).toBeInTheDocument();
		expect(screen.queryByText(m.m_firc_un_found())).toBeNull();
		expect(screen.getByText('d.org')).toBeInTheDocument();
		expect(screen.queryByText(m.m_firc_un_not_running())).toBeNull();
	});

	it('empty, not running and refused', async () => {
		const { store } = show({ candidates: [], running: false, whyOff: 'no group' });
		expect(screen.getByText(m.m_firc_un_none())).toBeInTheDocument();
		expect(screen.getByText(m.m_firc_un_not_running())).toBeInTheDocument();
		store.actionError = new ApiError('firc.daemon', 'needs a group', 400);
		await tick();
		expect(screen.getByRole('alert')).toHaveTextContent('needs a group');
	});

	it('routing off: says so', () => {
		show({}, { on: false });
		expect(screen.getByText(m.m_firc_un_off())).toBeInTheDocument();
		expect(screen.queryByRole('checkbox')).toBeNull();
	});
});
