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

/** Селекторы всех правил телефонного блока, где `display: none` стоит в любом месте тела. */
export function phoneHidden(source: string): string[] {
	return [...phoneBlock(source).matchAll(/([^{}]+)\{([^{}]*)\}/g)]
		.filter((r) => /display:\s*none/.test(r[2]))
		.map((r) => r[1].trim());
}

/** Значение `grid-template-areas` телефонного блока. */
export function phoneAreas(source: string): string {
	return /grid-template-areas:([^;]*);/.exec(phoneBlock(source))?.[1] ?? '';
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
	const live = selector.replace(/:global\(([^)]*)\)/g, '$1').replace(/::[\w-]+/g, '');
	if (!el.matches(live)) throw new Error(`rule ${selector} does not apply to <${el.tagName.toLowerCase()} class="${el.className}">`);
	return body;
}
