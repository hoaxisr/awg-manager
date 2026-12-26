import { afterEach, describe, expect, it, vi } from 'vitest';
import { MAX_SIGNATURE_CHARS, calcTotalChars, protocols, type ProtocolKey } from '$lib/utils/protocols';
import { CDN_POOL, HOST_POOL, RU_WHITELIST_POOL, pickHost } from './hosts';
import { SignatureDomainError, generateSignature } from './index';
import { render, tokens } from './testkit';

const ALL = Object.keys(protocols) as ProtocolKey[];
const LONGEST = `${'a'.repeat(63)}.${'b'.repeat(61)}.ru`; // 128

afterEach(() => vi.unstubAllGlobals());

describe('generateSignature', () => {
	it('все профили: свой домен в пакете, пустые I2–I5, без crypto.subtle', () => {
		const real = globalThis.crypto;
		// По обычному HTTP subtle нет.
		vi.stubGlobal('crypto', { getRandomValues: real.getRandomValues.bind(real) });
		for (const protocol of ALL) {
			const { domain, packets } = generateSignature(protocol, { domain: 'https://Gosuslugi.RU:443/lk' });
			expect(domain).toBe('gosuslugi.ru');
			expect(tokens(packets.i1).length).toBeGreaterThan(0);
			expect(packets.i2 !== '').toBe(protocol === 'sip');
			expect([packets.i3, packets.i4, packets.i5]).toEqual(['', '', '']);
			// В QUIC имя зашифровано (quic.test), в DNS разбито на метки.
			if (protocol !== 'quic_initial') expect(render(packets.i1).includes('gosuslugi')).toBe(true);
		}
	});

	it('size_within_3500', () => {
		expect(LONGEST.length).toBe(128);
		for (const protocol of ALL.filter((p) => p !== 'sip')) {
			const { packets } = generateSignature(protocol, { domain: LONGEST });
			expect(calcTotalChars(packets)).toBeLessThanOrEqual(MAX_SIGNATURE_CHARS);
		}
		// SIP повторяет имя в двух пакетах: не влезло — отказ, а не негодная сигнатура.
		expect(() => generateSignature('sip', { domain: LONGEST })).toThrow(SignatureDomainError);
		// А любое имя из таблиц влезает.
		const longest = [...HOST_POOL, ...CDN_POOL, ...RU_WHITELIST_POOL].reduce((a, b) => (b.length > a.length ? b : a));
		for (let i = 0; i < 500; i++) {
			const { packets } = generateSignature('sip', { domain: longest });
			expect(calcTotalChars(packets)).toBeLessThanOrEqual(MAX_SIGNATURE_CHARS);
		}
	});

	it('bad_domain_rejected', () => {
		const bad = ['localhost', '1.2.3.4', '-bad.ru', 'bad-.ru', 'a.1', 'a', 'ab.c', 'при.мер', `a${LONGEST}`, `${'a'.repeat(64)}.ru`];
		for (const domain of bad) {
			expect(() => generateSignature('dns', { domain }), domain).toThrow(SignatureDomainError);
		}
		expect(() => generateSignature('dns', { domain: 'vk.com, bad' })).toThrow(SignatureDomainError);
		expect(() => generateSignature('dns', { hostPreset: 'custom' })).toThrow(SignatureDomainError);
		const many = Array.from({ length: 65 }, (_, i) => `h${i}.ru`).join(' ');
		expect(() => generateSignature('dns', { domain: many })).toThrow(SignatureDomainError);
		try {
			generateSignature('dns', { domain: 'localhost' });
		} catch (e) {
			expect((e as SignatureDomainError).domain).toBe('localhost');
		}
		expect.assertions(bad.length + 4);
	});

	it('пулы имён и список доменов', () => {
		const names = (opts: Parameters<typeof generateSignature>[1]) =>
			new Set(Array.from({ length: 100 }, () => generateSignature('dns', opts).domain));
		for (const [hostPreset, pool] of [['ru_whitelist', RU_WHITELIST_POOL], ['cdn', CDN_POOL], ['default', HOST_POOL]] as const) {
			const got = names({ hostPreset });
			expect(got.size).toBeGreaterThan(1);
			expect([...got].filter((d) => !pool.includes(d))).toEqual([]);
		}
		// Свой домен важнее пула; из списка берётся любое.
		expect([...names({ hostPreset: 'cdn', domain: 'b.ru; a.ru\nb.ru.' })].sort()).toEqual(['a.ru', 'b.ru']);
	});

	it('pickHost взвешен к началу таблицы', () => {
		const roll = (value: number) => {
			vi.stubGlobal('crypto', { getRandomValues: (a: Uint32Array) => a.fill(value) });
			return pickHost();
		};
		const n = HOST_POOL.length;
		expect(roll(0)).toBe(HOST_POOL[0]);
		expect(roll(n - 1)).toBe(HOST_POOL[0]);
		expect(roll(n)).toBe(HOST_POOL[1]);
		expect(roll((n * (n + 1)) / 2 - 1)).toBe(HOST_POOL[n - 1]);
	});
});
