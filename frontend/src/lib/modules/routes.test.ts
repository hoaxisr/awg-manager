import { existsSync, readdirSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { MODULE_ROUTES, moduleOf } from './routes';

const ROUTES_DIR = resolve(process.cwd(), 'src/routes');

describe('таблица адресов модулей (B14)', () => {
	it('routes_table_matches_groups', () => {
		const groups = readdirSync(ROUTES_DIR)
			.map((entry) => /^\(m-(.+)\)$/.exec(entry)?.[1])
			.filter((name): name is string => name !== undefined);
		expect(groups.length).toBeGreaterThan(0);

		// У каждой группы — манифест с непустым ui.routes.
		expect([...new Set(MODULE_ROUTES.map((r) => r.module))].sort()).toEqual(groups.sort());
		// У каждого ui.routes — страница в своей группе.
		for (const { prefix, module } of MODULE_ROUTES)
			expect(existsSync(resolve(ROUTES_DIR, `(m-${module})`, `.${prefix}`, '+page.svelte')), `${module}: ${prefix}`).toBe(true);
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
