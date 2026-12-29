// @vitest-environment node
import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it } from 'vitest';
import { ApiError } from '$lib/api/core';
import { locale } from '$lib/i18n';
import { model } from '../fixtures.test-helper';
import type { Note, Reason } from './api';
import { noteText, proxyErrorText, reasonText, skippedText, sourceErrorText } from './proxyWords';

const rust = (path: string) =>
	readFileSync(new URL(`../../../../../../rust/crates/awgm-mod-shoes/src/${path}`, import.meta.url), 'utf-8');

/** Коды отказов, которые модуль может ответить о прокси, — из его исходников. */
const CODES = [
	...new Set(
		[
			'api/proxies.rs',
			'api/sources.rs',
			'api/preview.rs',
			'api/refresh.rs',
			'api/proxy_nodes.rs',
			'api/choice.rs',
			'sub/fetch.rs',
			'data/proxy_check.rs',
		]
			.flatMap((file) => [...rust(file).matchAll(/"(shoes\.[a-z_]+)"/g)].map((x) => x[1]))
			.filter((code) => !['shoes.proxies', 'shoes.state', 'shoes.card', 'shoes.model'].includes(code)),
	),
];

/** Варианты enum из `link/spec.rs` в том виде, в каком они уходят в ответ. */
function variants(name: string): string[] {
	const body = new RegExp(`pub enum ${name} \\{\\n([\\s\\S]*?)\\n\\}`).exec(rust('link/spec.rs'))![1];
	const found: string[] = [];
	let rename: string | undefined;
	for (const line of body.split('\n')) {
		rename = /serde\(rename = "([a-z0-9_]+)"/.exec(line)?.[1] ?? rename;
		const variant = /^ {4}([A-Z]\w*),$/.exec(line)?.[1];
		if (!variant) continue;
		found.push(rename ?? variant.replace(/(?<=.)[A-Z]/g, '_$&').toLowerCase());
		rename = undefined;
	}
	return found;
}

const REASONS = [...variants('Unsupported'), 'bad_link', 'fake_range'] as Reason[];
const NOTES = variants('Note') as Note[];
const LANGS = ['ru', 'en'] as const;

afterEach(() => locale.set('ru'));

describe('proxy words', () => {
	// Мутация: убрать один код из TEXTS → красный.
	it.each(LANGS)('every refusal code of the module has its own text (%s)', (lang) => {
		locale.set(lang);
		const generic = proxyErrorText(new ApiError('later.code', 'm', 500));
		expect(CODES.length).toBeGreaterThan(20);
		for (const code of CODES) {
			const text = proxyErrorText(new ApiError(code, 'server words', 400));
			// О выборе, которого страница не знает, говорить нечего: её перечитывают.
			if (code === 'shoes.not_selectable') {
				expect(text).toBe('');
				continue;
			}
			expect(text, code).not.toBe(generic);
			expect(text, code).not.toMatch(/^$|server words|[{}]/);
		}
	});

	// Мутация: убрать причину или пометку → красный.
	it.each(LANGS)('every reason and note has a text (%s)', (lang) => {
		locale.set(lang);
		const [other, otherNote] = [reasonText('later' as Reason), noteText('later' as Note)];
		expect([REASONS.length > 25, NOTES.length]).toEqual([true, 4]);
		for (const reason of REASONS) expect(reasonText(reason), reason).not.toBe(other);
		for (const note of NOTES) expect(noteText(note), note).not.toBe(otherNote);
	});

	it('numbers of a refusal are in its text', () => {
		const text = (code: string, details: Record<string, unknown>) => proxyErrorText(new ApiError(code, 'm', 409, details));
		expect(text('shoes.sub_status', { status: 403 })).toContain('403');
		expect(text('shoes.too_many_nodes', { nodes: 250, limit: 200 })).toMatch(/200.*250/);
		expect(sourceErrorText('shoes.sub_status')).not.toContain('{');
	});

	// Мутация: не называть группы → красный.
	it('a proxy in use says where', () => {
		const m = model({ groups: [{ tag: 'g', title: 'Быстрые', kind: 'selector', members: [] }] });
		const used = { rules: [0, 2], groups: ['g'], fallback: true };
		const text = proxyErrorText(new ApiError('shoes.proxy_in_use', 'm', 409, used), m);
		expect(text).toBe('Прокси используется: правила 1, 3, «Быстрые», «Всё остальное». Сначала выберите там другой выход');
	});

	it('skipped lines are counted and numbered', () => {
		expect(skippedText({ skipped: 0 })).toBe('');
		expect(skippedText({ skipped: 2, skippedLines: [3, 7] })).toBe('Пропущены 2 строки: строки 3, 7');
		expect(skippedText({ skipped: 5, skippedLines: [] })).toBe('Пропущено 5 строк');
		expect(skippedText({ skipped: 12, skippedLines: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12] })).toContain('10 и ещё 2');
	});
});
