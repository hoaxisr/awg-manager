// Сторож сборки оболочки: страницы компонентов и их тексты живут в бандлах (vite.component.ts), а не в ней.
import { existsSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import type { Plugin } from 'vite';

const MODULES = join(import.meta.dirname, 'src/lib/modules');
const MESSAGES = join(import.meta.dirname, 'src/lib/paraglide/messages');

/** Код компонента, нужный и без его страниц: выход из панели забывает пароли терминала. */
const SHARED = ['terminal/prefs.ts'];

interface Chunk {
	modules: Record<string, { renderedLength: number; renderedExports: string[] }>;
}

/** Что из принадлежащего компонентам `names` попало в куски сборки. */
export function foreignCode(names: string[], chunks: Chunk[]): string[] {
	const own = new RegExp(`^m_(${names.join('|')})_`);
	const found = new Set<string>();
	for (const [id, module] of chunks.flatMap((chunk) => Object.entries(chunk.modules))) {
		if (module.renderedLength === 0) continue;
		if (id.startsWith(`${MESSAGES}/`)) module.renderedExports.filter((key) => own.test(key)).forEach((key) => found.add(key));
		const file = id.startsWith(`${MODULES}/`) ? id.slice(MODULES.length + 1).split('?')[0] : '';
		if (names.includes(file.split('/')[0]) && !SHARED.includes(file)) found.add(`src/lib/modules/${file}`);
	}
	return [...found].sort();
}

export const shellOnly: Plugin = {
	name: 'awgm:shell-only',
	apply: 'build',
	generateBundle(_options, bundle) {
		if (this.environment.name !== 'client') return;
		// Компонент без entry.ts своих страниц не имеет: его вид рисует оболочка.
		const names = readdirSync(MODULES).filter((name) => existsSync(join(MODULES, name, 'entry.ts')));
		const found = foreignCode(names, Object.values(bundle).filter((file) => file.type === 'chunk'));
		if (found.length > 0) this.error(`в оболочку попало принадлежащее компонентам:\n${found.join('\n')}`);
	},
};
