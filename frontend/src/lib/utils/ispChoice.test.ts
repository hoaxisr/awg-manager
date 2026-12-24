import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { ispCause, ispLabelToSave, withCurrentIsp } from './ispChoice';

const options = [
	{ value: 'auto', label: 'Авто' },
	{ value: 'eth3', label: 'Провайдер (eth3)' },
	{ value: 'tunnel:awg20', label: 'WARP HEL', group: 'Через туннель' },
];
const tunnels = [{ id: 'awg20', name: 'WARP HEL' }];
const interfaces = [{ name: 'eth3', label: 'Провайдер' }];

describe('withCurrentIsp', () => {
	it.each(['auto', 'eth3', 'tunnel:awg20'])('%s уже есть в списке — список прежний', (value) => {
		expect(withCurrentIsp(options, { value, label: 'x' })).toEqual(options);
	});

	it.each([
		{ name: 'с подписью', label: 'Домашний сервер', shown: 'Домашний сервер' },
		{ name: 'без подписи', label: '', shown: 'Wireguard7' },
	])('привязки нет в списке ($name) — она стоит сразу за «авто»', ({ label, shown }) => {
		expect(withCurrentIsp(options, { value: 'Wireguard7', label })).toEqual([
			options[0],
			{ value: 'Wireguard7', label: shown },
			options[1],
			options[2],
		]);
	});

	it.each([
		{ label: 'DE', shown: 'Через DE' },
		{ label: 'Через DE', shown: 'Через DE' },
		{ label: '', shown: 'Через awg99' },
	])('туннель удалён, подпись «$label» — «$shown», а не «tunnel:<id>»', ({ label, shown }) => {
		expect(withCurrentIsp(options, { value: 'tunnel:awg99', label })[1]).toEqual({ value: 'tunnel:awg99', label: shown });
	});
});

describe('ispLabelToSave', () => {
	it.each([
		{ value: 'Wireguard7', label: 'Домашний сервер' },
		{ value: 'Wireguard7', label: '' },
		{ value: 'eth3', label: 'Прежняя подпись' },
	])('выбрали то же самое ($value, «$label») — подпись прежняя', (current) => {
		expect(ispLabelToSave(current.value, current, tunnels, interfaces)).toBe(current.label);
	});

	it.each([
		{ value: 'auto', label: '' },
		{ value: 'eth3', label: 'Провайдер' },
		{ value: 'br0', label: 'br0' },
		{ value: 'tunnel:awg20', label: 'WARP HEL' },
		{ value: 'tunnel:awg99', label: 'tunnel:awg99' },
	])('новый выбор $value — подпись «$label»', ({ value, label }) => {
		expect(ispLabelToSave(value, { value: 'Wireguard7', label: 'Домашний сервер' }, tunnels, interfaces)).toBe(label);
	});
});

describe('ispCause', () => {
	it('отказ в цепочке туннелей — текстом из словаря, прочий отказ — как ответил сервер', () => {
		const refusal = (code: string) => Object.assign(new Error('ответ сервера'), { body: { code } });
		const text = (code: string) => (ispCause(refusal(code)) as Error).message;
		expect(text('TUNNEL_CHAIN_CYCLE')).toBe(m.tunnel_detail_isp_cycle());
		expect(text('TUNNEL_CHAIN_PARENT_NOT_FOUND')).toBe(m.tunnel_detail_isp_parent_not_found());
		expect(text('TUNNEL_CHAIN_UNSUPPORTED')).toBe(m.tunnel_detail_isp_chain_unsupported());
		expect(text('UPDATE_FAILED')).toBe('ответ сервера');
	});
});
