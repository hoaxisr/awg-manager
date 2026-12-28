import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import type { DiagCheck } from '$lib/api/diagnostics';
import { result, title } from './words';

const check = (id: string, code: string, args?: DiagCheck['args']): DiagCheck => ({ id, code, state: 'ok', args });

// Мутации: код переименован в ядре или на странице; нет названия проверки.
describe('слова к проверкам', () => {
	const source = ['router', 'tunnel'].map((f) => readFileSync(`../rust/crates/awgm-core/src/diag/${f}.rs`, 'utf8')).join('\n');
	const known = [...source.matchAll(/Check::new\("(\w+)", Level::\w+, "(\w+)"\)/g)].map(([, id, code]) => [id, code]);
	// Код выбран условием выше вызова.
	const chosen = [
		...['running', 'starting', 'external', 'stopped', 'off'].map((c) => ['state', c]),
		...['stray', 'leak'].map((c) => ['routes', c]),
		...['exact', 'skewed'].map((c) => ['clock', c]),
		...['fresh', 'old'].map((c) => ['handshake', c]),
		...['strict', 'open'].map((c) => ['rpFilter', c]),
	];

	it('есть к каждому коду ядра', () => {
		expect(known.length).toBeGreaterThan(20);
		for (const [id, code] of [...known, ...chosen]) {
			expect(source, `${id}.${code}`).toContain(`"${code}"`);
			expect(title(check(id, code)), id).not.toBe(id);
			expect(result(check(id, code, { error: 'E', address: 'A', mtu: 1, sec: 5, ms: 1 })), `${id}.${code}`).not.toBe(code);
		}
	});

	it('незнакомое показывается как есть', () => {
		expect([title(check('new', 'x')), result(check('new', 'x'))]).toEqual(['new', 'x']);
	});
});
