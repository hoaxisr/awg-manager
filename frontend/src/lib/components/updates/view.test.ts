import { afterEach, describe, expect, it } from 'vitest';
import type { ModuleError, ModuleRow, Progress } from '$lib/api/coreModules';
import { ApiError } from '$lib/api/core';
import { locale } from '$lib/i18n';
import { failure } from '$lib/utils/failure';
import { applying, both, catalog, entry, row, single } from './fixtures.test-helper';
import { actionLabel, carryChecked, failures, initialChecked, pickGroups, pickSummary, refusal, tableRows, thirdFailure, toggle } from './view';

const MIB = 1024 * 1024;

afterEach(() => locale.set('ru'));

describe('tableRows', () => {
	const shown = (r: ModuleRow, list: ModuleRow[] = []) => {
		const { tone, status, more } = tableRows([r, ...list], catalog(), null, 'ru')[0];
		return [tone, status, more];
	};

	it('tableRows maps every state', () => {
		expect(shown(row('a'))).toEqual(['ok', 'Работает', null]);
		expect(shown(row('a', { state: 'starting' }))).toEqual(['off', 'Запускается', 'details']);
		expect(shown(row('a', { state: 'stopped', actions: ['start', 'reset'] }))).toEqual(['off', 'Остановлен', 'details']);
		expect(shown(row('a', { state: 'failed', actions: ['start', 'reset', 'install', 'uninstall'], reason: 'E x' }))).toEqual([
			'err',
			'Остановился',
			'reason',
		]);
		expect(shown(row('a', { state: 'outdated', actions: ['reset', 'install', 'uninstall'] }))).toEqual([
			'warn',
			'Ждёт обновления',
			'details',
		]);
		const gone = row('a', { state: 'outdated', actions: ['reset', 'uninstall'], reason: 'в этом выпуске его нет' });
		expect(shown(gone)).toEqual(['warn', 'в этом выпуске его нет', 'details']);
	});

	it('damaged files are told from a stopped component, with or without a version', () => {
		const broken = { state: 'failed', actions: ['install', 'uninstall'] } as const;
		expect(shown(row('a', { ...broken, actions: [...broken.actions], version: undefined }))).toEqual(['err', 'Файлы повреждены', 'reason']);
		expect(shown(row('a', { ...broken, actions: [...broken.actions] }))).toEqual(['err', 'Файлы повреждены', 'reason']);
		// Идёт операция — действий нет ни у кого.
		expect(shown(row('a', { state: 'failed', actions: [] }))).toEqual(['err', 'Остановился', 'reason']);
	});

	it('waiting names the component by title and anything else by id', () => {
		const waits = (kind: string, id: string) => row('a', { state: 'waiting', waitingFor: { kind, id } });
		expect(shown(waits('module', 'tg'), [row('tg', { title: both('Телеграм') })])[1]).toBe('Ждёт: Телеграм');
		expect(shown(waits('iface', 'Wireguard0'))).toEqual(['warn', 'Ждёт: Wireguard0', 'details']);
	});

	describe('operation', () => {
		const cat = (over = {}) =>
			catalog({
				modules: [entry('tg', { title: both('Телеграм'), description: both('Прокси') })],
				installed: { terminal: { diskBytes: 600 } },
				operation: applying([
					{ name: 'terminal', kind: 'uninstall', state: 'done' },
					{ name: 'tg', kind: 'install', state: 'running' },
					{ name: 'firc', kind: 'install', state: 'pending' },
				]),
				...over,
			});
		const at = (p: Progress | null, name = 'tg') => tableRows([], cat(), p, 'ru').find((r) => r.name === name);

		it('tableRows shows progress of the running step', () => {
			const p: Progress = { name: 'tg', step: 'download', done: 4194304, total: 9437184 };
			expect(at(p)).toEqual({
				name: 'tg',
				title: 'Телеграм',
				description: 'Прокси',
				href: null,
				thirdParty: false,
				tone: 'busy',
				status: 'Скачивается, 4 из 9 МБ',
				more: null,
				diskBytes: null,
			});
			expect(at({ ...p, done: 0.25 * MIB, total: 0.5 * MIB })?.status).toBe('Скачивается, 0,3 из 0,5 МБ');
			expect(at({ name: 'tg', step: 'verify', done: 0, total: 0 })?.status).toBe('Проверяется');
			expect(at({ name: 'tg', step: 'unpack', done: 1, total: 2 })?.status).toBe('Распаковывается');
			expect(at({ name: 'tg', step: 'start', done: 0, total: 0 })?.status).toBe('Запускается');
			expect(at(null)?.status).toBe('Устанавливается');
			// Ход другого компонента.
			expect(at({ ...p, name: 'firc' })?.status).toBe('Устанавливается');
		});

		it('pending steps wait, finished ones show the component itself', () => {
			expect(at(null, 'firc')).toMatchObject({ tone: 'off', status: 'Ждёт очереди', more: null });
			expect(at(null, 'terminal')).toBeUndefined();
			const removing = catalog({ operation: applying([{ name: 'a', kind: 'uninstall', state: 'running' }]) });
			expect(tableRows([row('a', { actions: [] })], removing, null, 'ru')[0]).toMatchObject({ tone: 'busy', status: 'Удаляется', more: null });
		});

		it('an aborted set no longer promises its unstarted steps', () => {
			const op = applying(
				[
					{ name: 'tg', kind: 'install', state: 'running' },
					{ name: 'firc', kind: 'install', state: 'pending' },
				],
				{ cancellable: false },
			);
			expect(tableRows([], cat({ operation: op }), null, 'ru').map((r) => r.name)).toEqual(['tg']);
		});

		it('a single operation has no steps and still marks its row', () => {
			const only = (kind: 'install' | 'uninstall' | 'probe') =>
				tableRows([row('a', { actions: [] })], catalog({ operation: single('a', kind) }), null, 'ru')[0].status;
			expect(only('install')).toBe('Устанавливается');
			expect(only('uninstall')).toBe('Удаляется');
			expect(only('probe')).toBe('Работает');
			expect(tableRows([], catalog({ operation: single(null, 'probe') }), null, 'ru')).toEqual([]);
		});
	});

	it('a running third-party component can be opened, an own one cannot', () => {
		const list = [row('firc'), row('x-foo', { source: 'thirdParty' })];
		expect(tableRows(list, catalog(), null, 'ru').map((r) => [r.status, r.more])).toEqual([
			['Работает', null],
			['Работает', 'details'],
		]);
	});

	it('a third-party component being installed is called by its title', () => {
		const cat = catalog({ modules: [entry('tg')], operation: single('x-foo', 'install') });
		const third = { name: 'x-foo', title: both('Чужой') };
		const [coming] = tableRows([], cat, null, 'ru', third);
		expect([coming.title, coming.thirdParty]).toEqual(['Чужой', true]);
		expect(tableRows([], cat, null, 'ru', { ...third, name: 'x-bar' })[0].title).toBe('x-foo');
		expect(tableRows([], { ...cat, operation: single('tg', 'install') }, null, 'ru', third)[0].thirdParty).toBe(false);
	});

	it('tableRows links only components with a menu', () => {
		const menu = [{ href: '/terminal' }];
		const list = [row('firc'), row('terminal', { menu }), row('x-foo', { menu, source: 'thirdParty' })];
		const cat = catalog({ installed: { firc: { diskBytes: 900 } } });
		expect(tableRows(list, cat, null, 'ru').map((r) => [r.href, r.thirdParty, r.diskBytes])).toEqual([
			[null, false, 900],
			['/terminal', false, null],
			[null, true, null],
		]);
	});

	it('takes names in the asked language', () => {
		const r = row('a', { title: { ru: 'Терминал', en: 'Terminal' }, description: { ru: 'Строка', en: 'Line' } });
		expect(tableRows([r], catalog(), null, 'en')[0]).toMatchObject({ title: 'Terminal', description: 'Line' });
	});
});

