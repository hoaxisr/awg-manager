import { beforeEach, describe, expect, it } from 'vitest';
import { get } from 'svelte/store';
import { DEFAULT_ORDER, overviewOrder, readOrder } from './cardOrder';

const KEY = 'awg-manager-overview-order';

beforeEach(() => {
	localStorage.clear();
	overviewOrder.reset();
});

describe('порядок карточек «Обзора»', () => {
	it('нет сохранённого или мусор — порядок по умолчанию', () => {
		expect(readOrder(null)).toEqual(DEFAULT_ORDER);
		expect(readOrder('not json')).toEqual(DEFAULT_ORDER);
		expect(readOrder('{"a":1}')).toEqual(DEFAULT_ORDER);
	});

	it('чужие id выкинуты, недостающие дописаны в порядке по умолчанию', () => {
		expect(readOrder('["traffic","bogus","tunnels","traffic"]')).toEqual(['traffic', 'tunnels', 'system', 'routing']);
	});

	it('«Выше» у первой — без изменений; «Выше» у второй — она первая и сохранена', () => {
		overviewOrder.move('tunnels', -1);
		expect(get(overviewOrder)).toEqual(DEFAULT_ORDER);
		overviewOrder.move('system', -1);
		expect(get(overviewOrder)).toEqual(['system', 'tunnels', 'traffic', 'routing']);
		expect(JSON.parse(localStorage.getItem(KEY)!)).toEqual(['system', 'tunnels', 'traffic', 'routing']);
	});

	it('place ставит карточку перед целью; reset возвращает по умолчанию', () => {
		overviewOrder.place('routing', 'tunnels');
		expect(get(overviewOrder)).toEqual(['routing', 'tunnels', 'system', 'traffic']);
		overviewOrder.place('routing', null);
		expect(get(overviewOrder)).toEqual(['tunnels', 'system', 'traffic', 'routing']);
		overviewOrder.move('routing', -1);
		overviewOrder.reset();
		expect(get(overviewOrder)).toEqual(DEFAULT_ORDER);
	});
});
