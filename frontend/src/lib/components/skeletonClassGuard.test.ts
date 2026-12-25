import { describe, expect, it } from 'vitest';
import { readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

// Guard (F443, F444): имена утилит Skeleton (`label`, `input`, `table`, `chip`…)
// генерируются Tailwind из любого упоминания класса в разметке. Свой scoped-класс
// с таким именем молча наследует свойства утилиты, которых его правило не
// перекрывает (`.label` → width:100%/display:block, `.input` → отступы и
// кольцо фокуса). Уточнять общий класс app.css можно — в контексте
// (`.actions .chip`) или модификатором (`.chip.chip-danger`); определять свой —
// нет: ловим правило, селектор которого НАЧИНАЕТСЯ с этого класса.
//
// Список берётся из CSS Skeleton, а не держится руками. Исключения —
// btn/badge/card: общие классы app.css (правило 8 CLAUDE.md), их облик
// осознанно собран из утилиты и app.css, компоненты их дорабатывают.
const SHARED = new Set(['btn', 'badge', 'card']);
const skeletonCss = readFileSync(resolve(process.cwd(), 'node_modules/@skeletonlabs/skeleton/dist/index.css'), 'utf8');
const RESERVED = new Set(
	[...skeletonCss.matchAll(/@utility ([a-zA-Z][\w-]*)\s*\{/g)].map((m) => m[1]).filter((n) => !SHARED.has(n)),
);
// Модификатор вида `.chip.chip-danger` — уточнение общего класса app.css; для
// прочих имён Skeleton своего общего класса нет, и `.label.label-x` — тоже свой.
const appCss = readFileSync(resolve(process.cwd(), 'src/app.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
const IN_APP_CSS = new Set([...RESERVED].filter((n) => new RegExp(`\\.${n}(?![\\w-])`).test(appCss)));

const srcDir = resolve(process.cwd(), 'src');
const allSvelte = (readdirSync(srcDir, { recursive: true }) as string[]).filter((f) => f.endsWith('.svelte'));
// Вендор-копия mt-c классы не переименовывает: совпадения гасит сброс в её
// awgm-tokens.css — отдельная проверка ниже держит его полным.
const FIRC_UI = 'lib/firc-ui/';
const files = allSvelte.filter((f) => !f.startsWith(FIRC_UI));

function ownRuleSelectors(source: string): string[] {
	const found: string[] = [];
	for (const [, css] of source.matchAll(/<style[^>]*>([\s\S]*?)<\/style>/g)) {
		const noComments = css.replace(/\/\*[\s\S]*?\*\//g, '');
		for (const m of noComments.matchAll(/(?:^|[{},])\s*([a-z0-9]*\.([a-zA-Z][\w-]*))((?:\.[\w-]+)*)/g)) {
			const [, sel, name, rest] = m;
			if (RESERVED.has(name) && !(IN_APP_CSS.has(name) && rest.startsWith(`.${name}-`))) found.push(sel);
		}
	}
	return found;
}

// Tailwind рождает утилиту из любого упоминания класса, поэтому имя Skeleton в
// разметке без своего правила — та же утечка (class="label" в чипе). Общие
// классы app.css (`chip`) в разметке законны — правило 8 CLAUDE.md.
function reservedInMarkup(source: string): string[] {
	const markup = source.replace(/<style[^>]*>[\s\S]*?<\/style>/g, '');
	const tokens = [
		...[...markup.matchAll(/\bclass="([^"]*)"/g)].flatMap((m) => m[1].split(/\s+/)),
		...[...markup.matchAll(/\bclass:([\w-]+)/g)].map((m) => m[1]),
	];
	return tokens.filter((t) => RESERVED.has(t) && !IN_APP_CSS.has(t));
}

describe('scoped-стили не определяют классы с именами утилит Skeleton', () => {
	it('компоненты и утилиты найдены', () => {
		expect(files.length).toBeGreaterThan(100);
		for (const n of ['chip', 'chip-icon', 'label', 'input', 'table', 'placeholder']) expect(RESERVED.has(n)).toBe(true);
		expect(RESERVED.has('btn')).toBe(false);
		expect(IN_APP_CSS.has('chip')).toBe(true);
	});

	it('детектор ловит своё определение и пропускает уточнение в контексте', () => {
		expect(ownRuleSelectors('<style>\n  .chip { color: red; }\n</style>')).toEqual(['.chip']);
		expect(ownRuleSelectors('<style>.a {}\n button.chip:hover {}</style>')).toEqual(['button.chip']);
		expect(ownRuleSelectors('<style>.x, .chip-icon {}</style>')).toEqual(['.chip-icon']);
		expect(ownRuleSelectors('<style>.actions .chip {} .a :global(.chip) {} .chip-label {}</style>')).toEqual([]);
		expect(ownRuleSelectors('<style>/* Не .chip: */ .tag-chip {}</style>')).toEqual([]);
		expect(ownRuleSelectors('<style>.chip.chip-danger {}</style>')).toEqual([]);
		expect(ownRuleSelectors('<style>.chip.active {}</style>')).toEqual(['.chip']);
		expect(ownRuleSelectors('<style>.label { font-size: 12px; }</style>')).toEqual(['.label']);
		expect(ownRuleSelectors('<style>.field-label {} .btn {} .card.x {}</style>')).toEqual([]);
		expect(ownRuleSelectors('<style>h1.label {}</style>')).toEqual(['h1.label']);
		expect(ownRuleSelectors('<style>.label.label-x {}</style>')).toEqual(['.label']);
		expect(reservedInMarkup('<span class="a label">x</span><i class:input={on}></i>')).toEqual(['label', 'input']);
		expect(reservedInMarkup('<span class="field-label btn chip">x</span><style>.label {}</style>')).toEqual([]);
	});

	it('ни один компонент не определяет класс с именем утилиты Skeleton', () => {
		const offenders = files.flatMap((f) =>
			ownRuleSelectors(readFileSync(join(srcDir, f), 'utf8')).map((sel) => `${f}: ${sel}`),
		);
		expect(offenders).toEqual([]);
	});

	it('разметка не использует имена утилит Skeleton как свои классы', () => {
		const offenders = files.flatMap((f) =>
			reservedInMarkup(readFileSync(join(srcDir, f), 'utf8')).map((c) => `${f}: class ${c}`),
		);
		expect(offenders).toEqual([]);
	});

	// Глобальный CSS панели собирает сам Tailwind: app.css со всеми импортами плюс
	// утилиты под каждое имя класса копии, как если бы кто-то в панели упомянул его
	// (Tailwind сканирует и слова в коде: `ring`, `outline`). Любое правило, которое
	// может лечь на элемент копии, — класс, его состояние, псевдоэлемент, потомок —
	// обязано быть снято сбросом awgm-tokens.css или значиться в HARMLESS.
	it('копия mt-c: каждое совпадение с Tailwind, Skeleton и классами панели снято сбросом', async () => {
		const HARMLESS = [
			// Копия задаёт display сама; .group-list видима и без утилиты.
			'.block',
			'.grid',
			'.visible',
			// Select задаёт .disabled свои opacity и pointer-events.
			'.disabled',
			'.disabled > *',
			// Вращение то же, что в mt-c: сброс его остановил бы.
			'.spin',
			// margin обнулён правилом `*` в app.css.
			'.label > * + *',
			// .table копии — div-список: табличных потомков нет.
			...['thead', 'th', 'td', 'tfoot', 'caption', 'tbody', 'tbody > :not(:last-child)'].map((d) => `.table ${d}`),
			// Меняет только gap ряда кнопок Placeholder; копия в него кнопок не кладёт.
			'.card .actions',
		];
		// @tailwindcss/node — та сборка, что и у @tailwindcss/vite; пакет tailwindcss в
		// корне node_modules старше и `@source not` не знает.
		const { compile } = await import('@tailwindcss/node');
		const { default: postcss } = await import('postcss');
		const compiler = await compile(readFileSync(join(srcDir, 'app.css'), 'utf8'), { base: srcDir, onDependency: () => {} });

		const used = new Set<string>();
		for (const f of allSvelte.filter((name) => name.startsWith(FIRC_UI))) {
			const markup = readFileSync(join(srcDir, f), 'utf8').replace(/<style[^>]*>[\s\S]*?<\/style>/g, '');
			for (const m of markup.matchAll(/\bclass(?:="([^"]*)"|=\{([^}]*)\}|:([\w-]+))/g))
				for (const name of (m[1] ?? m[2] ?? m[3]).match(/[a-zA-Z][\w-]*/g) ?? []) used.add(name);
		}
		const other = (readdirSync(srcDir, { recursive: true }) as string[])
			.filter((f) => f.endsWith('.css') && f !== 'app.css' && !f.startsWith(FIRC_UI))
			.map((f) => readFileSync(join(srcDir, f), 'utf8'));
		const css = postcss.parse([compiler.build([...used]), ...other].join('\n'));

		const tokens = readFileSync(join(srcDir, FIRC_UI, 'awgm-tokens.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '');
		const [, list, body] = tokens.match(/:is\(([^)]*)\):not\(html\)\s*\{((?:[^{}]|\{[^}]*\})*)\}/) ?? [];
		const covered = new Set(list.split(',').map((c) => c.trim()));
		const pseudos = new Set([...body.matchAll(/&(::[\w-]+)?(?=[\s,{])/g)].map((m) => m[1] ?? ''));
		expect(body).toContain('all: revert');
		if (/\.outline:not\(html\)\s*\{\s*outline: revert/.test(tokens)) covered.add('.outline');

		type Parent = { type: string; name?: string; params?: string; selectors?: string[]; parent?: unknown };
		const chain = (node: Parent): Parent[] => (node.parent ? [node, ...chain(node.parent as Parent)] : [node]);
		const seen = new Set<string>();
		const leaks = new Set<string>();
		css.walkRules((rule) => {
			const parents = chain(rule).slice(1);
			if (parents.some((p) => p.name?.endsWith('keyframes'))) return;
			const layered = parents.some((p) => p.type === 'atrule' && p.name === 'layer');
			// Вложенность: `&` — селектор родителя, без `&` — потомок.
			let selectors = rule.selectors;
			for (const p of parents.filter((x) => x.type === 'rule'))
				selectors = selectors.flatMap((s) => p.selectors!.map((up) => (s.includes('&') ? s.replaceAll('&', up) : `${up} ${s}`)));
			for (const sel of selectors) {
				if (sel.includes(':not(:where(.firc-ui *))')) continue; // сама исключает копию
				const classes = [...sel.matchAll(/\.([a-zA-Z][\w-]*)/g)].map((m) => m[1]);
				if (classes.length === 0 || !classes.every((c) => used.has(c))) continue;
				seen.add(sel);
				const m = sel.match(/^(\.[a-zA-Z][\w-]*)((?::(?!:)[\w-]+(?:\([^)]*\))?)*)(::[\w-]+)?$/);
				// Состояние вне слоя (0,2,0) сильнее сброса, в слое — слабее любого правила вне слоёв.
				const off = m && covered.has(m[1]) && pseudos.has(m[3] ?? '') && (layered || !m[2]);
				if (!off) leaks.add(sel);
			}
		});
		// Сборка настоящая: видны ядро Tailwind, Skeleton с псевдоэлементами и состояния.
		for (const sel of ['.ring', '.outline', '.del::before', '.card', '.checkbox:checked', '.bulk-bar']) expect([...seen]).toContain(sel);
		expect([...leaks].sort()).toEqual([...HARMLESS].sort());
	});
});
