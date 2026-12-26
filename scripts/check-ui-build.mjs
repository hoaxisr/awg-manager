// Проверка собранной оболочки: CSP и версия (panel.md B7, B12).
//   node scripts/check-ui-build.mjs <frontend-dir>   после npm run build:split
import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { gunzipSync } from 'node:zlib';

const dir = process.argv[2] ?? 'frontend';
const read = (name) => {
	const path = join(dir, 'build', name);
	return existsSync(`${path}.gz`) ? gunzipSync(readFileSync(`${path}.gz`)).toString() : readFileSync(path, 'utf8');
};
const fail = (message) => {
	console.error(`check-ui-build: ${message}`);
	process.exit(1);
};

const html = read('index.html');
const policy = /<meta http-equiv="content-security-policy" content="([^"]*)"/i.exec(html)?.[1];
if (!policy) fail('в index.html нет мета-тега CSP');
const scriptSrc = /(?:^|;)\s*script-src ([^;]*)/.exec(policy)?.[1] ?? '';
if (!scriptSrc.includes("'sha256-")) fail(`script-src без sha256: ${scriptSrc}`);
if (scriptSrc.includes("'unsafe-inline'")) fail(`script-src с 'unsafe-inline': ${scriptSrc}`);
// Строчный скрипт без своего хэша браузер не выполнит.
for (const [, attrs, body] of html.matchAll(/<script([^>]*)>([\s\S]*?)<\/script>/g)) {
	if (/\ssrc=/.test(attrs)) continue;
	const hash = `'sha256-${createHash('sha256').update(body).digest('base64')}'`;
	if (!scriptSrc.includes(hash)) fail(`строчный скрипт без хэша в script-src: ${body.trim().slice(0, 60)}`);
}

const want = readFileSync(join(dir, '..', 'VERSION'), 'utf8').trim();
const got = JSON.parse(read('_app/version.json')).version;
if (got !== want) fail(`_app/version.json: ${got}, а VERSION — ${want}`);
console.log(`check-ui-build: CSP и версия ${want} на месте`);
