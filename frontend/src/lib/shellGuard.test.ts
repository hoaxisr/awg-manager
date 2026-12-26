import { expect, it } from 'vitest';
import { readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

// Вход один — ядра, связь — поток событий (panel.md B15, B31): имена оболочки 2.x не возвращаются.
const srcDir = resolve(process.cwd(), 'src');
const BANNED = /\b(authDisabled|serverOnline|healthMonitor)\b/;
// Клиент 2.x: конверт {success,data}, его загрузочные ручки и опрос по таймеру.
const CLIENT_2X = /\bsuccess\??:\s*(true|false|boolean)\b|\.success\s*&&\s*\w+\.data\b|\/boot-status|\/api\/health\b|\bpollInterval\b/;
const SKIP = ['lib/shellGuard.test.ts'];
const files = (readdirSync(srcDir, { recursive: true }) as string[]).filter(
	(f) => /\.(svelte|ts)$/.test(f) && !SKIP.includes(f) && !f.startsWith('lib/paraglide'),
);

it('в src/ нет имён оболочки 2.x', () => {
	expect(files.length).toBeGreaterThan(200);
	expect(files.filter((f) => BANNED.test(readFileSync(join(srcDir, f), 'utf8')))).toEqual([]);
});

it('shell_has_no_2x_client', () => {
	expect(files.filter((f) => !f.endsWith('.test.ts') && CLIENT_2X.test(readFileSync(join(srcDir, f), 'utf8')))).toEqual([]);
});
