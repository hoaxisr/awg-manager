import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { MODULE_ROUTES, moduleOf } from './routes';

const ROUTES_DIR = resolve(process.cwd(), 'src/routes');

describe('таблица адресов модулей (B14)', () => {
	it('routes_table_matches_groups', () => {
		const groups = readdirSync(ROUTES_DIR)
			.map((entry) => /^\(m-(.+)\)$/.exec(entry)?.[1])
			.filter((name): name is string => name !== undefined);
		const bundled = (module: string) => existsSync(resolve('src/lib/modules', module, 'entry.ts'));
		const modules = [...new Set(MODULE_ROUTES.map((r) => r.module))].sort();

		// У каждой группы — манифест с непустым ui.routes; у своего бандла группы нет.
		expect(modules.filter((module) => !bundled(module))).toEqual(groups.sort());
		// У каждого ui.routes — страница: в своей группе или та, что открывает бандл этого модуля.
		for (const { prefix, module } of MODULE_ROUTES) {
			const page = bundled(module) ? resolve(ROUTES_DIR, `.${prefix}`, '[...path]/+page.svelte') : resolve(ROUTES_DIR, `(m-${module})`, `.${prefix}`, '+page.svelte');
			expect(existsSync(page), `${module}: ${prefix}`).toBe(true);
			if (bundled(module)) expect(readFileSync(page, 'utf8')).toContain(`name="${module}" base="${prefix}"`);
		}
	});

	it('module_of_by_segment', () => {
		expect(moduleOf('/engine/shoes')).toBe('shoes');
		expect(moduleOf('/engine/shoes/x')).toBe('shoes');
		expect(moduleOf('/engine/shoesx')).toBeNull();
		expect(moduleOf('/engine')).toBeNull();
		expect(moduleOf('/')).toBeNull();
		expect(moduleOf('/x/x-foo/a')).toBe('x-foo');
		expect(moduleOf('/x/x-foo')).toBe('x-foo');
		expect(moduleOf('/x/')).toBeNull();
	});
});
