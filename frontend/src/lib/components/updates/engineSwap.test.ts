// Замена движка на экране: пометка в наборе, подтверждение, что уходит ядру, и что сказано после.
import { fireEvent, render, screen, within } from '@testing-library/svelte';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { CatalogView, ModuleRow } from '$lib/api/coreModules';
import { both, catalog, engineEntry, engineRow, entry, pending, row, SHA, single } from './fixtures.test-helper';

const api = vi.hoisted(() => ({ listModules: vi.fn(), getCatalog: vi.fn(), applySet: vi.fn(), confirmThirdParty: vi.fn(), uninstallModule: vi.fn() }));
vi.mock('$lib/api/coreModules', async (real) => ({ ...(await real()), ...api }));

import ComponentSetModal from './ComponentSetModal.svelte';
import ComponentsSection from './ComponentsSection.svelte';
import { ComponentsState } from './componentsState.svelte';

const FIRC = 'Маршрутизация и прокси (FIRC)';
const SHOES = 'Маршрутизация и прокси (Shoes)';
const firc = engineRow('firc', FIRC);
const shoes = engineRow('shoes', SHOES);
const tg = row('tg', { title: both('Телеграм') });
const settled = () => new Promise((r) => setTimeout(r));

function answer(list: ModuleRow[], over: Partial<CatalogView> = {}) {
	api.listModules.mockResolvedValue(list);
	api.getCatalog.mockResolvedValue(
		catalog({ modules: [engineEntry('firc', FIRC), engineEntry('shoes', SHOES), entry('tg', { title: both('Телеграм') })], ...over }),
	);
}

async function show(list: ModuleRow[], over: Partial<CatalogView> = {}) {
	answer(list, over);
	const state = new ComponentsState();
	await state.reload();
	const onclose = vi.fn();
	render(ComponentSetModal, { props: { state, onclose } });
	return { state, onclose };
}

const tick = (name: string) => fireEvent.click(screen.getByRole('checkbox', { name }));
const press = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
const asked = () => screen.queryByRole('dialog', { name: 'Заменить компонент маршрутизации?' });
const points = () => within(asked()!).getAllByRole('listitem').map((li) => li.textContent);
const RULES = (name: string) => `Правила не переносятся: в новом компоненте их нужно задать заново. Настройки «${name}» сохранятся.`;
const TRAFFIC = 'Пока вы не включите новый компонент, трафик идёт напрямую.';
const OFF = 'Если FIRC включён через AWG Manager, он выключится. Его пакет и правила останутся на роутере.';

beforeEach(() => {
	Element.prototype.scrollIntoView = () => {};
	api.applySet.mockResolvedValue({ id: 1 });
	api.confirmThirdParty.mockResolvedValue(undefined);
});
afterEach(() => Object.values(api).forEach((fn) => fn.mockReset()));

it('a ticked engine marks the installed one and asks before replacing', async () => {
	const { state, onclose } = await show([firc]);
	await tick(SHOES);
	expect(screen.getByText('Будет удалён')).toBeTruthy();
	expect(screen.getByText(`Заменит «${FIRC}». Настройки сохранятся.`)).toBeTruthy();
	// Заменяемому выбирать нечего.
	expect(screen.queryByRole('checkbox', { name: 'Удалить вместе с настройками' })).toBeNull();
	await press('Применить');
	expect(api.applySet).not.toHaveBeenCalled();
	expect(within(asked()!).getByText(`Компонент «${FIRC}» будет удалён, вместо него установится «${SHOES}».`)).toBeTruthy();
	expect(points()).toEqual([RULES(FIRC), TRAFFIC, OFF]);
	await press('Заменить');
	expect(api.applySet).toHaveBeenCalledExactlyOnceWith(['shoes'], [{ name: 'firc', settings: 'keep' }]);
	await settled();
	expect(onclose).toHaveBeenCalledOnce();
	expect([asked(), state.swap]).toEqual([null, { old: 'firc', next: 'shoes' }]);
});

