import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { measure } from './file-size-gate.mjs';

const SCRIPT = fileURLToPath(new URL('./file-size-gate.mjs', import.meta.url));
const lines = (n) => Array.from({ length: n }, (_, i) => `// ${i}\n`).join('');
const withTests = (code, tests) => `${lines(code)}#[cfg(test)]\nmod tests {\n${lines(tests - 3)}}\n`;
const OLD = 'rust/crates/a/src/old.rs';

/** Прогон на свежем репозитории: база — `before`, затем `change(dir)` вторым коммитом. */
function gate(before, change) {
	const dir = mkdtempSync(join(tmpdir(), 'size-gate-'));
	const git = (...a) => execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', '-c', 'core.hooksPath=/dev/null', ...a], { cwd: dir });
	const put = (path, text) => {
		mkdirSync(dirname(join(dir, path)), { recursive: true });
		writeFileSync(join(dir, path), text);
	};
	try {
		git('init', '-q');
		for (const [p, t] of Object.entries({ keep: '', ...before })) put(p, t);
		git('add', '.');
		git('commit', '-qm', 'base');
		change({ put, move: (a, b) => renameSync(join(dir, a), join(dir, b)) });
		git('add', '.');
		git('commit', '-qm', 'change');
		const r = spawnSync('node', [SCRIPT, 'HEAD^1'], { cwd: dir, encoding: 'utf8' });
		return { code: r.status, err: r.stderr };
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
}

test('new file is held to the limit', () => {
	const at = (n) => gate({}, ({ put }) => put('rust/crates/a/src/new.rs', lines(n))).code;
	assert.deepEqual([at(500), at(501)], [0, 1]);
});

test('old big file may shrink but not grow', () => {
	const at = (n) => gate({ [OLD]: lines(900) }, ({ put }) => put(OLD, lines(n)));
	assert.equal(at(899).code, 0);
	const grown = at(901);
	assert.equal(grown.code, 1);
	assert.match(grown.err, /old\.rs: код — 901 строк, предел 500, было 900/);
});

test('renamed big file keeps its measure', () => {
	const to = 'rust/crates/a/src/moved.rs';
	const at = (n) => gate({ [OLD]: lines(900) }, ({ put, move }) => (move(OLD, to), put(to, lines(n)))).code;
	assert.deepEqual([at(900), at(901)], [0, 1]);
});

test('code and inline tests are measured apart', () => {
	const at = (code, tests) => gate({ [OLD]: withTests(900, 100) }, ({ put }) => put(OLD, withTests(code, tests))).err;
	assert.equal(at(800, 300), '');
	assert.match(at(800, 301), /тесты в файле — 301 строк, предел 300, было 100/);
});

test('limits follow the kind of file', () => {
	const max = (path) => measure(path, '').map((m) => m.max);
	assert.deepEqual(max('frontend/src/lib/A.svelte'), [300]);
	assert.deepEqual(max('frontend/src/lib/a.ts'), [500]);
	assert.deepEqual(max('frontend/src/lib/a.test.ts'), [1000]);
	assert.deepEqual(max('rust/crates/a/tests/serve.rs'), [1000]);
	assert.deepEqual(max('rust/crates/a/src/app_tests.rs'), [1000]);
	assert.deepEqual(max('frontend/src/lib/schemas.gen.ts'), []);
	assert.deepEqual(max('internal/api/x.go'), []);
});
