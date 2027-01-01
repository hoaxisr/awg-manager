// @vitest-environment node
import { expect, it } from 'vitest';
import ru from '../../../../messages/ru.json';
import en from '../../../../messages/en.json';

it('messages carry no internal names', () => {
	const internal = /\b(tag|ruleSet|rule set|fallback|TUN)\b|модул|манифест|\bmodule\b/i;
	// «Shoes» с большой буквы — имя компонента для человека; строчными — код или идентификатор.
	const code = /shoes\.\w|\bshoes\s/;
	for (const dict of [ru, en]) {
		const own = Object.entries(dict).filter(([key]) => /^(m_shoes|dns|icons?)_/.test(key));
		expect(own.length).toBeGreaterThan(100);
		expect(own.filter(([, text]) => [internal, code].some((x) => x.test(JSON.stringify(text)))).map(([key]) => key)).toEqual([]);
	}
});