it('erasing settings does not touch the replaced engine', async () => {
	await show([shoes, tg], { freeBytes: 1099 });
	await tick(FIRC);
	await tick('Телеграм');
	await tick('Удалить вместе с настройками');
	await press('Применить');
	expect(points()).toEqual([RULES(SHOES), TRAFFIC, `Для двух компонентов маршрутизации мало места: «${SHOES}» удалится до загрузки нового.`]);
	await press('Заменить');
	expect(api.applySet).toHaveBeenCalledExactlyOnceWith(['firc'], [
		{ name: 'shoes', settings: 'keep' },
		{ name: 'tg', settings: 'delete' },
	]);
});

it('a set without a replacement is not asked about', async () => {
	await show([tg]);
	await tick(SHOES);
	await press('Применить');
	expect([asked(), api.applySet.mock.calls]).toEqual([null, [[['shoes'], []]]]);
});

it('a third-party engine asks the same and names whom it replaces', async () => {
	const foo = pending({ exclusive: { group: 'routing', locks: [] } });
	const { state } = await show([firc], { pending: foo });
	await press('Установить');
	expect(api.confirmThirdParty).not.toHaveBeenCalled();
	expect(within(asked()!).getByText(`Компонент «${FIRC}» будет удалён, вместо него установится «Foo».`)).toBeTruthy();
	expect(points()).toEqual([RULES(FIRC), TRAFFIC, OFF]);
	await press('Заменить');
	await settled();
	expect(api.confirmThirdParty).toHaveBeenCalledExactlyOnceWith(SHA, 'firc');
	expect(state.swap).toEqual({ old: 'firc', next: 'x-foo' });
});

// Страница открыта заново: о замене она знает только от ядра.
it('retry of either half repeats the replacement, a forced removal does not', async () => {
	const failed = { message: 'x', code: 'conflict' };
	answer([firc], {
		errors: {
			firc: { ...failed, kind: 'uninstall', force: true, settings: 'keep', details: { replacedBy: 'shoes' } },
			shoes: { ...failed, kind: 'install', details: { occupied: 'firc' } },
		},
	});
	const state = new ComponentsState();
	await state.reload();
	render(ComponentsSection, { props: { state, onpick: vi.fn() } });
	for (const half of [0, 1]) {
		state.swap = null;
		await fireEvent.click(screen.getAllByRole('button', { name: 'Повторить' })[half]);
		await settled();
		expect(api.applySet).toHaveBeenCalledExactlyOnceWith(['shoes'], [{ name: 'firc', settings: 'keep' }]);
		expect(state.swap).toEqual({ old: 'firc', next: 'shoes' });
		api.applySet.mockClear();
	}
	await press('Удалить всё равно');
	await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Удалить всё равно' }));
	expect([api.uninstallModule.mock.calls, api.applySet.mock.calls]).toEqual([[['firc', 'keep', true]], []]);
});

it('after the replacement says that FIRC is off and how to turn it on', async () => {
	const told = () => screen.queryByText('Компонент FIRC удалён') !== null;
	answer([firc], { operation: single('shoes', 'install') });
	const state = new ComponentsState();
	state.swap = { old: 'firc', next: 'shoes' };
	await state.reload();
	render(ComponentsSection, { props: { state, onpick: vi.fn() } });
	const at = async (list: ModuleRow[], over: Partial<CatalogView> = {}) => {
		answer(list, over);
		await state.reload();
		await settled();
		return told();
	};
	// Идёт; не вышло; прежний снят, а новый не встал.
	expect([told(), await at([firc]), await at([])]).toEqual([false, false, false]);
	expect(await at([shoes], { operation: single('tg', 'install') })).toBe(false);
	expect(await at([shoes])).toBe(true);
	expect(screen.getByText('rm /opt/etc/firc/disabled && /opt/etc/init.d/S99firc start')).toBeTruthy();
	await press('Скрыть');
	expect(told()).toBe(false);
	state.swap = { old: 'shoes', next: 'firc' };
	expect(await at([firc])).toBe(false);
});
