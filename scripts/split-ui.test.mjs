import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { ownerOfFeed, splitFiles } from './split-ui.mjs';

const SCRIPT = fileURLToPath(new URL('./split-ui.mjs', import.meta.url));

// Узлы синтетических манифестов: `hello/1` — узел модуля hello, `node/1` — узел оболочки.
const moduleOfEntry = (key) => /^(hello|other)\//.exec(key)?.[1] ?? null;

test('shell traversal skips module nodes', () => {
	const got = splitFiles(
		{
			app: { file: 'app.js', isEntry: true, dynamicImports: ['node/0', 'hello/1'] },
			'node/0': { file: 'n0.js', isEntry: true },
			'hello/1': { file: 'h1.js', isEntry: true, imports: ['own'] },
			own: { file: 'own.js' },
		},
		moduleOfEntry,
	);
	assert.deepEqual(got, { shell: ['app.js', 'n0.js'], modules: { hello: ['h1.js', 'own.js'] } });
});

test('shared chunk stays in shell', () => {
	const got = splitFiles(
		{
			'node/0': { file: 'n0.js', isEntry: true, imports: ['shared'] },
			'hello/1': { file: 'h1.js', isEntry: true, imports: ['shared'] },
			shared: { file: 'shared.js', css: ['shared.css'] },
		},
		moduleOfEntry,
	);
	assert.deepEqual(got, { shell: ['n0.js', 'shared.css', 'shared.js'], modules: { hello: ['h1.js'] } });
});

test('module-only chunk and css go to module', () => {
	const got = splitFiles(
		{
			'node/0': { file: 'n0.js', isEntry: true },
			'hello/1': { file: 'h1.js', isEntry: true, css: ['h1.css'], imports: ['static'], dynamicImports: ['lazy'] },
			static: { file: 'static.js', css: ['static.css'] },
			lazy: { file: 'lazy.js', assets: ['font.woff2'] },
		},
		moduleOfEntry,
	);
	assert.deepEqual(got, {
		shell: ['n0.js'],
		modules: { hello: ['font.woff2', 'h1.css', 'h1.js', 'lazy.js', 'static.css', 'static.js'] },
	});
});

test('nodes with same file counted once', () => {
	const got = splitFiles(
		{
			'node/0': { file: 'redirect.js', isEntry: true },
			'hello/1': { file: 'redirect.js', isEntry: true },
			'hello/2': { file: 'same.js', isEntry: true },
			'hello/3': { file: 'same.js', isEntry: true },
		},
		moduleOfEntry,
	);
	assert.deepEqual(got, { shell: ['redirect.js'], modules: { hello: ['same.js'] } });
});

test('chunk shared by two modules stays in shell', () => {
	const got = splitFiles(
		{
			'node/0': { file: 'n0.js', isEntry: true },
			'hello/1': { file: 'h1.js', isEntry: true, imports: ['pair'] },
			'other/2': { file: 'o2.js', isEntry: true, imports: ['pair'] },
			pair: { file: 'pair.js' },
		},
		moduleOfEntry,
	);
	assert.deepEqual(got, { shell: ['n0.js', 'pair.js'], modules: { hello: ['h1.js'], other: ['o2.js'] } });
});

test('module traversal skips nodes of other modules', () => {
	const got = splitFiles(
		{
			'node/0': { file: 'n0.js', isEntry: true },
			'hello/1': { file: 'h1.js', isEntry: true, dynamicImports: ['other/2'] },
			'other/2': { file: 'o2.js', isEntry: true },
		},
		moduleOfEntry,
	);
	assert.deepEqual(got, { shell: ['n0.js'], modules: { hello: ['h1.js'], other: ['o2.js'] } });
});

test('dangling manifest reference names the key', () => {
	assert.throws(
		() => splitFiles({ 'node/0': { file: 'n0.js', isEntry: true, imports: ['_gone.js'] } }, moduleOfEntry),
		/отсутствующую запись _gone\.js/,
	);
});

test('nothing lost', () => {
	const manifest = {
		app: { file: 'app.js', isEntry: true, dynamicImports: ['node/0', 'hello/1', 'other/2'] },
		'node/0': { file: 'n0.js', isEntry: true, imports: ['shared'], css: ['n0.css'] },
		'hello/1': { file: 'h1.js', isEntry: true, imports: ['shared', 'pair', 'own'] },
		'other/2': { file: 'o2.js', isEntry: true, imports: ['pair'], assets: ['o.woff2'] },
		shared: { file: 'shared.js' },
		pair: { file: 'pair.js', css: ['pair.css'] },
		own: { file: 'own.js', css: ['own.css'] },
		// Ни из одного входа не достижим — остаётся в оболочке, а не пропадает.
		'orphan.css': { file: 'orphan.css' },
	};
	const { shell, modules } = splitFiles(manifest, moduleOfEntry);
	const all = Object.values(manifest).flatMap((c) => [c.file, ...(c.css ?? []), ...(c.assets ?? [])]);
	// Сравнение списков, а не множеств: пересечение дало бы лишний элемент.
	assert.deepEqual([...shell, ...Object.values(modules).flat()].sort(), [...new Set(all)].sort());
});

