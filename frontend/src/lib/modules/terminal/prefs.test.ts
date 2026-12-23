import { describe, expect, it, vi } from 'vitest';
import { forgetSecrets, hasSecrets, loadFontSize, saveFontSize, secret } from './prefs';

function store() {
	const map = new Map<string, string>();
	return {
		map,
		getItem: (k: string) => map.get(k) ?? null,
		setItem: (k: string, v: string) => void map.set(k, v),
		removeItem: (k: string) => void map.delete(k),
	};
}

describe('terminal secrets (B34)', () => {
	it('спрашивает один раз, ответ помнит', async () => {
		const s = store();
		const ask = vi.fn(async (kind: string) => `${kind}-1`);
		expect(await secret('login', s, ask)).toBe('login-1');
		expect(await secret('password', s, ask)).toBe('password-1');
		expect(await secret('login', s, ask)).toBe('login-1');
		expect(await secret('password', s, ask)).toBe('password-1');
		expect(ask.mock.calls).toEqual([['login'], ['password']]);
	});

	it('до ответа ничего не пишет', async () => {
		const s = store();
		let answer = (_: string | null) => {};
		const got = secret('password', s, () => new Promise((r) => (answer = r)));
		expect(s.map.size).toBe(0);
		expect(hasSecrets(s)).toBe(false);
		answer('p');
		expect(await got).toBe('p');
		expect(hasSecrets(s)).toBe(true);
	});

	it('отказ не запоминается', async () => {
		const s = store();
		expect(await secret('password', s, async () => null)).toBeNull();
		expect(s.map.size).toBe(0);
		expect(await secret('password', s, async () => 'p')).toBe('p');
	});

	it.each(['login', 'password'] as const)('hasSecrets видит один %s', async (kind) => {
		const s = store();
		await secret(kind, s, async () => 'x');
		expect(hasSecrets(s)).toBe(true);
	});

	it('forgetSecrets стирает оба и только их', async () => {
		const s = store();
		await secret('login', s, async () => 'l');
		await secret('password', s, async () => 'p');
		saveFontSize(s, 16);
		forgetSecrets(s);
		expect(hasSecrets(s)).toBe(false);
		expect([...s.map.values()]).toEqual(['16']);
	});
});

describe('terminal font size', () => {
	it('сохранённый читается, границы годны', () => {
		for (const n of [10, 17, 24]) {
			const s = store();
			saveFontSize(s, n);
			expect(s.map.get('awgm.terminal.fontSize')).toBe(String(n));
			expect(loadFontSize(s)).toBe(n);
		}
	});

	it.each([null, '', 'мусор', '9', '25', '99', '12.5', '-14'])('%s — 14', (saved) => {
		expect(loadFontSize({ getItem: () => saved })).toBe(14);
	});
});
