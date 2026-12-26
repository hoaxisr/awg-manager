// Список туннелей живёт на /tunnels, «Обзор» — на /: «назад» не должно вести на «Обзор».
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';

const read = (p: string) => readFileSync(resolve(process.cwd(), p), 'utf8');

describe('список туннелей на /tunnels', () => {
	it.each(['src/routes/tunnels/[id]/test/+page.svelte', 'src/routes/system-tunnels/[name]/test/+page.svelte'])(
		'%s: «назад к списку» ведёт на /tunnels',
		(file) => {
			expect(read(file)).not.toMatch(/backHref="\/"/);
		},
	);
});
