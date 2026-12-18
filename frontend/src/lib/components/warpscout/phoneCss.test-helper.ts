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
