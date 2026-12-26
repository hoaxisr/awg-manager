// Большие файлы не растут, новые большими не рождаются (rust/AGENTS.md, «Размер файлов и повторы»).
// Списка исключений нет: сравнение — с базой. `node scripts/file-size-gate.mjs <ref>`; код 1 — есть нарушения.
import { execFileSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';

const RUST = /^rust\/crates\/.*\.rs$/;
const FRONT = /^frontend\/src\/.*\.(svelte|ts|css)$/;
const TEST = /\.test\.ts$|\.test-helper\.ts$|\/tests\/|(^|[/_])tests?\.rs$/;
const GENERATED = /\.gen\.ts$/;
/** Начало модуля тестов в конце файла. */
const TESTS_START = /^#\[cfg\(test\)\]\n(#\[.*\]\n)*(pub(\([a-z]+\))? )?mod \w+ \{$/m;

/** Меры файла: что меряется, строк, предел. Пусто — файл не наш. */
export function measure(path, text) {
	if (GENERATED.test(path) || !(RUST.test(path) || FRONT.test(path))) return [];
	const lines = (s) => s.split('\n').length - 1;
	if (TEST.test(path)) return [{ what: 'тесты', lines: lines(text), max: 1000 }];
	if (FRONT.test(path)) return [{ what: 'код', lines: lines(text), max: path.endsWith('.svelte') ? 300 : 500 }];
	const at = text.search(TESTS_START);
	if (at < 0) return [{ what: 'код', lines: lines(text), max: 500 }];
	return [
		{ what: 'код', lines: lines(text.slice(0, at)), max: 500 },
		{ what: 'тесты в файле', lines: lines(text.slice(at)), max: 300 },
	];
}

/** Нарушения: мера выше предела и больше, чем в базе (`was` — текст в базе или `null`). */
export function violations(path, text, was) {
	const before = new Map((was === null ? [] : measure(path, was)).map((m) => [m.what, m.lines]));
	return measure(path, text)
		.filter((m) => m.lines > m.max && m.lines > (before.get(m.what) ?? 0))
		.map((m) => `${path}: ${m.what} — ${m.lines} строк, предел ${m.max}${before.get(m.what) ? `, было ${before.get(m.what)}` : ''}`);
}

function main(base) {
	const git = (...args) => execFileSync('git', args, { encoding: 'utf8', maxBuffer: 1 << 28 });
	// Поля через NUL: статус, путь; у переименованного — прежний и новый.
	const f = git('diff', '-z', '-M', '--name-status', '--diff-filter=AMR', base, 'HEAD').split('\0');
	const bad = [];
	for (let i = 0; i + 1 < f.length; ) {
		const [status, from] = [f[i], f[i + 1]];
		const path = status.startsWith('R') ? f[i + 2] : from;
		i += status.startsWith('R') ? 3 : 2;
		if (measure(path, '').length === 0) continue;
		bad.push(...violations(path, git('show', `HEAD:${path}`), status === 'A' ? null : git('show', `${base}:${from}`)));
	}
	if (bad.length === 0) return 0;
	console.error(`${bad.join('\n')}\n\nФайл уже больше предела не растёт, новый его не превышает: вынеси новое в свой файл (rust/AGENTS.md).`);
	return 1;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
	if (!process.argv[2]) throw new Error('нужна база: node scripts/file-size-gate.mjs <ref>');
	process.exitCode = main(process.argv[2]);
}
