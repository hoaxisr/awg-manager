// Разрез одной сборки SvelteKit на оболочку и модули (ADR-0018, rust/MODULES.md §6).
//
//   node scripts/split-ui.mjs <frontend-dir>          перенести файлы модулей из build/
//                                                     в build-modules/<имя>/ui/
//   node scripts/split-ui.mjs <frontend-dir> --check  проверить уже разрезанную сборку
//
// Компонент с `entry.ts` собирается своим бандлом (frontend/vite.component.ts): разрез его не касается, --check
// требует от него index.js и index.css.
//
// Запускать до precompress: перенос ищет исходные файлы, а не .gz. --check понимает и то, и другое.
import { existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, statSync } from 'node:fs';
import { basename, dirname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const MANIFEST = '.svelte-kit/output/client/.vite/manifest.json';
const NODE_KEY = /^\.svelte-kit\/generated\/client-optimized\/nodes\/\d+\.js$/;
// Кусок модуля, который оболочка подгружает сама (карточка «Прокси» на «Обзоре»): уезжает в модуль,
// хоть и достижим из оболочки динамическим импортом.
export const ownerOfFeed = (key) => /^src\/lib\/modules\/([a-z][a-z0-9]{1,15})\/OverviewProxies\.svelte$/.exec(key)?.[1] ?? null;

/**
 * Делит файлы манифеста Vite. Файл уходит в модуль, только если достижим из узлов ровно одного
 * модуля и не достижим из оболочки; всё остальное, в том числе недостижимое, — оболочка.
 * Счёт по именам файлов: у двух узлов с одинаковым содержимым файл один.
 */
export function splitFiles(manifest, moduleOfEntry) {
	const filesOf = (chunk) => [chunk.file, ...(chunk.css ?? []), ...(chunk.assets ?? [])];

	// Чужие узлы обход пропускает: на все узлы ссылается app.js, и без пропуска
	// оболочке достались бы и страницы модулей.
	const reach = (roots, owner) => {
		const seen = new Set();
		const files = new Set();
		const queue = [...roots];
		while (queue.length > 0) {
			const key = queue.pop();
			const keyOwner = moduleOfEntry(key);
			if (seen.has(key) || (keyOwner !== null && keyOwner !== owner)) continue;
			seen.add(key);
			const chunk = manifest[key];
			if (!chunk) throw new Error(`манифест ссылается на отсутствующую запись ${key}`);
			for (const file of filesOf(chunk)) files.add(file);
			queue.push(...(chunk.imports ?? []), ...(chunk.dynamicImports ?? []));
		}
		return files;
	};

	const keys = Object.keys(manifest);
	const names = [...new Set(keys.map(moduleOfEntry).filter((name) => name !== null))].sort();
	const shellReach = reach(keys.filter((key) => manifest[key].isEntry), null);
	const moduleReach = names.map((name) => reach(keys.filter((key) => moduleOfEntry(key) === name), name));

	const shell = [];
	const modules = Object.fromEntries(names.map((name) => [name, []]));
	for (const file of [...new Set(keys.flatMap((key) => filesOf(manifest[key])))].sort()) {
		const owners = names.filter((_, i) => moduleReach[i].has(file));
		if (owners.length === 1 && !shellReach.has(file)) modules[owners[0]].push(file);
		else shell.push(file);
	}
	return { shell, modules };
}

/** План разреза сборки в `dir`; группа `(m-*)` без своих файлов — ошибка. */
function planOf(dir) {
	const manifest = JSON.parse(readFileSync(join(dir, MANIFEST), 'utf8'));
	const owners = new Map();
	for (const key of Object.keys(manifest).filter((k) => NODE_KEY.test(k)))
		owners.set(key, /src\/routes\/\(m-([a-z][a-z0-9]{1,15})\)\//.exec(readFileSync(join(dir, key), 'utf8'))?.[1] ?? null);
	const plan = splitFiles(manifest, (key) => owners.get(key) ?? ownerOfFeed(key));

	// Группы — из дерева маршрутов, а не из плана: если SvelteKit сменит форму узлов,
	// план модулей не увидит и промолчит.
	for (const entry of readdirSync(join(dir, 'src/routes'), { recursive: true })) {
		const name = /^\(m-(.*)\)$/.exec(basename(entry))?.[1];
		if (name === undefined) continue;
		if (entry !== basename(entry)) throw new Error(`группа модуля не на верхнем уровне: src/routes/${entry}`);
		if (!plan.modules[name]?.length)
			throw new Error(`у группы ${entry} нет ни одного своего файла в сборке`);
	}
	return plan;
}

/** Компоненты со своим бандлом. */
const bundled = (dir) => {
	const root = join(dir, 'src/lib/modules');
	return existsSync(root) ? readdirSync(root).filter((name) => existsSync(join(root, name, 'entry.ts'))) : [];
};

const uiDir = (name) => `build-modules/${name}/ui`;

function split(dir) {
	const { modules } = planOf(dir);
	// До удаления прошлого результата: повторный разрез той же сборки стёр бы модули.
	for (const file of Object.values(modules).flat())
		if (!existsSync(join(dir, 'build', file))) throw new Error(`нет в build/: ${file} (сборка уже разрезана или сжата?)`);

	rmSync(join(dir, 'build-modules'), { recursive: true, force: true });
	mkdirSync(join(dir, 'build-modules'));
	for (const [name, files] of Object.entries(modules)) {
		let bytes = 0;
		for (const file of files) {
			const to = join(dir, uiDir(name), file);
			mkdirSync(dirname(to), { recursive: true });
			renameSync(join(dir, 'build', file), to);
			bytes += statSync(to).size;
		}
		console.log(`split-ui: ${name} — файлов: ${files.length}, байт: ${bytes}`);
	}
}

/** Каждый файл манифеста лежит ровно в одном месте — своём, а в build-modules нет ничего другого. */
function check(dir) {
	if (!existsSync(join(dir, 'build-modules'))) throw new Error('нет build-modules/ — сначала npm run build:split');
	const { shell, modules } = planOf(dir);
	const places = ['build', ...readdirSync(join(dir, 'build-modules')).map(uiDir)];
	const problems = [];
	const verify = (file, want) => {
		const found = places.filter((p) => existsSync(join(dir, p, file)) || existsSync(join(dir, p, `${file}.gz`)));
		if (found.length !== 1 || found[0] !== want)
			problems.push(`${file}: должен быть в ${want}, найден: ${found.join(', ') || 'нигде'}`);
	};
	for (const file of shell) verify(file, 'build');
	for (const [name, files] of Object.entries(modules)) for (const file of files) verify(file, uiDir(name));

	const own = bundled(dir);
	for (const name of own)
		for (const file of ['index.js', 'index.css'])
			if (!existsSync(join(dir, uiDir(name), file)) && !existsSync(join(dir, uiDir(name), `${file}.gz`))) problems.push(`${uiDir(name)}/${file}: нет — npm run build:component ${name}`);

	// Файл плана не на своём месте уже назван выше.
	const planned = new Set([...shell, ...Object.values(modules).flat()].map((file) => join('ui', file)));
	for (const name of readdirSync(join(dir, 'build-modules')).filter((name) => !own.includes(name))) {
		if (!Object.hasOwn(modules, name)) {
			problems.push(`build-modules/${name}: такого модуля в сборке нет`);
			continue;
		}
		for (const entry of readdirSync(join(dir, 'build-modules', name), { recursive: true, withFileTypes: true })) {
			if (entry.isDirectory()) continue;
			const path = relative(join(dir, 'build-modules', name), join(entry.parentPath, entry.name));
			if (!planned.has(path.replace(/\.gz$/, ''))) problems.push(`build-modules/${name}/${path}: лишний файл`);
		}
	}

	for (const problem of problems) console.error(`split-ui: ${problem}`);
	if (problems.length > 0) return false;
	const counts = Object.entries(modules).map(([name, files]) => `${name} ${files.length}`);
	console.log(`split-ui: проверено — ${[`оболочка ${shell.length}`, ...counts].join(', ')}`);
	return true;
}

if (process.argv[1] && realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) {
	const [dir, flag, ...rest] = process.argv.slice(2);
	if (!dir || dir.startsWith('-') || rest.length > 0 || (flag !== undefined && flag !== '--check')) {
		console.error('usage: node scripts/split-ui.mjs <frontend-dir> [--check]');
		process.exit(2);
	}
	try {
		if (flag) process.exitCode = check(dir) ? 0 : 1;
		else split(dir);
	} catch (e) {
		console.error(`split-ui: ${e.message}`);
		process.exitCode = 1;
	}
}
