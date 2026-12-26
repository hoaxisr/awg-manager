import { readFileSync } from 'node:fs';
import { expect, it } from 'vitest';
import { portReason, publicationReason } from './reasons';

const core = (file: string) => readFileSync(`../rust/crates/awgm-core/src/module/${file}.rs`, 'utf8');
/** Значение константы ядра: сменят текст там — страница перестанет его узнавать. */
const text = (file: string, name: string) => new RegExp(`^const ${name}: &str = "(.+)";`, 'm').exec(core(file))![1];

it('knows the reasons exactly as the core sends them', () => {
	expect(portReason(text('ports', 'LISTENING'))).toBe('Порт занят другой программой. Выберите другой на странице компонента.');
	expect(portReason(text('ports', 'GONE'))).toMatch(/^Правило удалили на роутере\./);
	expect(publicationReason('home', text('publications', 'FOREIGN'))).toMatch(/^Имя «home» уже занято/);
});

it('shows an unknown reason as a sentence', () => {
	expect(portReason('нет подключения к интернету')).toBe('Нет подключения к интернету.');
	expect(publicationReason('a', 'роутер молчит.')).toBe('Роутер молчит.');
});
