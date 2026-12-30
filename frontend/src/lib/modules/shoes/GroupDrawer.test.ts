import { m } from '$lib/i18n';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { CoreTunnel, Group } from './api';
import { members, model, proxy, rule } from './fixtures.test-helper';
import { withProxies } from './targets';
import GroupDrawer from './GroupDrawer.svelte';

vi.mock('$lib/components/routing/iconRegistry', async (original) => ({ ...(await original<object>()), loadRegistry: async () => [] }));

const T = (id: string, name: string): CoreTunnel => ({ id, name, enabled: true, state: 'running' });
const TUNNELS = [T('t-1', 'Хельсинки'), T('t-2', 'Франкфурт'), T('t-3', 'Рига')];
const G: Group = { tag: 'g', title: 'Быстрые', kind: 'urlTest', members: members('t-2', 't-1') };

function show(group: Group | null = G, changes: Record<string, unknown> = {}) {
	const calls = { ondone: vi.fn(), onclose: vi.fn(), ondelete: vi.fn() };
	const props = { group, model: model({ groups: [G] }), state: null, tunnels: TUNNELS, ...calls, ...changes };
	return { ...calls, ...render(GroupDrawer, { props }) };
}
const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const press = (name: string) => fireEvent.click(button(name));
const name = () => screen.getByLabelText<HTMLInputElement>('Название');
const order = () => screen.getAllByRole('checkbox').map((x) => (x as HTMLInputElement).labels![0].textContent!.trim());

afterEach(cleanup);

