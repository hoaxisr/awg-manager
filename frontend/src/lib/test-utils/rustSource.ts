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

/** Коды причин из перечисления ядра: имя на проводе и параметры — вариант с `details.x` в описании. */
export function rustReasonCodes(path: string, name: string) {
	const body = new RegExp(`pub enum ${name} \\{\\n([^]*?)\\n\\}`).exec(rustSource(path))![1];
	const codes = Array.from(body.matchAll(/((?: +\/\/\/.*\n)*) +(\w+),/g), ([, doc, variant]) => ({
		code: variant.replace(/(?!^)[A-Z]/g, '_$&').toLowerCase(),
		params: Array.from(doc.matchAll(/details\.(\w+)/g), (p) => p[1]),
	}));
	// Строка, не похожая на вариант, выпала бы из проверки молча.
	if (codes.length !== body.split('\n').filter((l) => !l.includes('///')).length) throw new Error(`${name}: не все варианты разобраны`);
	return codes;
}
