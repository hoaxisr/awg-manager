import { describe, expect, it } from 'vitest';
import { readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

// Поля, действия-ссылки и скругления — только общие (components/ui). Обойти их
// можно лишь поимённым исключением ниже; исключение без нарушения роняет тест.

const srcDir = resolve(process.cwd(), 'src');
const files = (readdirSync(srcDir, { recursive: true }) as string[]).filter((f) => /\.(svelte|css)$/.test(f));

/** Тег целиком, в том числе на нескольких строках и с `>` внутри `{…}` и кавычек. */
const tags = (name: string) =>
	new RegExp(`<${name}(?![\\w-])(?:[^>{"']|"[^"]*"|'[^']*'|\\{(?:[^{}]|\\{(?:[^{}]|\\{[^{}]*\\})*\\})*\\})*>`, 'g');

/** Разметка без скриптов, стилей и комментариев. */
const markup = (source: string) => source.replace(/<(script|style)\b[\s\S]*?<\/\1>|<!--[\s\S]*?-->/g, '');

const RADIUS = /border(?:-[a-z]+)*-radius\s*:\s*([^;"'}\n]+)/g;
const ALLOWED = /^(?:var\(--radius(?:-sm|-pill)?\)|50%|inherit|0)$/;

type Rule = 'input' | 'select' | 'textarea' | 'kv-link' | 'field-input' | 'radius';

/** Что нарушено в файле `file` (путь от src). */
function violations(file: string, source: string): { rule: Rule; text: string }[] {
	const found: { rule: Rule; text: string }[] = [];
	if (!file.startsWith('lib/components/ui/') && file.endsWith('.svelte')) {
		const html = markup(source);
		for (const rule of ['input', 'select', 'textarea'] as const) {
			for (const [text] of html.matchAll(tags(rule))) found.push({ rule, text });
		}
		for (const [text] of html.matchAll(tags('button'))) {
			if (text.includes('kv-link')) found.push({ rule: 'kv-link', text });
		}
	}
	const code = source.replace(/\/\*[\s\S]*?\*\/|<!--[\s\S]*?-->/g, '');
	for (const [text] of code.matchAll(/(?<![\w-])field-input(?![\w-])/g)) found.push({ rule: 'field-input', text });
	for (const [text, value] of code.matchAll(RADIUS)) {
		const parts = value.replace('!important', '').trim().split(/\s+/);
		if (!parts.every((p) => ALLOWED.test(p))) found.push({ rule: 'radius', text });
	}
	return found;
}

const ROUTER_FRAME = 'рамка поля роутера — 3px (fieldFrame.test.ts), равного токена нет';
const EXCEPTIONS: { file: string; rule: Rule; match: string; why: string }[] = [
	{ file: 'lib/components/tunnels/TunnelConfigImportPanel.svelte', rule: 'input', match: 'type="file"', why: 'выбор файла' },
	{ file: 'lib/components/tunnels/AmneziaConfEditor.svelte', rule: 'textarea', match: 'class="ace-ta"', why: 'редактор с подсветкой: текст прозрачен поверх слоя подсветки' },
	{ file: 'lib/components/tunnels/AmneziaConfEditor.svelte', rule: 'radius', match: '3px', why: ROUTER_FRAME },
	{ file: 'lib/components/ui/Input.svelte', rule: 'radius', match: '3px', why: ROUTER_FRAME },
	{ file: 'lib/components/ui/Dropdown.svelte', rule: 'radius', match: '3px', why: ROUTER_FRAME },
];
const excepts = (file: string, v: { rule: Rule; text: string }) => (e: (typeof EXCEPTIONS)[number]) =>
	e.file === file && e.rule === v.rule && v.text.includes(e.match);

const all = files.flatMap((file) => violations(file, readFileSync(join(srcDir, file), 'utf8')).map((v) => ({ file, ...v })));

describe('поля, действия-ссылки и скругления — только общие', () => {
	it('компоненты и стили найдены', () => {
		expect(files.length).toBeGreaterThan(80);
		expect(files).toContain('app.css');
	});

	it('детектор ловит нарушителя на каждое правило', () => {
		const rules = (source: string, file = 'routes/x.svelte') => violations(file, source).map((v) => v.rule);
		expect(rules('<input\n\tvalue={a}\n\toninput={(e) => set(e)}\n/>')).toEqual(['input']);
		expect(rules('<select></select><textarea\nrows="2"></textarea>')).toEqual(['select', 'textarea']);
		expect(rules('<button\n\ttype="button"\n\tonclick={() => go({ a: 1 })}\n\tclass="kv-link kv-link-danger">x</button>')).toEqual(['kv-link']);
		expect(rules('<button class:kv-link={on}>x</button>')).toEqual(['kv-link']);
		expect(rules('<div class="field-input"></div>')).toEqual(['field-input']);
		expect(rules('.a { border-radius: 6px; }', 'app.css')).toEqual(['radius']);
		expect(rules('<style>.a { border-top-left-radius: var(--radius-md, 8px) }</style>')).toEqual(['radius']);
		expect(rules('<div style="border-radius: 3px"></div>')).toEqual(['radius']);
		expect(rules('<input /><button class="kv-link">x</button>', 'lib/components/ui/Input.svelte')).toEqual([]);
		expect(
			rules(
				'<script>const s = "<input>";</script><!-- <select> --><a class="kv-link" href="/">x</a><button onclick={() => a > b}>y</button>' +
					'<style>/* border-radius: 3px; .field-input */ .b { border-radius: 0 0 var(--radius-sm) var(--radius) !important; } .c { border-radius: 50% }</style>',
			),
		).toEqual([]);
	});

	it('нарушителей вне исключений нет', () => {
		const offenders = all.filter((v) => !EXCEPTIONS.some(excepts(v.file, v))).map((v) => `${v.file}: ${v.text}`);
		expect(offenders).toEqual([]);
	});

	it('каждое исключение ещё нужно', () => {
		const stale = EXCEPTIONS.filter((e) => !all.some((v) => excepts(v.file, v)(e))).map((e) => `${e.file}: ${e.rule} (${e.why})`);
		expect(stale).toEqual([]);
	});
});
