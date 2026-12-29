import { describe, expect, it } from 'vitest';
import { group, rule } from './fixtures.test-helper';
import { overlapsOf } from './overlap';

const same = () => [rule('x.example')];
const mine = group('mine', { rules: [rule('X.example', { id: 'r' })] });
const found = (...above: ReturnType<typeof group>[]) => overlapsOf([...above, mine], 'mine').get('r');

describe('перекрытые правила', () => {
	// Мутации: смотреть и ниже; считать выключенные; не сверять устройства.
	it('names the group above that has it first', () => {
		expect(found(group('up', { rules: same() }))).toEqual({ group: 'up', name: 'up', partly: false });
		expect(overlapsOf([mine, group('down', { rules: same() })], 'mine').size).toBe(0);
		expect(found(group('up', { enable: false, rules: same() }))).toBeUndefined();
		expect(found(group('up', { rules: [rule('x.example', { enable: false })] }))).toBeUndefined();
		expect(found(group('up', { rules: [rule('x.example', { type: 'domain' })] }))).toBeUndefined();
	});

	it('for some devices only, a full cover goes first', () => {
		const partly = group('partly', { rules: same(), devices: { allow: ['10.0.0.2'] } });
		expect(found(partly)).toMatchObject({ group: 'partly', partly: true });
		expect(found(partly, group('whole', { rules: same() }))).toMatchObject({ group: 'whole', partly: false });
	});

	it('the same rule twice in the group, unless the answers differ', () => {
		const twice = (answer?: string) => overlapsOf([group('a', { rules: [rule('x', { id: '1', answer: '10.0.0.1' }), rule('x', { id: '2', answer })] })], 'a');
		expect(twice('10.0.0.1').get('2')).toMatchObject({ group: 'a' });
		expect(twice('10.0.0.2').size).toBe(0);
	});
});
