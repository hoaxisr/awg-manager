// Виды правил FIRC 1.0.0: метка DSCP и вид, которого панель ещё не знает.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { fireEvent, screen, within } from '@testing-library/svelte';
import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { rule } from './fixtures.test-helper';
import { button, choose, groupPage, h, menu, mine, press, save } from './groupPage.test-helper';
import { problemsOf } from './groupProblems';
import { whatNote } from './groupRows';
import type { Rule, RuleType } from './groupTypes';
import { readRule } from './ruleInput';
import { readLines } from './ruleLines';
import { ruleNote } from './ruleWords';

const page = groupPage();
const dscp = rule('46', { type: 'dscp' });
/** Вид из будущей версии и поле, которого панель не читает. */
const future = { ...rule('x/y', { type: 'future' as RuleType, comment: 'новое' }), extra: { deep: [1] } } as Rule;
const block = (rules: Rule[], iface = 'block') => ({ id: 'a', name: '', interface: iface, enable: true, rules });

describe('виды правил', () => {
	// Мутации: `TYPE_WORDS[type]()` без проверки; писать неизвестное правило по списку полей.
	it('draws a dscp and an unknown rule and saves both unchanged', async () => {
		await page.open({ rules: [dscp, future] });
		expect(screen.getByText(m.m_firc_type_dscp())).toBeInTheDocument();
		expect(screen.getByText('future. Новое')).toBeInTheDocument();
		const item = await menu(m.m_firc_rule_actions({ rule: '46' }));
		await press(item(m.m_firc_rule_down()));
		await save();
		expect(h.put.mock.calls.at(-1)![1].rules).toStrictEqual([future, dscp]);
	});

	// Мутация: окно открывается и для неизвестного вида.
	it('an unknown rule can be moved or removed, not edited', async () => {
		await page.open({ rules: [future] });
		expect(button('x/y')).toBeNull();
		const item = await menu(m.m_firc_rule_actions({ rule: 'x/y' }));
		expect(item(m.common_edit())).toBeNull();
		expect(item(m.common_delete())).not.toBeNull();
	});

	// Мутации: оставлять протокол, порты, ответ или способ при смене вида; принимать любое число.
	it('a rule turned into a mark goes without the fields of addresses', async () => {
		await page.open({ rules: [rule('10.0.0.0/8', { type: 'subnet', proto: 'tcp', ports: '99999', answer: 'nas', strategy: { tcp: 'none' } })] });
		await press(screen.getByText('10.0.0.0/8'));
		const dialog = screen.getByRole('dialog');
		await choose(m.m_firc_rule_type(), m.m_firc_type_dscp(), dialog);
		const value = within(dialog).getByRole('textbox', { name: m.m_firc_rule_dscp() });
		const done = () => within(dialog).getByRole('button', { name: m.common_done() });
		for (const bad of ['0', '046', '64', 'ef']) {
			await fireEvent.input(value, { target: { value: bad } });
			expect(done()).toBeDisabled();
		}
		await fireEvent.input(value, { target: { value: '63' } });
		expect(within(dialog).queryByLabelText(m.m_firc_rule_proto())).toBeNull();
		expect(done()).toBeEnabled();
		await press(done());
		await save();
		expect(mine().rules).toStrictEqual([{ id: '10.0.0.0/8', type: 'dscp', rule: '63', enable: true }]);
	});

	// Мутация: предлагать метку группе, которой она нельзя.
	it('a blocking group is not offered a mark', async () => {
		await page.open({ interface: 'block', rules: [rule('ytimg.com')] });
		await press(screen.getByText('ytimg.com'));
		await press(within(screen.getByRole('dialog')).getByLabelText(m.m_firc_rule_type()));
		expect(screen.getByRole('option', { name: m.m_firc_type_subnet() })).toBeInTheDocument();
		expect(screen.queryByRole('option', { name: m.m_firc_type_dscp() })).toBeNull();
	});

	// Мутации: пропустить метку в block, dns, hosts; придираться к неизвестному виду.
	it.each(['block', 'dns', 'hosts'])('%s refuses a mark, on or off', (iface) => {
		const found = problemsOf({ ...block([{ ...dscp, enable: false }], iface), resolve: { server: '1.1.1.1' } });
		expect(found).toEqual([{ card: 'rules', text: m.m_firc_problem_dscp({ rule: '46' }) }]);
		expect(problemsOf({ ...block([future], iface), resolve: { server: '1.1.1.1' } })).toEqual([]);
	});

	it('tunnels and blackhole take a mark', () => {
		expect([problemsOf(block([dscp], 'nwg0')), problemsOf(block([dscp], 'blackhole'))]).toEqual([[], []]);
	});

	// Мутация: считать «сайтами» всё, что не подсеть.
	it('counts a mark as a rule, not a site', () => {
		for (const r of [dscp, future]) expect(whatNote(block([r], 'nwg0'))).toBe(m.m_firc_count_rules({ count: 1 }));
		expect(whatNote(block([rule('a.example')], 'nwg0'))).toBe(m.m_firc_count_sites({ count: 1 }));
	});

	// Мутации: принять метку в группе без неё; принять любое число.
	it('a pasted line dscp:46 is a mark where the group takes one', () => {
		const read = (text: string, iface: string) => readLines(text, { interface: iface }).map((x) => (x.rule ? [x.rule.type, x.rule.rule] : x.problem));
		expect(read('dscp:46\nDSCP: 8\ndscp:46\ndscp:64', 'nwg0')).toEqual([['dscp', '46'], ['dscp', '8'], m.m_firc_line_known(), m.m_firc_rule_bad_dscp()]);
		expect(read('dscp:46', 'block')).toEqual([m.m_firc_line_dscp()]);
	});

	it('words and input', () => {
		expect(ruleNote(dscp)).toBe(m.m_firc_type_dscp());
		expect(ruleNote(rule('x', { type: 'toString' as RuleType }))).toBe('toString');
		expect([readRule('dscp', ' 1 '), readRule('dscp', '63'), readRule('dscp', '1.0')]).toEqual(['1', '63', null]);
		expect(readLines('46', { interface: 'nwg0' }).map((x) => x.rule?.type)).not.toContain('dscp');
	});
});