test('real manifest cut', () => {
	const manifest = JSON.parse(readFileSync(new URL('./testdata/split-ui/manifest.json', import.meta.url), 'utf8'));
	const got = splitFiles(manifest, (key) => (key.endsWith('/nodes/3.js') ? 'hello' : null));
	assert.deepEqual(got, {
		shell: [
			'_app/immutable/assets/0.B_AYKfQ4.css',
			'_app/immutable/assets/AppShell.By73Pecn.css',
			'_app/immutable/chunks/BUApaBEI.js',
			'_app/immutable/chunks/CrvXt0-8.js',
			'_app/immutable/chunks/D12EQFGK.js',
			'_app/immutable/chunks/DMe5aZoo.js',
			'_app/immutable/chunks/Mjg1ny8C.js',
			'_app/immutable/entry/app.x7P_XYVI.js',
			'_app/immutable/entry/start.CK2AvIbS.js',
			'_app/immutable/nodes/0.D25kfhxv.js',
			'_app/immutable/nodes/1.DACUS7lC.js',
		],
		modules: { hello: ['_app/immutable/nodes/3.BbC1FPwO.js'] },
	});
});

// Каталог фронта после `vite build`: оболочка, модули hello и other, старый build-modules.
function fakeFrontend(t) {
	const dir = mkdtempSync(join(tmpdir(), 'split-ui-'));
	t.after(() => rmSync(dir, { recursive: true, force: true }));
	const put = (path, text) => {
		mkdirSync(dirname(join(dir, path)), { recursive: true });
		writeFileSync(join(dir, path), text);
	};
	const nodes = '.svelte-kit/generated/client-optimized/nodes';
	const node = (n, page) => put(`${nodes}/${n}.js`, `export { default as component } from "../../../../src/routes/${page}";`);
	node(0, '+layout.svelte');
	node(1, '(m-hello)/hello/+page.svelte');
	node(2, '(m-other)/other/+page.svelte');
	put('src/routes/(m-hello)/hello/+page.svelte', '');
	put('src/routes/(m-other)/other/+page.svelte', '');
	const manifest = {
		[`${nodes}/0.js`]: { file: '_app/immutable/n0.js', isEntry: true, imports: ['shared'] },
		[`${nodes}/1.js`]: { file: '_app/immutable/n1.js', isEntry: true, imports: ['shared'], css: ['_app/immutable/n1.css'] },
		[`${nodes}/2.js`]: { file: '_app/immutable/n2.js', isEntry: true },
		shared: { file: '_app/immutable/shared.js' },
	};
	put('.svelte-kit/output/client/.vite/manifest.json', JSON.stringify(manifest));
	for (const f of ['n0.js', 'n1.js', 'n1.css', 'n2.js', 'shared.js']) put(`build/_app/immutable/${f}`, f);
	put('build/index.html', '');
	put('build-modules/hello/ui/_app/immutable/old.js', 'прошлая сборка');
	return { dir, put, has: (p) => existsSync(join(dir, p)) };
}

const split = (dir) => execFileSync(process.execPath, [SCRIPT, dir], { encoding: 'utf8' });
const check = (dir) => spawnSync(process.execPath, [SCRIPT, dir, '--check'], { encoding: 'utf8' });

test('cli moves module files and drops previous build-modules', (t) => {
	const { dir, has } = fakeFrontend(t);
	const out = split(dir);
	assert.match(out, /^split-ui: hello — файлов: 2, байт: 11$/m);
	assert.match(out, /^split-ui: other — файлов: 1, байт: 5$/m);
	const hello = 'build-modules/hello/ui/_app/immutable';
	assert.equal(readFileSync(join(dir, hello, 'n1.js'), 'utf8'), 'n1.js');
	assert.ok(has(`${hello}/n1.css`) && has('build-modules/other/ui/_app/immutable/n2.js'));
	assert.ok(!has('build/_app/immutable/n1.js') && !has('build/_app/immutable/n1.css') && !has('build/_app/immutable/n2.js'));
	assert.ok(has('build/_app/immutable/n0.js') && has('build/_app/immutable/shared.js') && has('build/index.html'));
	assert.ok(!has(`${hello}/old.js`));
	assert.equal(check(dir).status, 0);
});

test('cli refuses second split and keeps modules', (t) => {
	const { dir, has } = fakeFrontend(t);
	split(dir);
	assert.throws(() => split(dir), /нет в build\/: _app\/immutable\/n1\.css/);
	assert.ok(has('build-modules/hello/ui/_app/immutable/n1.js'));
});

test('check accepts precompressed files', (t) => {
	const { dir } = fakeFrontend(t);
	split(dir);
	for (const f of ['build/_app/immutable/n0.js', 'build-modules/hello/ui/_app/immutable/n1.js'])
		renameSync(join(dir, f), join(dir, `${f}.gz`));
	const r = check(dir);
	assert.equal(r.status, 0, r.stderr);
});