describe('failures', () => {
	const cat = (errors: Record<string, ModuleError>) => catalog({ modules: [entry('tg', { title: both('Телеграм') })], errors });
	const one = (e: Omit<ModuleError, 'kind'> & Partial<ModuleError>, list: ModuleRow[] = []) =>
		failures(list, cat({ tg: { kind: 'install', ...e } }), 'ru')[0];

	it('failures explains no_space with numbers and advice', () => {
		const e = { code: 'no_space', message: 'не хватает места', details: { need: 9 * MIB, have: 6 * MIB } };
		expect(one(e)).toEqual({
			name: 'tg',
			title: 'Телеграм не установлен',
			text: 'мало места',
			hint: 'Нужно 9 МБ, свободно 6 МБ. Удалите ненужный компонент или перенесите Entware на USB-диск.',
			technical: 'не хватает места',
			kind: 'install',
			actions: ['retry'],
		});
		expect(one({ code: 'no_space', message: 'закончилось место' }).hint).toBe(
			'Удалите ненужный компонент или перенесите Entware на USB-диск.',
		);
	});

	it('download and archive failures have their advice', () => {
		expect(one({ code: 'download_failed', message: 'x' })).toMatchObject({ text: 'не скачался', hint: 'Проверьте интернет на роутере и повторите.' });
		for (const code of ['hash_mismatch', 'bad_archive']) {
			expect(one({ code, message: 'x' })).toMatchObject({
				text: 'архив повреждён',
				hint: 'Повторите; если повторится — напишите разработчику.',
			});
		}
	});

	it('failures offers force only for hook_failed', () => {
		const tg = row('tg', { title: both('Телеграм') });
		expect(one({ code: 'hook_failed', message: 'E x', kind: 'uninstall' }, [tg])).toMatchObject({
			title: 'Телеграм не удалён',
			text: 'компонент не убрал свои правила',
			kind: 'uninstall',
			actions: ['retry', 'force'],
		});
		for (const code of ['no_space', 'download_failed', 'hash_mismatch', 'bad_archive', 'internal', 'conflict']) {
			expect(one({ code, message: 'x' }, [tg]).actions).not.toContain('force');
		}
	});

	it('retry repeats what the core says failed', () => {
		const tg = row('tg', { title: both('Телеграм') });
		const e = { code: 'internal', message: 'x' };
		expect(one({ ...e, kind: 'install' })).toMatchObject({ title: 'Телеграм не установлен', kind: 'install', actions: ['retry'] });
		expect(one({ ...e, kind: 'install' }, [tg])).toMatchObject({ title: 'Телеграм не обновлён', kind: 'install', actions: ['retry'] });
		expect(one({ ...e, kind: 'uninstall' }, [tg])).toMatchObject({ title: 'Телеграм не удалён', kind: 'uninstall', actions: ['retry'] });
	});

	it('nothing is offered where a retry is impossible', () => {
		// Удалился, но не до конца: второй раз не удалить, а ставить заново никто не просил.
		expect(one({ code: 'internal', message: 'x', kind: 'uninstall' }).actions).toEqual([]);
		// Сторонний: повтор взял бы прежнюю ссылку.
		const errors = { 'x-foo': { code: 'download_failed', message: 'x', kind: 'install' as const } };
		expect(failures([row('x-foo', { source: 'thirdParty' })], cat(errors), 'ru')[0].actions).toEqual([]);
	});

	it('the advice of a third-party failure does not ask to repeat', () => {
		const hint = (code: string) =>
			failures([row('x-foo', { source: 'thirdParty' })], cat({ 'x-foo': { code, message: 'x', kind: 'install' } }), 'ru')[0].hint;
		expect(hint('download_failed')).toBe('Проверьте интернет на роутере.');
		expect(hint('bad_archive')).toBe('Напишите автору компонента.');
	});

	it('a missing dependency is named by title', () => {
		const e = { code: 'no_space', message: 'нужный компонент tg не установлен: мало', details: { dependency: 'tg' }, kind: 'install' as const };
		const view = { ...cat({ bot: e }), modules: [...cat({}).modules, entry('bot')] };
		expect(failures([], view, 'ru')[0]).toMatchObject({
			title: 'bot не установлен',
			text: 'не установлен нужный ему компонент Телеграм',
			hint: '',
			technical: e.message,
			actions: ['retry'],
		});
	});

	it('unknown code falls back to core message', () => {
		expect(one({ code: 'frobnicated', message: 'что-то пошло не так' })).toMatchObject({ text: 'что-то пошло не так', hint: '' });
	});
});

