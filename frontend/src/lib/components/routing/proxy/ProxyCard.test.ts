import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import ProxyCard from './ProxyCard.svelte';

function show(changes: Record<string, unknown> = {}) {
	const ontoggle = vi.fn();
	const onrestart = vi.fn();
	const onremove = vi.fn();
	const check = vi.fn();
	render(ProxyCard, {
		props: {
			icon: 'layers',
			title: 'Sub',
			note: 'kind',
			badge: { state: 'ok', text: 'Working' },
			enabled: true,
			usedBy: [{ title: 'Group', href: '/g/1', icon: 'youtube' }],
			actions: [{ label: 'Check', onclick: check }],
			ontoggle,
			onrestart,
			onremove,
			...changes,
		},
	});
	return { ontoggle, onrestart, onremove, check };
}
const menu = () => fireEvent.click(screen.getByRole('button', { name: m.m_proxy_menu({ name: 'Sub' }) }));
const toggle = () => screen.getByRole('checkbox', { name: m.m_proxy_toggle({ name: 'Sub' }) });
afterEach(cleanup);

describe('карточка прокси', () => {
	// Мутации: не рисовать плашку или «Где используется»; ссылка без адреса.
	it('shows the state, where it is used and actions; the title is a link only with an address', async () => {
		const spies = show();
		expect(screen.getByText('Working')).toBeInTheDocument();
		expect(screen.getByText(m.m_proxy_used_by())).toBeInTheDocument();
		expect(screen.getByRole('link', { name: 'Group' })).toHaveAttribute('href', '/g/1');
		expect(screen.getByText('Sub').closest('a')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Check' }));
		expect(spies.check).toHaveBeenCalledOnce();
		cleanup();
		show({ href: '/p/1', usedBy: [], actions: [] });
		expect(screen.getByRole('link', { name: 'Sub' })).toHaveAttribute('href', '/p/1');
		expect(screen.queryByText(m.m_proxy_used_by())).toBeNull();
	});

	// Мутации: выключатель не зовёт; пункты меню зовут не то.
	it('tells the owner what was asked', async () => {
		const spies = show();
		await fireEvent.click(toggle());
		expect(spies.ontoggle).toHaveBeenCalledExactlyOnceWith(false);
		await menu();
		await fireEvent.click(screen.getByRole('menuitem', { name: m.m_proxy_restart() }));
		await menu();
		await fireEvent.click(screen.getByRole('menuitem', { name: m.common_delete() }));
		expect(spies.onrestart).toHaveBeenCalledOnce();
		expect(spies.onremove).toHaveBeenCalledOnce();
	});

	// Мутации: не блокировать выключатель; оставить меню у «только чтение»; перезапуск выключенного.
	it('keeps still when locked, busy or off', async () => {
		show({ locked: true });
		expect(toggle()).toBeDisabled();
		expect(screen.queryByRole('button', { name: m.m_proxy_menu({ name: 'Sub' }) })).toBeNull();
		cleanup();
		show({ busy: true });
		expect(toggle()).toBeDisabled();
		cleanup();
		show({ enabled: false });
		await menu();
		expect(screen.getByRole('menuitem', { name: m.m_proxy_restart() })).toBeDisabled();
		cleanup();
		show({ onrestart: undefined });
		await menu();
		expect(screen.queryByRole('menuitem', { name: m.m_proxy_restart() })).toBeNull();
	});
});
