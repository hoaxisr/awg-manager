// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { fircStatus } from './fixtures.test-helper';
import { barView } from './statusView';

const user = fircStatus({ owner: 'user', running: false });

describe('barView', () => {
	// Мутация на каждую ветку barView краснит свою строку.
	it.each([
		['работает', fircStatus(), null, { on: true, locked: false, readonly: false, badge: { state: 'ok', text: m.m_firc_state_working() } }],
		['выключена', fircStatus({ running: false }), null, { on: false, locked: false, readonly: false }],
		[
			'не поднялась',
			fircStatus({ running: false, lastError: 'x' }),
			null,
			{ on: false, locked: false, readonly: false, badge: { state: 'err', text: m.m_firc_state_broken() } },
		],
		[
			'работает после отказа',
			fircStatus({ lastError: 'x' }),
			null,
			{ on: true, locked: false, readonly: false, badge: { state: 'err', text: m.m_firc_state_error() } },
		],
		[
			'операция',
			fircStatus({ op: { busy: true, action: 'restart' } }),
			null,
			{ on: true, locked: true, readonly: false, badge: { state: 'off', text: m.m_firc_op_restart() } },
		],
		['служба отвечает', user, true, { on: true, locked: true, readonly: true, badge: { state: 'ok', text: m.m_firc_state_working() } }],
		['служба молчит', user, false, { on: false, locked: true, readonly: true, badge: { state: 'err', text: m.m_firc_state_silent() } }],
		['службу не спрашивали', user, null, { on: false, locked: true, readonly: true }],
	] as const)('%s', (_, status, answers, view) => {
		expect(barView(status, answers)).toEqual(view);
	});
});