describe('thirdFailure', () => {
	const broken = catalog({ probeError: { code: 'bad_archive', message: 'манифест не прочитан' } });

	it('is named by what was going on', () => {
		const title = (third?: Parameters<typeof thirdFailure>[1]) => thirdFailure(broken, third, String, 'ru')?.title;
		expect(title({ name: 'x-foo', title: both('Чужой') })).toBe('Не удалось установить «Чужой»');
		expect(title(null)).toBe('Архив не прошёл проверку');
		expect(title(undefined)).toBe('Сторонний компонент не установлен');
	});

	it('explains the cause without asking to repeat', () => {
		expect(thirdFailure(broken, null, String, 'ru')).toMatchObject({
			text: 'архив повреждён',
			hint: 'Напишите автору компонента.',
			technical: 'манифест не прочитан',
		});
		expect(thirdFailure(catalog(), null, String, 'ru')).toBeNull();
	});
});

describe('refusal', () => {
	const title = (name: string) => (name === 'tg' ? 'Телеграм' : name);

	it('names dependents by title and keeps the core words as the cause', () => {
		const e = new ApiError('conflict', 'aa нужен: tg', 409, { dependents: ['tg', 'x-foo'] });
		const { error, note } = refusal(e, title);
		expect(failure(error)).toEqual({ reason: 'он нужен компонентам: Телеграм, x-foo', details: 'aa нужен: tg' });
		expect(note).toBeUndefined();
	});

	it('speaks of the whole set when the set is refused', () => {
		const e = new ApiError('conflict', 'x', 409, { dependents: ['tg'] });
		expect(failure(refusal(e, title, 'set').error).reason).toBe('удаляемое нужно компонентам: Телеграм');
	});

	it('explains no_space and gives its advice', () => {
		const { error, note } = refusal(new ApiError('no_space', 'нужно 9437184 байт', 409, { need: 9 * MIB, have: 6 * MIB }), title);
		expect(failure(error)).toEqual({ reason: 'мало места', details: 'нужно 9437184 байт' });
		expect(note).toMatch(/^Нужно 9 МБ, свободно 6 МБ\./);
	});

	it('passes the rest as is', () => {
		expect(failure(refusal({ code: 'conflict', message: 'идёт другая' }, title).error)).toEqual({ reason: 'идёт другая' });
		const lost = new TypeError('Failed to fetch');
		expect(refusal(lost, title)).toEqual({ error: lost });
		expect(refusal(null, title)).toEqual({ error: null });
	});
});

