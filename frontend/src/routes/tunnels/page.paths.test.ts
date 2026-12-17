// Список туннелей живёт на /tunnels, «Обзор» — на /. Проверки на старый путь
// молча выключают автопроверку связности и задержки на странице списка.
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';

const read = (p: string) => readFileSync(resolve(process.cwd(), p), 'utf8');

describe('список туннелей на /tunnels', () => {
	it('автопроверки страницы списка завязаны на /tunnels, а не на /', () => {
		const src = read('src/routes/tunnels/+page.svelte');
		expect(src).not.toMatch(/pathname\s*===\s*'\/'|path\s*!==\s*'\/'/);
		// Две автопроверки: связь AWG (список) и задержки sing-box (подписки).
		expect(src.match(/pathname\s*===\s*'\/tunnels'/g)?.length ?? 0).toBeGreaterThanOrEqual(2);
	});

	it.each(['src/routes/tunnels/[id]/test/+page.svelte', 'src/routes/system-tunnels/[name]/test/+page.svelte'])(
		'%s: «назад к списку» ведёт на /tunnels',
		(file) => {
			expect(read(file)).not.toMatch(/backHref="\/"/);
		},
	);
});
