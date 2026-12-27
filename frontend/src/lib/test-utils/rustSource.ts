import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';

/** Исходник Rust: файл или весь каталог с подкаталогами. Каталог — чтобы тест не зависел от того, в каком файле лежит строка. */
export function rustSource(path: string): string {
	const full = join('../rust/crates', path);
	if (statSync(full).isFile()) return readFileSync(full, 'utf8');
	return readdirSync(full, { recursive: true, encoding: 'utf8' })
		.filter((file) => file.endsWith('.rs'))
		.map((file) => readFileSync(join(full, file), 'utf8'))
		.join('\n');
}
