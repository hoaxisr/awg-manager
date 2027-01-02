// Страницы компонентов — каждая в свой бандл build-modules/<имя>/ui:
//   npm run build:component <имя>…   или   -- --all — все, у кого есть entry.ts
import { existsSync, readdirSync } from 'node:fs';
import { build } from 'vite';
import { buildConfig } from '../vite.component.ts';

const DIR = 'src/lib/modules';
const has = (name) => existsSync(`${DIR}/${name}/entry.ts`);
const asked = process.argv.slice(2);
const names = asked[0] === '--all' ? readdirSync(DIR).filter(has) : asked;
const unknown = names.find((name) => !has(name));
if (names.length === 0 || unknown) {
	console.error(unknown ? `нет ${DIR}/${unknown}/entry.ts` : 'usage: npm run build:component <имя>… | -- --all');
	process.exit(2);
}
for (const name of names) await build(buildConfig(name));
