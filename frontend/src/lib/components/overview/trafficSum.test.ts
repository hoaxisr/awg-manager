import { describe, expect, it } from 'vitest';
import { trafficSum } from './trafficSum';

const home = { id: 't', name: 'Дом' };
const proxy = (id: string, name: string, through?: string) => ({ id, name, href: '/p', through });

// Мутации: складывать и тех, что внутри; не складывать внутри выключенного туннеля; не тот текст.
describe('trafficSum', () => {
	it('прокси внутри туннеля из суммы выпадает и назван', () => {
		expect(trafficSum([home], [proxy('a', 'США'), proxy('b', 'Кино', 't')])).toEqual({
			ids: ['t', 'a'],
			note: 'Прокси «Кино» идёт через туннель «Дом» — в общей сумме он учтён один раз.',
		});
	});

	it('хозяин — прокси', () => {
		expect(trafficSum([], [proxy('a', 'США'), proxy('b', 'Кино', 'a')])).toEqual({
			ids: ['a'],
			note: 'Прокси «Кино» идёт через прокси «США» — в общей сумме он учтён один раз.',
		});
	});

	it('несколько — одной фразой', () => {
		expect(trafficSum([home], [proxy('a', 'США', 't'), proxy('b', 'Кино', 't')])).toEqual({
			ids: ['t'],
			note: '«США», «Кино» идут через другие туннели или прокси — в общей сумме они учтены один раз.',
		});
	});

	it('цепочка: в сумме только её конец, а он выключен — предпоследний', () => {
		const chain = [proxy('a', 'США', 'b'), proxy('b', 'Кино', 't')];
		expect(trafficSum([home], chain).ids).toEqual(['t']);
		expect(trafficSum([], chain).ids).toEqual(['b']);
	});

	it('туннель внутри туннеля, и прокси внутри него — тоже', () => {
		const inner = { id: 'u', name: 'Работа', through: 't' };
		expect(trafficSum([home, inner], [])).toEqual({
			ids: ['t'],
			note: 'Туннель «Работа» идёт через туннель «Дом» — в общей сумме он учтён один раз.',
		});
		expect(trafficSum([home, inner], [proxy('a', 'США', 'u')])).toEqual({
			ids: ['t'],
			note: '«Работа», «США» идут через другие туннели или прокси — в общей сумме они учтены один раз.',
		});
	});

	it('хозяин выключен — прокси считается сам, примечания нет', () => {
		expect(trafficSum([], [proxy('b', 'Кино', 't')])).toEqual({ ids: ['b'], note: '' });
	});
});