describe('actionLabel', () => {
	it('names known actions and skips unknown ones', () => {
		const failed = row('a', { state: 'failed' });
		expect(['start', 'stop', 'reset', 'uninstall'].map((a) => actionLabel(a, failed))).toEqual([
			'Запустить',
			'Остановить',
			'Сбросить настройки',
			'Удалить',
		]);
		expect(actionLabel('install', row('a', { state: 'outdated' }))).toBe('Обновить');
		expect(actionLabel('install', row('x-a', { source: 'thirdParty' }))).toBe('Обновить');
		expect(actionLabel('install', failed)).toBe('Переустановить');
		expect(actionLabel('frobnicate', failed)).toBeNull();
	});
});

describe('набор', () => {
	it('pickGroups groups by section in menu order, sorts by title, third-party last', () => {
		const list = [
			row('x-foo', { source: 'thirdParty', title: both('Чужой') }),
			row('firc', { title: both('FIRC') }),
			row('dev', { source: 'flag' }),
		];
		const cat = catalog({
			modules: [
				entry('terminal', { group: 'system', title: both('Терминал') }),
				entry('dev', { group: 'system' }),
				entry('firc', { title: both('FIRC') }),
				entry('zet', { title: both('Ёлка') }),
				entry('auto', { title: both('Жук') }),
				entry('freevpn', { group: 'internet', title: both('Бесплатные VPN') }),
			],
			installed: { firc: { diskBytes: 900 }, 'x-foo': { diskBytes: 70 } },
		});
		const groups = pickGroups(list, cat, new Set(['firc', 'zet']), 'ru');
		expect(groups.map((g) => [g.id, g.label, g.items.map((i) => i.title)])).toEqual([
			['internet', 'Интернет', ['Бесплатные VPN']],
			['rules', 'Сетевые правила', ['Ёлка', 'Жук', 'FIRC']],
			['system', 'Управление', ['Терминал']],
			['thirdParty', 'Сторонние', ['Чужой']],
		]);
		expect(groups.flatMap((g) => g.items).map((i) => [i.name, i.installed, i.checked, i.mark, i.diskBytes])).toEqual([
			['freevpn', false, false, 'absent', 1000],
			['zet', false, true, 'willInstall', 1000],
			['auto', false, false, 'absent', 1000],
			['firc', true, true, 'installed', 900],
			['terminal', false, false, 'absent', 1000],
			['x-foo', true, false, 'willRemove', 70],
		]);
	});

	it('an installed component gone from the release can be removed and put back', () => {
		const list = [row('old', { title: both('Прежний'), state: 'outdated' }), row('dev', { source: 'flag' })];
		const cat = catalog({ modules: [entry('terminal', { group: 'system', title: both('Терминал') })], installed: { old: { diskBytes: 500 } } });
		const groups = (checked: Set<string>) => pickGroups(list, cat, checked, 'ru').map((g) => [g.id, g.items.map((i) => [i.name, i.mark])]);
		const start = initialChecked(list);
		expect(groups(start)).toEqual([['system', [['old', 'installed'], ['terminal', 'absent']]]]);
		const off = toggle(cat, start, 'old', false);
		expect(groups(off)).toEqual([['system', [['old', 'willRemove'], ['terminal', 'absent']]]]);
		expect(pickSummary(list, cat, off)).toEqual({ install: [], uninstall: ['old'], freeBefore: 10_000, freeAfter: 10_500 });
		expect(pickSummary(list, cat, toggle(cat, off, 'old', true))).toMatchObject({ install: [], uninstall: [] });
	});

	it('toggle on pulls requirements, off drops dependents', () => {
		const cat = catalog({ modules: [entry('a'), entry('b', { requires: ['a'] }), entry('c', { requires: ['b'] }), entry('d')] });
		const start = new Set(['d']);
		const all = toggle(cat, start, 'c', true);
		expect([...all].sort()).toEqual(['a', 'b', 'c', 'd']);
		expect([...toggle(cat, all, 'a', false)]).toEqual(['d']);
		expect([...toggle(cat, all, 'c', false)].sort()).toEqual(['a', 'b', 'd']);
		// Исходный набор — состояние окна — не меняется.
		expect([...start]).toEqual(['d']);
	});

	const list = [row('firc'), row('terminal'), row('dev', { source: 'flag' })];
	const cat = catalog({
		modules: [entry('firc'), entry('terminal'), entry('tg', { diskBytes: 3000 }), entry('bot', { diskBytes: 500, requires: ['tg'] })],
		installed: { firc: { diskBytes: 900 }, terminal: { diskBytes: 600 } },
	});

	it('carryChecked follows components changed elsewhere and keeps user ticks', () => {
		const prev = [row('firc'), row('terminal'), row('old')];
		// Пользователь: снять terminal, поставить tg.
		const checked = new Set(['firc', 'old', 'tg']);
		expect([...carryChecked(prev, [row('firc'), row('terminal'), row('old'), row('x-foo')], checked)].sort()).toEqual([
			'firc',
			'old',
			'tg',
			'x-foo',
		]);
		expect([...carryChecked(prev, [row('firc'), row('terminal')], checked)].sort()).toEqual(['firc', 'tg']);
		expect([...checked]).toEqual(['firc', 'old', 'tg']);
	});

	it('pickSummary counts free space after', () => {
		const same = initialChecked(list);
		expect(pickSummary(list, cat, same)).toEqual({ install: [], uninstall: [], freeBefore: 10_000, freeAfter: 10_000 });
		const checked = toggle(cat, toggle(cat, same, 'bot', true), 'terminal', false);
		expect(pickSummary(list, cat, checked)).toEqual({
			install: ['tg', 'bot'],
			uninstall: ['terminal'],
			freeBefore: 10_000,
			freeAfter: 10_000 - 3500 + 600,
		});
	});

	it('pickSummary without free space has nulls', () => {
		expect(pickSummary(list, { ...cat, freeBytes: null }, new Set(['firc', 'terminal', 'tg']))).toEqual({
			install: ['tg'],
			uninstall: [],
			freeBefore: null,
			freeAfter: null,
		});
	});

	it('a component run by the developer is never removed', () => {
		expect(pickSummary(list, cat, new Set()).uninstall).toEqual(['firc', 'terminal']);
	});
});