test('check reports lost, duplicated and misplaced files', (t) => {
	const { dir, put } = fakeFrontend(t);
	split(dir);
	rmSync(join(dir, 'build/_app/immutable/shared.js'));
	put('build/_app/immutable/n1.js.gz', '');
	renameSync(
		join(dir, 'build-modules/other/ui/_app/immutable/n2.js'),
		join(dir, 'build-modules/hello/ui/_app/immutable/n2.js'),
	);
	const r = check(dir);
	assert.equal(r.status, 1);
	assert.deepEqual(r.stderr.trim().split('\n'), [
		'split-ui: _app/immutable/shared.js: должен быть в build, найден: нигде',
		'split-ui: _app/immutable/n1.js: должен быть в build-modules/hello/ui, найден: build, build-modules/hello/ui',
		'split-ui: _app/immutable/n2.js: должен быть в build-modules/other/ui, найден: build-modules/hello/ui',
	]);
});

test('module group without own files is refused', (t) => {
	const { dir, put, has } = fakeFrontend(t);
	split(dir);
	put('src/routes/(m-empty)/empty/+page.svelte', '');
	const r = check(dir);
	assert.equal(r.status, 1);
	assert.match(r.stderr, /у группы \(m-empty\) нет ни одного своего файла/);
	assert.throws(() => split(dir), /\(m-empty\)/);
	assert.ok(has('build-modules/hello/ui/_app/immutable/n1.js'));
});

test('check reports files and modules outside the plan', (t) => {
	const { dir, put } = fakeFrontend(t);
	split(dir);
	put('build-modules/hello/ui/_app/immutable/old.js.gz', '');
	put('build-modules/hello/note.txt', '');
	put('build-modules/gone/ui/_app/immutable/g.js', '');
	const r = check(dir);
	assert.equal(r.status, 1);
	assert.deepEqual(r.stderr.trim().split('\n').sort(), [
		'split-ui: build-modules/gone: такого модуля в сборке нет',
		'split-ui: build-modules/hello/note.txt: лишний файл',
		'split-ui: build-modules/hello/ui/_app/immutable/old.js.gz: лишний файл',
	]);
});

test('nested module group is refused with its path', (t) => {
	const { dir, put, has } = fakeFrontend(t);
	put('src/routes/(app)/(m-deep)/deep/+page.svelte', '');
	assert.throws(() => split(dir), /не на верхнем уровне: src\/routes\/\(app\)\/\(m-deep\)/);
	assert.ok(has('build/_app/immutable/n1.js'));
});

test('check without build-modules says what to run', (t) => {
	const { dir } = fakeFrontend(t);
	rmSync(join(dir, 'build-modules'), { recursive: true });
	const r = check(dir);
	assert.equal(r.status, 1);
	assert.equal(r.stderr, 'split-ui: нет build-modules/ — сначала npm run build:split\n');
});

test('bad arguments exit 2 and move nothing', (t) => {
	const { dir, has } = fakeFrontend(t);
	for (const args of [[], ['--check'], [dir, '--chek'], [dir, '--check', 'extra']]) {
		const r = spawnSync(process.execPath, [SCRIPT, ...args], { encoding: 'utf8' });
		assert.equal(r.status, 2, args.join(' '));
		assert.match(r.stderr, /^usage: /);
	}
	assert.ok(has('build/_app/immutable/n1.js') && has('build-modules/hello/ui/_app/immutable/old.js'));
});

test('cli refuses precompressed build and keeps previous build-modules', (t) => {
	const { dir, has } = fakeFrontend(t);
	const n1 = join(dir, 'build/_app/immutable/n1.js');
	renameSync(n1, `${n1}.gz`);
	assert.throws(() => split(dir), /нет в build\/: _app\/immutable\/n1\.js/);
	assert.ok(has('build-modules/hello/ui/_app/immutable/old.js') && has('build/_app/immutable/n1.css'));
});

test('a module feed the shell imports dynamically goes to the module', () => {
	const feed = 'src/lib/modules/hello/OverviewProxies.svelte';
	const got = splitFiles(
		{
			'node/0': { file: 'n0.js', isEntry: true, dynamicImports: [feed] },
			'hello/1': { file: 'h1.js', isEntry: true },
			[feed]: { file: 'feed.js', isDynamicEntry: true, imports: ['own'] },
			own: { file: 'own.js' },
		},
		(key) => moduleOfEntry(key) ?? ownerOfFeed(key),
	);
	assert.deepEqual(got, { shell: ['n0.js'], modules: { hello: ['feed.js', 'h1.js', 'own.js'] } });
	assert.equal(ownerOfFeed('src/lib/modules/hello/api.ts'), null);
});

test('a component with its own bundle is not cut, check wants its index.js and index.css', (t) => {
	const { dir, put, has } = fakeFrontend(t);
	put('src/lib/modules/own/entry.ts', '');
	split(dir);
	assert.ok(!has('build-modules/own'));
	assert.match(check(dir).stderr, /own\/ui\/index\.js: нет[^]*own\/ui\/index\.css: нет/);
	put('build-modules/own/ui/index.js.gz', '');
	put('build-modules/own/ui/index.css', '');
	put('build-modules/own/ui/Page-1.js', '');
	const r = check(dir);
	assert.equal(r.status, 0, r.stderr);
});
