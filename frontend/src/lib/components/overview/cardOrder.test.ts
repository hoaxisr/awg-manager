import { beforeEach, describe, expect, it } from 'vitest';
import { get } from 'svelte/store';
import { CORE_CARDS, DEFAULT_COLUMNS, overviewOrder, readOrder, shown, type OverviewColumn } from './cardOrder';

const KEY = 'awg-manager-overview-order';
const ALL = ['tunnels', 'traffic', 'system', 'routing'];
const move = (id: string, dir: 'up' | 'down' | 'left' | 'right', linear = false) => overviewOrder.move(id, dir, ALL, linear);
const drop = (id: string, target: string | OverviewColumn, edge: 'before' | 'after') => overviewOrder.drop(id, target, edge, ALL);
/** Четыре карточки: routing здесь — модуль. */
const FOUR = { left: ['tunnels', 'traffic'], right: ['system', 'routing'] };

beforeEach(() => {
	localStorage.clear();
	overviewOrder.reset(ALL);
});

describe('порядок карточек «Обзора»: две колонки', () => {
	it('по умолчанию: слева Туннели и Трафик, справа Система', () => {
		expect(DEFAULT_COLUMNS).toEqual({ left: ['tunnels', 'traffic'], right: ['system'] });
		expect(get(overviewOrder)).toEqual(FOUR);
	});

	it('мусор в localStorage — умолчание либо очищенный список, без исключения', () => {
		for (const raw of [null, 'not json', '42', '{"a":1}', '{"left":1}', '{"left":1,"right":[]}', 'null'])
			expect(readOrder(raw)).toEqual(DEFAULT_COLUMNS);
		expect(readOrder('{"left":["system",5,"x",null,"system"],"right":["system",{},"tunnels"]}')).toEqual({
			left: ['system', 'x'],
			right: ['tunnels'],
		});
	});

	it('миграция линейного порядка: чётные индексы влево, нечётные вправо', () => {
		expect(readOrder('["routing","traffic","system","tunnels","routing"]')).toEqual({ left: ['routing', 'system'], right: ['traffic', 'tunnels'] });
	});

	it('новая карточка — в короткую колонку, при равенстве в левую', () => {
		const present = [...CORE_CARDS, 'shoes', 'x-telegram', 'freevpn'];
		const want = { left: ['tunnels', 'traffic', 'x-telegram'], right: ['system', 'shoes', 'freevpn'] };
		expect(shown(DEFAULT_COLUMNS, present)).toEqual(want);
		overviewOrder.reset(present);
		expect(get(overviewOrder)).toEqual(want);
		expect(shown({ left: ['tunnels'], right: ['system', 'traffic'] }, present.slice(0, 4))).toEqual({
			left: ['tunnels', 'shoes'],
			right: ['system', 'traffic'],
		});
		// Скрытые карточки колонку не удлиняют.
		expect(shown({ left: ['tunnels', 'x-a', 'x-b'], right: ['system', 'traffic'] }, present.slice(0, 4)).left).toEqual(['tunnels', 'shoes']);
	});

	it('перестановка записывает и новые карточки: потом они не переезжают', () => {
		overviewOrder.reset([...CORE_CARDS]);
		overviewOrder.move('traffic', 'right', [...CORE_CARDS, 'shoes']);
		expect(get(overviewOrder)).toEqual({ left: ['tunnels'], right: ['system', 'traffic', 'shoes'] });
		expect(shown(get(overviewOrder), [...CORE_CARDS, 'shoes']).right).toEqual(['system', 'traffic', 'shoes']);
	});

	it('id снятого модуля хранится', () => {
		overviewOrder.reset([...CORE_CARDS]);
		const withA = [...CORE_CARDS, 'x-a'];
		overviewOrder.drop('x-a', 'tunnels', 'after', withA);
		expect(get(overviewOrder).left).toEqual(['tunnels', 'x-a', 'traffic']);
		expect(shown(readOrder(localStorage.getItem(KEY)), CORE_CARDS).left).toEqual(['tunnels', 'traffic']);
		overviewOrder.move('traffic', 'up', CORE_CARDS);
		expect(shown(get(overviewOrder), withA).left).toEqual(['traffic', 'tunnels', 'x-a']);
	});

	it('↑/↓ внутри колонки; у края — без изменений; сохраняется', () => {
		move('tunnels', 'up');
		expect(get(overviewOrder)).toEqual(FOUR);
		move('tunnels', 'down');
		expect(get(overviewOrder)).toEqual({ left: ['traffic', 'tunnels'], right: ['system', 'routing'] });
		move('tunnels', 'down');
		expect(get(overviewOrder).left).toEqual(['traffic', 'tunnels']);
		expect(JSON.parse(localStorage.getItem(KEY)!)).toEqual({ left: ['traffic', 'tunnels'], right: ['system', 'routing'] });
	});

	it('телефон (одна колонка): ↓ у последней левой — в начало правой, ↑ у первой правой — в конец левой', () => {
		move('traffic', 'down', true);
		expect(get(overviewOrder)).toEqual({ left: ['tunnels'], right: ['traffic', 'system', 'routing'] });
		move('traffic', 'up', true);
		expect(get(overviewOrder)).toEqual(FOUR);
		move('tunnels', 'down', true);
		expect(get(overviewOrder)).toEqual({ left: ['traffic', 'tunnels'], right: ['system', 'routing'] });
		move('tunnels', 'up', true);
		move('tunnels', 'up', true);
		expect(get(overviewOrder)).toEqual(FOUR);
		move('routing', 'down', true);
		expect(get(overviewOrder)).toEqual(FOUR);
	});

	it('←/→ — в соседнюю колонку на ту же позицию или в конец', () => {
		move('tunnels', 'left');
		expect(get(overviewOrder)).toEqual(FOUR);
		move('traffic', 'right');
		expect(get(overviewOrder)).toEqual({ left: ['tunnels'], right: ['system', 'traffic', 'routing'] });
		move('routing', 'left');
		expect(get(overviewOrder)).toEqual({ left: ['tunnels', 'routing'], right: ['system', 'traffic'] });
		move('system', 'right');
		expect(get(overviewOrder)).toEqual({ left: ['tunnels', 'routing'], right: ['system', 'traffic'] });
	});

	it('бросок на карточку: before/after в её колонке, в т.ч. из другой', () => {
		drop('routing', 'tunnels', 'before');
		expect(get(overviewOrder)).toEqual({ left: ['routing', 'tunnels', 'traffic'], right: ['system'] });
		drop('routing', 'traffic', 'after');
		expect(get(overviewOrder)).toEqual({ left: ['tunnels', 'traffic', 'routing'], right: ['system'] });
		drop('tunnels', 'system', 'after');
		expect(get(overviewOrder)).toEqual({ left: ['traffic', 'routing'], right: ['system', 'tunnels'] });
		drop('tunnels', 'tunnels', 'before');
		expect(get(overviewOrder)).toEqual({ left: ['traffic', 'routing'], right: ['system', 'tunnels'] });
	});

	it('бросок на колонку — в её конец, в т.ч. в пустую', () => {
		drop('tunnels', 'right', 'before');
		expect(get(overviewOrder)).toEqual({ left: ['traffic'], right: ['system', 'routing', 'tunnels'] });
		drop('traffic', 'right', 'before');
		expect(get(overviewOrder)).toEqual({ left: [], right: ['system', 'routing', 'tunnels', 'traffic'] });
		drop('system', 'left', 'before');
		expect(get(overviewOrder)).toEqual({ left: ['system'], right: ['routing', 'tunnels', 'traffic'] });
	});

	it('reset — к двум колонкам по умолчанию', () => {
		drop('tunnels', 'right', 'before');
		overviewOrder.reset(ALL);
		expect(get(overviewOrder)).toEqual(FOUR);
		expect(JSON.parse(localStorage.getItem(KEY)!)).toEqual(FOUR);
	});
});
