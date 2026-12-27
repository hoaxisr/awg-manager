import { expect, it } from 'vitest';
import { rustSource } from '$lib/test-utils/rustSource';
import { portReason, publicationReason } from './reasons';

const core = rustSource('awgm-core/src/module');
/** Значение константы ядра: сменят текст там — страница перестанет его узнавать. */
const text = (name: string) => new RegExp(`^(?:pub(?:\\(.+?\\))? )?const ${name}: &str = "(.+)";`, 'm').exec(core)![1];

it('knows the reasons exactly as the core sends them', () => {
	expect(portReason(text('LISTENING'))).toBe('Порт занят другой программой. Выберите другой на странице компонента.');
	expect(portReason(text('GONE'))).toMatch(/^Правило удалили на роутере\./);
	expect(publicationReason('home', text('FOREIGN'))).toMatch(/^Имя «home» уже занято/);
});

it('shows an unknown reason as a sentence', () => {
	expect(portReason('нет подключения к интернету')).toBe('Нет подключения к интернету.');
	expect(publicationReason('a', 'роутер молчит.')).toBe('Роутер молчит.');
});
