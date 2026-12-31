import { describe, expect, it } from 'vitest';
import { coreFailure, type CoreFailed } from './coreFailure';

const failed = (patch: Partial<CoreFailed>): CoreFailed => ({ version: '3.0.1', stage: 'install', code: 'internal', message: 'сценарий прерван', ...patch });
const KEPT = 'Осталась прежняя версия, она работает.';

describe('coreFailure', () => {
	it('место до загрузки — с числами', () => {
		const f = coreFailure(failed({ stage: 'download', code: 'no_space', need: 25165824, have: 11534336 }), false);
		expect(f.title).toBe('Не хватает места на диске.');
		expect(f.body).toBe(`Нужно 24 МБ, свободно 11 МБ. ${KEPT}`);
		expect(f.technical).toBe('');
	});

	it('место при загрузке без чисел — что сделать', () => {
		const f = coreFailure(failed({ stage: 'download', code: 'no_space' }), false);
		expect(f.body).toMatch(/^Освободите место/);
		expect(f.body).not.toContain('Нужно');
	});

	it('`space` посреди установки не обещает, что повтор поможет', () => {
		const f = coreFailure(failed({ hint: 'space' }), false);
		expect(f.title).toBe('Не хватило места во время установки.');
		expect(f.body).not.toMatch(/повтор/i);
	});

	it('`lock`', () => {
		expect(coreFailure(failed({ hint: 'lock' }), false).title).toBe('opkg занят другой установкой.');
	});

	it('`dns`', () => {
		expect(coreFailure(failed({ hint: 'dns' }), false).title).toBe('Роутер не скачал списки пакетов.');
	});

	it('отказ загрузки и сумма — словами компонентов', () => {
		expect(coreFailure(failed({ code: 'download_failed' }), false).title).toBe('Архив не скачался.');
		expect(coreFailure(failed({ code: 'hash_mismatch' }), false).title).toBe('Архив повреждён.');
	});

	it('прочее — общий текст, причины ядра и код `opkg` под раскрытием', () => {
		const f = coreFailure(failed({ opkgCode: 255, errors: ['opkg_install_pkg: x'] }), false);
		expect(f.title).toBe('Не удалось установить новую версию.');
		expect(f.body).toBe(KEPT);
		expect(f.technical).toBe('сценарий прерван\nopkg_install_pkg: x\nopkg: код 255');
	});

	it('установка прошла наполовину — прежнюю версию не обещаем', () => {
		expect(coreFailure(failed({}), true).body).toBe('');
	});
});
