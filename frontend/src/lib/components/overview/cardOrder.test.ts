import { beforeEach, describe, expect, it } from 'vitest';
import { get } from 'svelte/store';
import { DEFAULT_COLUMNS, overviewOrder, readOrder } from './cardOrder';

const KEY = 'awg-manager-overview-order';

beforeEach(() => {
	localStorage.clear();
	overviewOrder.reset();
});

describe('порядок карточек «Обзора»: две колонки', () => {
	it('по умолчанию: слева Туннели и Трафик, справа Система и Маршрутизация', () => {
		expect(DEFAULT_COLUMNS).toEqual({ left: ['tunnels', 'traffic'], right: ['system', 'routing'] });
	});

	it('нет сохранённого или мусор — порядок по умолчанию', () => {
		expect(readOrder(null)).toEqual(DEFAULT_COLUMNS);
		expect(readOrder('not json')).toEqual(DEFAULT_COLUMNS);
		expect(readOrder('{"a":1}')).toEqual(DEFAULT_COLUMNS);
		expect(readOrder('42')).toEqual(DEFAULT_COLUMNS);
	});

	it('миграция линейного порядка: чётные индексы влево, нечётные вправо', () => {
		expect(readOrder('["routing","traffic","system","tunnels"]')).toEqual({ left: ['routing', 'system'], right: ['traffic', 'tunnels'] });
	});

	it('миграция: чужие и повторы выкинуты, недостающие — в конец левой', () => {
		expect(readOrder('["traffic","bogus","tunnels","traffic"]')).toEqual({ left: ['traffic', 'system', 'routing'], right: ['tunnels'] });
	});

	it('колонки: чужие и повторы выкинуты, недостающие — в конец левой', () => {
		expect(readOrder('{"left":["system","x","system"],"right":["system","routing",5]}')).toEqual({
			left: ['system', 'tunnels', 'traffic'],
			right: ['routing'],
		});
		expect(readOrder('{"left":[],"right":["tunnels","system","traffic","routing"]}')).toEqual({
			left: [],
			right: ['tunnels', 'system', 'traffic', 'routing'],
		});
	});

	it('↑/↓ внутри колонки; у края — без изменений; сохраняется', () => {
		overviewOrder.move('tunnels', 'up');
		expect(get(overviewOrder)).toEqual(DEFAULT_COLUMNS);
		overviewOrder.move('tunnels', 'down');
		expect(get(overviewOrder)).toEqual({ left: ['traffic', 'tunnels'], right: ['system', 'routing'] });
		overviewOrder.move('tunnels', 'down');
		expect(get(overviewOrder).left).toEqual(['traffic', 'tunnels']);
		expect(JSON.parse(localStorage.getItem(KEY)!)).toEqual({ left: ['traffic', 'tunnels'], right: ['system', 'routing'] });
	});

	it('телефон (одна колонка): ↓ у последней левой — в начало правой, ↑ у первой правой — в конец левой', () => {
		overviewOrder.move('traffic', 'down', true);
		expect(get(overviewOrder)).toEqual({ left: ['tunnels'], right: ['traffic', 'system', 'routing'] });
		overviewOrder.move('traffic', 'up', true);
		expect(get(overviewOrder)).toEqual(DEFAULT_COLUMNS);
		overviewOrder.move('tunnels', 'down', true);
		expect(get(overviewOrder)).toEqual({ left: ['traffic', 'tunnels'], right: ['system', 'routing'] });
		overviewOrder.move('tunnels', 'up', true);
		overviewOrder.move('tunnels', 'up', true);
		expect(get(overviewOrder)).toEqual(DEFAULT_COLUMNS);
		overviewOrder.move('routing', 'down', true);
		expect(get(overviewOrder)).toEqual(DEFAULT_COLUMNS);
	});

	it('←/→ — в соседнюю колонку на ту же позицию или в конец', () => {
		overviewOrder.move('tunnels', 'left');
		expect(get(overviewOrder)).toEqual(DEFAULT_COLUMNS);
		overviewOrder.move('traffic', 'right');
		expect(get(overviewOrder)).toEqual({ left: ['tunnels'], right: ['system', 'traffic', 'routing'] });
		overviewOrder.move('routing', 'left');
		expect(get(overviewOrder)).toEqual({ left: ['tunnels', 'routing'], right: ['system', 'traffic'] });
		overviewOrder.move('system', 'right');
		expect(get(overviewOrder)).toEqual({ left: ['tunnels', 'routing'], right: ['system', 'traffic'] });
	});

	it('бросок на карточку: before/after в её колонке, в т.ч. из другой', () => {
		overviewOrder.drop('routing', 'tunnels', 'before');
		expect(get(overviewOrder)).toEqual({ left: ['routing', 'tunnels', 'traffic'], right: ['system'] });
		overviewOrder.drop('routing', 'traffic', 'after');
		expect(get(overviewOrder)).toEqual({ left: ['tunnels', 'traffic', 'routing'], right: ['system'] });
		overviewOrder.drop('tunnels', 'system', 'after');
		expect(get(overviewOrder)).toEqual({ left: ['traffic', 'routing'], right: ['system', 'tunnels'] });
		overviewOrder.drop('tunnels', 'tunnels', 'before');
		expect(get(overviewOrder)).toEqual({ left: ['traffic', 'routing'], right: ['system', 'tunnels'] });
	});

	it('бросок на колонку — в её конец, в т.ч. в пустую', () => {
		overviewOrder.drop('tunnels', 'right', 'before');
		expect(get(overviewOrder)).toEqual({ left: ['traffic'], right: ['system', 'routing', 'tunnels'] });
		overviewOrder.drop('traffic', 'right', 'before');
		expect(get(overviewOrder)).toEqual({ left: [], right: ['system', 'routing', 'tunnels', 'traffic'] });
		overviewOrder.drop('system', 'left', 'before');
		expect(get(overviewOrder)).toEqual({ left: ['system'], right: ['routing', 'tunnels', 'traffic'] });
	});

	it('reset — к двум колонкам по умолчанию', () => {
		overviewOrder.drop('tunnels', 'right', 'before');
		overviewOrder.reset();
		expect(get(overviewOrder)).toEqual(DEFAULT_COLUMNS);
		expect(JSON.parse(localStorage.getItem(KEY)!)).toEqual(DEFAULT_COLUMNS);
	});
});
