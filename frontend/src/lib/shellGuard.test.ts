import { expect, it } from 'vitest';
import { readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

// Вход один — ядра, связь — поток событий (panel.md B15, B31): имена оболочки 2.x не возвращаются.
const srcDir = resolve(process.cwd(), 'src');
const BANNED = /\b(authDisabled|serverOnline|healthMonitor)\b/;
// schemas.gen.ts генерируется из swagger 2.x и уходит вместе с клиентом 2.x.
const SKIP = ['lib/shellGuard.test.ts', 'lib/api/schemas.gen.ts'];
const files = (readdirSync(srcDir, { recursive: true }) as string[]).filter(
	(f) => /\.(svelte|ts)$/.test(f) && !SKIP.includes(f) && !f.startsWith('lib/paraglide'),
);

it('в src/ нет имён оболочки 2.x', () => {
	expect(files.length).toBeGreaterThan(300);
	expect(files.filter((f) => BANNED.test(readFileSync(join(srcDir, f), 'utf8')))).toEqual([]);
});
