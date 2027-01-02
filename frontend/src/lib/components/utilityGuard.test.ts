// Сторож: в коде, который входит в бандлы компонентов, нет утилит Tailwind. Их правила рождаются в CSS панели
// из её исходников: бандл с утилитой, которой в той панели нет, встал бы без вида.
import { compile } from '@tailwindcss/node';
import { readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { expect, it } from 'vitest';

const src = resolve('src');
const lib = join(src, 'lib');
const read = (...at: string[]) => readFileSync(join(...at), 'utf8');

/** Общие классы панели: их правила написаны руками и от состава исходников не зависят. */
const shared = ruled(read(src, 'app.css') + readdirSync(join(lib, 'styles')).map((f) => read(lib, 'styles', f)).join(''));

/** Классы, у которых в этом CSS есть правило. */
function ruled(css: string): Set<string> {
	return new Set([...css.matchAll(/\.([a-zA-Z][\w-]*)/g)].map(([, name]) => name));
}

async function utilities(): Promise<(name: string) => boolean> {
	const { build } = await compile(read(src, 'app.css'), { base: src, onDependency() {} });
	const known = new Map<string, boolean>();
	let size = build([]).length;
	return (name) => {
		if (!known.has(name)) {
			const before = size;
			size = build([name]).length;
			known.set(name, size !== before);
		}
		return known.get(name)!;
	};
}

function classes(markup: string): string[] {
	const listed = [...markup.matchAll(/\bclass="([^"]*)"/g)].flatMap(([, names]) => names.replace(/\{[^}]*\}/g, ' ').split(/\s+/));
	return [...new Set([...listed, ...[...markup.matchAll(/\bclass:([\w-]+)/g)].map(([, name]) => name)])].filter(Boolean);
}

it('в lib/ классы — свои или общие, не утилиты Tailwind', async () => {
	const isUtility = await utilities();
	const found = (readdirSync(lib, { recursive: true }) as string[])
		.filter((f) => f.endsWith('.svelte'))
		.flatMap((f) => {
			const source = read(lib, f);
			const [markup, css = ''] = source.split(/<style[^>]*>/);
			const own = ruled(css);
			return classes(markup)
				.filter((name) => !own.has(name) && !shared.has(name) && isUtility(name))
				.map((name) => `${f}: ${name}`);
		});
	expect(found).toEqual([]);
});