describe('shoes group drawer', () => {
	it('done returns the group with its tag, the ticked tunnels in the shown order and unknown keys', async () => {
		const own = { ...G, future: 7 };
		const { ondone } = show(own);
		expect(order()).toEqual(['Франкфурт', 'Хельсинки', 'Рига']);
		await fireEvent.input(name(), { target: { value: ' Самые быстрые ' } });
		await fireEvent.click(screen.getByLabelText('Рига'));
		await press('Рига: выше');
		await press('Рига: выше');
		await fireEvent.click(screen.getByLabelText('Франкфурт'));
		expect(order()).toEqual(['Рига', 'Франкфурт', 'Хельсинки']);
		await press('Готово');
		expect(ondone.mock.calls).toEqual([[{ ...own, title: 'Самые быстрые', members: members('t-3', 't-1') }]]);
	});

	it('a tunnel is called stopped only when it is', () => {
		const states: CoreTunnel['state'][] = ['running', 'starting', 'error', 'stopped'];
		show(null, { tunnels: states.map((state) => ({ ...T(state, 'WARP'), state })) });
		expect(order()).toEqual(['WARP', 'WARP (подключается)', 'WARP (не работает)', 'WARP (остановлен)']);
	});

	it('the arrow keeps the focus on its tunnel, at the edge — on the other arrow', async () => {
		show();
		await press('Рига: выше');
		expect(document.activeElement).toBe(button('Рига: выше'));
		await press('Рига: выше');
		await vi.waitFor(() => expect(document.activeElement).toBe(button('Рига: ниже')));
	});

	it('a new group needs a name and a tunnel and gets a tag of its own', async () => {
		const { ondone } = show(null);
		expect(document.activeElement).toBe(name());
		expect(button('Готово')).toBeDisabled();
		await fireEvent.blur(name());
		expect(name()).toHaveAccessibleDescription('Название — от 1 до 64 символов');
		await fireEvent.input(name(), { target: { value: 'Видео' } });
		expect(button('Готово')).toBeDisabled();
		await fireEvent.click(screen.getByLabelText('Хельсинки'));
		expect(button('Готово')).toBeEnabled();
		expect(screen.queryByRole('button', { name: 'Удалить' })).toBeNull();
		await press('Готово');
		expect(ondone.mock.calls).toEqual([[{ tag: expect.stringMatching(/^group-/), title: 'Видео', kind: 'selector', members: members('t-1') }]]);
	});

	it('the way it chooses is explained and changed', async () => {
		const { ondone } = show();
		await fireEvent.click(screen.getByLabelText('Как выбирается'));
		await fireEvent.click(screen.getByRole('option', { name: 'Запасной' }));
		expect(screen.getByLabelText('Как выбирается')).toHaveAccessibleDescription(m.m_shoes_kind_fallback_hint());
		await press('Готово');
		expect(ondone.mock.calls[0][0].kind).toBe('fallback');
	});

	it('a group with users cannot be deleted and the users are named', async () => {
		const to = { group: 'g' };
		const { ondelete } = show(G, {
			model: model({ groups: [G], rules: [rule({ target: to }), rule(), rule({ target: to })] }),
		});
		await press('Удалить');
		expect(ondelete).not.toHaveBeenCalled();
		expect(screen.getByRole('status')).toHaveTextContent('Группа выбрана направлением: правила 1, 3. Сначала выберите там другое.');
	});

	it('an unused group is deleted at once', async () => {
		const { ondelete } = show();
		await press('Удалить');
		expect(ondelete).toHaveBeenCalledTimes(1);
	});

	it('closing with something typed asks first; «Отмена» does not', async () => {
		const { onclose } = show();
		await fireEvent.input(name(), { target: { value: 'Другое' } });
		await fireEvent.keyDown(document.body, { key: 'Escape' });
		expect(onclose).not.toHaveBeenCalled();
		await press('Остаться');
		expect([onclose.mock.calls.length, name().value]).toEqual([0, 'Другое']);
		await press('Отмена');
		expect(onclose).toHaveBeenCalledTimes(1);
		cleanup();
		const again = show();
		await fireEvent.keyDown(document.body, { key: 'Escape' });
		expect(again.onclose).toHaveBeenCalledTimes(1);
	});

	const icon = () => document.querySelector('.current [data-icon]')?.getAttribute('data-icon');
	const icons = () => screen.queryAllByRole('button').filter((b) => b.hasAttribute('aria-pressed'));

	it('an icon is found by its name and goes with the group; the rest of the choice stays open', async () => {
		const { ondone } = show();
		expect([icon(), icons().length]).toEqual([undefined, 0]);
		const pick = button('Выбрать значок');
		await fireEvent.click(pick);
		expect(pick).toHaveAttribute('aria-expanded', 'true');
		expect(document.getElementById(pick.getAttribute('aria-controls')!)).toContainElement(screen.getByRole('group', { name: 'Страны' }));
		await fireEvent.input(screen.getByLabelText('Найти значок'), { target: { value: 'soundcloud' } });
		expect(icons()).toHaveLength(1);
		await fireEvent.input(screen.getByLabelText('Найти значок'), { target: { value: 'ютуб' } });
		expect(icons()).toHaveLength(1);
		await fireEvent.click(screen.getByRole('button', { name: 'YouTube (Ютуб)' }));
		expect([icon(), icons()[0].getAttribute('aria-pressed')]).toEqual(['youtube', 'true']);
		await fireEvent.input(screen.getByLabelText('Найти значок'), { target: { value: 'нет такого' } });
		expect(await screen.findByText('Ничего не нашлось')).toBeTruthy();
		await press('Готово');
		expect(ondone.mock.calls).toEqual([[{ ...G, icon: 'youtube' }]]);
	});

	it('an icon this panel does not know is kept; a group without one stays without it', async () => {
		for (const own of [{ ...G, icon: 'from-the-future' }, G]) {
			const { ondone } = show(own);
			await press('Готово');
			expect(ondone.mock.calls).toEqual([[own]]);
			expect('icon' in ondone.mock.calls[0][0]).toBe('icon' in own);
			cleanup();
		}
	});

	it('a chosen icon alone is an edit: closing asks', async () => {
		const { onclose } = show();
		await press('Выбрать значок');
		await fireEvent.click(screen.getByRole('button', { name: 'Германия' }));
		await fireEvent.keyDown(document.body, { key: 'Escape' });
		expect(onclose).not.toHaveBeenCalled();
	});

	// Мутация: участник по ключу всегда туннель → красный.
	it('a proxy stays a member, in its place among the tunnels', async () => {
		const { ondone } = show({ ...G, members: [{ proxy: 'p1' }, ...G.members] }, { tunnels: withProxies(TUNNELS, [proxy({ title: 'Дальний' })]) });
		expect(order()).toEqual(['Дальний', 'Франкфурт', 'Хельсинки', 'Рига']);
		await press('Дальний: ниже');
		await press('Готово');
		expect(ondone.mock.calls[0][0].members).toEqual([{ tunnel: 't-2' }, { proxy: 'p1' }, { tunnel: 't-1' }]);
	});

	it('a tunnel that is gone stays ticked until it is unticked', async () => {
		show({ ...G, members: members('t-9') });
		expect(screen.getByRole('checkbox', { name: /^t-9/ })).toBeChecked();
	});
});
