import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { rule } from './fixtures.test-helper';
import { isComment, readAnswer, readPorts, readRule } from './ruleInput';
import { ruleNote } from './ruleWords';
import { wayName, wayOptions, withWay } from './strategyWords';

describe('своё правило словами', () => {
	it.each([
		[rule('ytimg.com', { comment: 'обложки' }), 'Сайт с поддоменами. Обложки'],
		[rule('104.21.0.0/16', { type: 'subnet', proto: 'tcp', ports: '443' }), 'Адреса, TCP 443'],
		[rule('tiktokcdn.com', { autolist: 'tiktokcdn.com' }), 'Сайт с поддоменами. Добавлен сам, не открывался'],
		[rule('nas', { type: 'domain', answer: '10.0.0.2' }), 'Только этот сайт. Ответ: 10.0.0.2'],
		[rule('x', { strategy: { tcp: 'golden:3', quic: 'none' } }), 'Сайт с поддоменами. Обход: Встроенный 3. Обход для QUIC: Без обхода'],
	])('%#', (r, text) => expect(ruleNote(r)).toBe(text));
});

describe('введённое правило', () => {
	it.each([
		['namespace', 'Пример.рф', 'xn--e1afmkfd.xn--p1ai'],
		['namespace', 'x.example.', 'x.example'],
		['domain', '1.2.3.4', null],
		['wildcard', '*.x.example', '*.x.example'],
		['wildcard', '*..x', null],
		['subnet', '104.21.0.0/16', '104.21.0.0/16'],
		['subnet', '2606:4700::/32', null],
		['subnet6', '2606:4700::/32', '2606:4700::/32'],
		['subnet6', '10.0.0.0/8', null],
		['regex', '(', '('],
		['regex', ' ', null],
	] as const)('%s %s', (type, text, read) => expect(readRule(type, text)).toBe(read));

	// Мутации: диапазон за один; порт 0.
	it('ports', () => {
		expect(readPorts(' 443, 8000-8100 ')).toBe('443,8000-8100');
		expect(readPorts('')).toBe('');
		expect(readPorts(Array.from({ length: 15 }, (_, i) => i + 1).join())).not.toBeNull();
		for (const bad of ['0', '65536', '9-1', 'http', Array.from({ length: 8 }, (_, i) => `${i + 1}-99`).join()]) expect(readPorts(bad)).toBeNull();
	});

	it('answers: own addresses of the router only in own answers', () => {
		expect([readAnswer('127.0.0.1', true), readAnswer('127.0.0.1', false), readAnswer('::', false), readAnswer('::1', true)]).toEqual(['127.0.0.1', null, null, '::1']);
		expect([readAnswer('10.0.0.1', false), readAnswer('nas.example.', false), readAnswer('10.0.0.0/8', true), readAnswer('::1/64', true)]).toEqual(['10.0.0.1', 'nas.example', null, null]);
	});

	it('a note is one line of 256 bytes', () => {
		expect([isComment('я'.repeat(128)), isComment('я'.repeat(129)), isComment('a\nb')]).toEqual([true, false, false]);
	});
});

describe('способы обхода', () => {
	const rows = [
		{ id: 'user:Мой: 2', kind: 'user', name: 'Мой: 2' },
		{ id: 'quic:1', kind: 'quic', name: '' },
		{ id: 'golden:10', kind: 'golden', name: '' },
		{ id: 'golden:2', kind: 'golden', name: '' },
		{ id: 'none', kind: 'none', name: '' },
		{ id: 'user:q', kind: 'user', name: 'q', proto: 'quic' },
		{ id: 'user:broken', kind: 'user', name: 'broken', error: 'bad' },
	] as const;

	it('offers those of the protocol, in order', () => {
		expect(wayOptions([...rows], 'tcp', undefined).map((o) => o.value)).toEqual(['auto', 'none', 'golden:2', 'golden:10', 'user:Мой: 2']);
		expect(wayOptions([...rows], 'quic', undefined).map((o) => o.value)).toEqual(['auto', 'none', 'quic:1', 'user:q']);
		expect(wayName('user:Мой: 2')).toBe('Мой: 2');
	});

	// Мутация: прятать закреплённый, которого нет среди прочитанных.
	it('keeps the pinned one that is gone, and says so only when read', () => {
		expect(wayOptions([...rows], 'tcp', 'user:old').at(-1)).toEqual({ value: 'user:old', label: 'old', description: m.m_firc_way_gone() });
		expect(wayOptions(null, 'tcp', 'user:old').at(-1)).toEqual({ value: 'user:old', label: 'old' });
	});

	it('no pins — no field', () => {
		expect(withWay({ tcp: 'none' }, 'tcp', 'auto')).toBeUndefined();
		expect(withWay({ tcp: 'none' }, 'quic', 'quic:1')).toEqual({ tcp: 'none', quic: 'quic:1' });
	});
});
