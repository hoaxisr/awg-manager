/** Тело блока `@media (max-width: 760px)` из исходника компонента (по балансу скобок). */
export function phoneBlock(source: string): string {
	const start = source.indexOf('@media (max-width: 760px)');
	if (start < 0) throw new Error('no phone media block');
	const open = source.indexOf('{', start);
	let depth = 0;
	for (let i = open; i < source.length; i++) {
		if (source[i] === '{') depth++;
		else if (source[i] === '}' && --depth === 0) return source.slice(open + 1, i);
	}
	throw new Error('unbalanced phone media block');
}

/**
 * Тело правила `selector { … }` из CSS: блока <style> исходника компонента,
 * app.css или результата phoneBlock. Правило по регулярке есть и тогда, когда
 * селектор ни к чему не применяется, поэтому `el` обязателен: селектор должен
 * совпасть с отрисованным элементом, иначе тест падает (мёртвый селектор).
 * Псевдоэлементы (`::placeholder`) и обёртка `:global(…)` при сверке снимаются.
 */
export function ruleFor(css: string, selector: string, el: Element | null | undefined): string {
	const style = css.includes('<style>') ? css.slice(css.indexOf('<style>')) : css;
	const esc = selector.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
	const body = new RegExp(`(?:^|[\\s,}])${esc}\\s*\\{([^}]*)\\}`).exec(style)?.[1];
	if (body === undefined) throw new Error(`no rule ${selector}`);
	if (!el) throw new Error(`no element for ${selector}`);
	if (!el.matches(liveSelector(selector))) throw new Error(`rule ${selector} does not apply to <${el.tagName.toLowerCase()} class="${el.className}">`);
	return body;
}

/** Селектор, каким его видит DOM: без `:global(…)` и псевдоэлементов. */
function liveSelector(selector: string): string {
	return selector.replace(/:global\(([^)]*)\)/g, '$1').replace(/::[\w-]+/g, '');
}

export interface PhoneGrid {
	/** Значение `grid-template-areas` правила, применённого к строке. */
	areas: string;
	/** Ячейка строки для каждой области сетки. */
	cells: Map<string, Element>;
	/** Элементы строки (и она сама), которые телефонный блок скрывает. */
	hidden: Element[];
}

/**
 * Телефонная сетка строки таблицы, сверенная с отрисованной строкой `row`.
 * Падает, если правило с `grid-template-areas` к строке не применяется, если
 * правило с `grid-area` не совпадает ни с одним элементом строки или если у
 * области сетки нет ячейки: мёртвый селектор не проходит.
 */
export function phoneGrid(source: string, row: Element): PhoneGrid {
	const rules = [...phoneBlock(source).matchAll(/([^{}]+)\{([^{}]*)\}/g)].map((r) => ({
		selector: r[1].trim(),
		body: r[2],
	}));
	const inRow = (sel: string) => [row, ...row.querySelectorAll('*')].filter((e) => e.matches(liveSelector(sel)));

	const areasRule = rules.find((r) => /grid-template-areas:/.test(r.body));
	if (!areasRule) throw new Error('no grid-template-areas in the phone block');
	const areas = /grid-template-areas:([^;]*);/.exec(ruleFor(phoneBlock(source), areasRule.selector, row))![1];

	const cells = new Map<string, Element>();
	for (const r of rules) {
		const area = /grid-area:\s*([\w-]+)/.exec(r.body)?.[1];
		if (!area) continue;
		const [el] = inRow(r.selector);
		if (!el) throw new Error(`phone rule ${r.selector} (grid-area: ${area}) matches nothing in the row`);
		cells.set(area, el);
	}
	for (const name of new Set(areas.match(/[\w-]+/g) ?? [])) {
		if (!cells.has(name)) throw new Error(`grid area ${name} has no cell in the row`);
	}

	const hidden = rules.filter((r) => /display:\s*none/.test(r.body)).flatMap((r) => inRow(r.selector));
	return { areas, cells, hidden };
}

/**
 * Элементы строки, которые телефонный блок скрывает. В отличие от `phoneGrid`
 * не требует ячеек под все области сетки: у таблиц без колонок «Тип»/«Состояние»
 * этих ячеек нет.
 */
export function phoneHidden(source: string, row: Element): Element[] {
	const rules = [...phoneBlock(source).matchAll(/([^{}]+)\{([^{}]*)\}/g)].map((r) => ({
		selector: r[1].trim(),
		body: r[2],
	}));
	return rules
		.filter((r) => /display:\s*none/.test(r.body))
		.flatMap((r) => [row, ...row.querySelectorAll('*')].filter((e) => e.matches(liveSelector(r.selector))));
}
