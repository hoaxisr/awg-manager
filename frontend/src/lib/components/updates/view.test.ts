import { afterEach, describe, expect, it } from 'vitest';
import type { CatalogEntry, CatalogView, KeepSettings, ModuleError, ModuleRow, OpError, Progress, ThirdError, MenuItem } from '$lib/api/coreModules';
import { ApiError } from '$lib/api/core';
import { locale } from '$lib/i18n';
import { failure } from '$lib/utils/failure';
import { applying, both, catalog, entry, pending, row, single, takes } from './fixtures.test-helper';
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
		expect(shown(row('a', { state: 'failed', actions: ['start', 'reset', 'install', 'uninstall'], reason: { code: 'refused', message: 'x' } }))).toEqual([
			'err',
			'Остановился',
			'reason',
		]);
		expect(shown(row('a', { state: 'outdated', actions: ['reset', 'install', 'uninstall'] }))).toEqual([
			'warn',
			'Ждёт обновления',
			'details',
		]);
		const gone = row('a', { state: 'outdated', actions: ['reset', 'uninstall'], reason: { code: 'not_in_release', message: 'компонента нет в списке с сервера' } });
		expect(shown(gone)).toEqual(['warn', 'Компонента нет в списке с сервера', 'details']);
	});

	it('damaged files are told from a stopped component, whatever is offered', () => {
		for (const actions of [['install', 'uninstall'], []]) {
			expect(shown(row('a', { state: 'failed', actions, hookless: true }))).toEqual(['err', 'Файлы повреждены', 'reason']);
			expect(shown(row('a', { state: 'failed', actions }))).toEqual(['err', 'Остановился', 'reason']);
		}
		// От прежней версии остался один манифест: он не повреждён.
		expect(shown(row('a', { state: 'outdated', hookless: true }))[1]).toBe('Ждёт обновления');
	});

	it('waiting names the component by title and anything else by id', () => {
		const waits = (kind: string, id: string) => row('a', { state: 'waiting', waitingFor: { kind, id } });
		expect(shown(waits('module', 'tg'), [row('tg', { title: both('Телеграм') })])[1]).toBe('Ждёт: Телеграм');
		expect(shown(waits('iface', 'Wireguard0'))).toEqual(['warn', 'Ждёт: интерфейс Wireguard0', 'details']);
	});

	describe('operation', () => {
		const cat = (over = {}) =>
			catalog({
				modules: [entry('tg', { title: both('Телеграм'), description: both('Прокси') })],
				installed: { terminal: takes(600) },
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
				version: { now: '3.0.0', next: null, update: false, size: 0, notes: [], block: null },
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
		const cat = catalog({ modules: [entry('tg')], operation: { ...single('x-foo', 'install'), title: both('Чужой') } });
		const [coming] = tableRows([], cat, null, 'ru');
		expect([coming.title, coming.thirdParty]).toEqual(['Чужой', true]);
		expect(tableRows([], { ...cat, operation: single('tg', 'install') }, null, 'ru')[0].thirdParty).toBe(false);
	});

	it('tableRows links only components with a menu', () => {
		const menu = [{ href: '/terminal' } as MenuItem];
		const list = [row('firc'), row('terminal', { menu }), row('x-foo', { menu, source: 'thirdParty' })];
		const cat = catalog({ installed: { firc: takes(900) } });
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
	const one = (e: OpError, list: ModuleRow[] = []) => failures(list, cat({ tg: { kind: 'install', ...e } }), 'ru')[0];
	const removal = (e: OpError & { force?: boolean; settings?: KeepSettings }, list: ModuleRow[] = []) =>
		failures(list, cat({ tg: { kind: 'uninstall', force: false, settings: 'keep', ...e } }), 'ru')[0];

	it('failures explains no_space with numbers and advice', () => {
		const e = { code: 'no_space', message: 'не хватает места', details: { need: 9 * MIB, have: 6 * MIB } };
		expect(one(e)).toEqual({
			name: 'tg',
			title: 'Не удалось установить «Телеграм»',
			text: 'мало места',
			hint: 'Нужно 9 МБ, свободно 6 МБ. Удалите ненужный компонент или перенесите Entware на USB-диск.',
			technical: 'не хватает места',
			settings: null,
			swap: null,
			actions: ['retry'],
			forceWarning: expect.any(String),
		});
		expect(one({ code: 'no_space', message: 'закончилось место' }).hint).toBe(
			'Удалите ненужный компонент или перенесите Entware на USB-диск.',
		);
	});

	it('download and archive failures have their advice', () => {
		expect(one({ code: 'download_failed', message: 'x' })).toMatchObject({
			text: 'архив не скачался',
			hint: 'Проверьте интернет на роутере и повторите. Если сервер обновлений недоступен, выберите туннель в «Скачивать через».',
		});
		expect(one({ code: 'download_failed', message: 'x', details: { via: 't-aaaaaa' } })).toMatchObject({
			text: 'архив не скачался',
			hint: 'Туннель, выбранный в «Скачивать через», не работает.',
		});
		for (const [code, text] of [
			['hash_mismatch', 'архив повреждён'],
			['bad_archive', 'архив не подходит'],
		]) {
			expect(one({ code, message: 'x' })).toMatchObject({
				text,
				hint: 'Повторите; если повторится — напишите разработчику.',
			});
		}
	});

	it('force is offered when the core says it helps, whatever the code', () => {
		const tg = row('tg', { title: both('Телеграм') });
		expect(removal({ code: 'hook_failed', message: 'E x', force: true }, [tg])).toMatchObject({
			title: 'Не удалось удалить «Телеграм»',
			text: 'компонент не убрал свои правила',
			actions: ['retry', 'force'],
		});
		for (const code of ['hook_failed', 'ndms_rejected', 'internal', 'conflict']) {
			expect(removal({ code, message: 'x', force: true }, [tg]).actions).toEqual(['retry', 'force']);
			expect(removal({ code, message: 'x', force: false }, [tg]).actions).toEqual(['retry']);
		}
	});

	it('a removal carries what was asked about the settings', () => {
		const tg = row('tg');
		for (const settings of ['keep', 'delete'] as const) expect(removal({ code: 'internal', message: 'x', settings }, [tg]).settings).toBe(settings);
		expect(one({ code: 'internal', message: 'x' }, [tg]).settings).toBeNull();
	});

	it('says what is left in the router and what forcing risks', () => {
		const at = (code: string, force: boolean) => removal({ code, message: 'x', force }, [row('tg')]);
		const rules =
			'Правила компонента могут остаться до перезагрузки роутера. Если роутер откажется убрать его интерфейсы, они останутся и после неё.';
		const traces = 'В настройках роутера могут остаться интерфейсы компонента, а на диске — его скрипты. Перезагрузка их не уберёт.';
		expect(at('hook_failed', true)).toMatchObject({ hint: '', forceWarning: rules });
		// Скрипт не удалён — `internal`: отказы разнятся, а оставшееся одно.
		for (const code of ['ndms_rejected', 'internal'])
			expect(at(code, true)).toMatchObject({ hint: 'Интерфейсы или скрипты компонента могли остаться в роутере.', forceWarning: traces });
		expect(at('internal', false).hint).toBe('');
	});

	it('a conflict that will not pass by itself says what to do', () => {
		const at = (details: Record<string, unknown>) => one({ code: 'conflict', message: 'x', details });
		expect(at({ relink: true })).toMatchObject({ text: 'ссылки на архив нет', hint: 'Поставьте компонент заново из файла или по ссылке.' });
		expect(at({ name: 'tg' })).toMatchObject({ text: 'набор изменился, проверьте «Телеграм»', hint: '' });
		expect(at({ state: 'running' })).toMatchObject({ text: 'сейчас это сделать нельзя', hint: '' });
	});

	it('retry repeats what the core says failed', () => {
		const tg = row('tg', { title: both('Телеграм') });
		const e = { code: 'internal', message: 'x' };
		expect(one(e)).toMatchObject({ title: 'Не удалось установить «Телеграм»', settings: null, actions: ['retry'] });
		expect(one(e, [tg])).toMatchObject({ title: 'Не удалось обновить «Телеграм»', settings: null, actions: ['retry'] });
		expect(removal(e, [tg])).toMatchObject({ title: 'Не удалось удалить «Телеграм»', settings: 'keep', actions: ['retry'] });
	});

	it('nothing is offered where a retry is impossible', () => {
		// Удалился, но не до конца: второй раз не удалить, а ставить заново никто не просил.
		expect(removal({ code: 'internal', message: 'x' }).actions).toEqual([]);
		// Сторонний: повтор взял бы прежнюю ссылку.
		const errors = { 'x-foo': { code: 'download_failed', message: 'x', kind: 'install' as const } };
		expect(failures([row('x-foo', { source: 'thirdParty' })], cat(errors), 'ru')[0].actions).toEqual([]);
	});

	it('the advice of a third-party failure does not ask to repeat', () => {
		const hint = (code: string) =>
			failures([row('x-foo', { source: 'thirdParty' })], cat({ 'x-foo': { code, message: 'x', kind: 'install' } }), 'ru')[0].hint;
		expect(hint('download_failed')).toBe('Проверьте ссылку и интернет на роутере.');
		expect(hint('bad_archive')).toMatch(/напишите автору компонента\.$/);
	});

	it('a missing dependency is named by title', () => {
		const e = { code: 'no_space', message: 'нужный компонент tg не установлен: мало', details: { dependency: 'tg' }, kind: 'install' as const };
		const view = { ...cat({ bot: e }), modules: [...cat({}).modules, entry('bot')] };
		expect(failures([], view, 'ru')[0]).toMatchObject({
			title: 'Не удалось установить «bot»',
			text: 'не установился нужный компонент «Телеграм»',
			hint: '',
			technical: e.message,
			actions: ['retry'],
		});
	});

	it.each([
		['conflict', 'сейчас это сделать нельзя', 'this cannot be done right now'],
		['unavailable', 'AWG Manager перезапускается или роутер не отвечает', 'AWG Manager is restarting or the router is not responding'],
		['version_mismatch', 'компонент собран для другой версии AWG Manager', 'the component was built for another version of AWG Manager'],
		['internal', 'внутренняя ошибка AWG Manager', 'an internal error of AWG Manager'],
		['ndms_rejected', 'роутер отказал', 'the router refused'],
		['ndms_timeout', 'роутер не ответил вовремя', 'the router did not answer in time'],
		['not_found', 'этого уже нет: список компонентов изменился', 'it is gone: the list of components has changed'],
		['invalid_body', 'ссылка не подходит, нужен адрес https://', 'the link is not suitable, an https:// address is needed'],
	])('%s is told in the language of the panel, the core words stay under it', (code, ru, en) => {
		expect(one({ code, message: 'слова ядра' })).toMatchObject({ text: ru, technical: 'слова ядра' });
		locale.set('en');
		expect(one({ code, message: 'слова ядра' })).toMatchObject({ text: en, technical: 'слова ядра' });
	});

	it('unknown code falls back to core message', () => {
		expect(one({ code: 'frobnicated', message: 'что-то пошло не так' })).toMatchObject({ text: 'что-то пошло не так', hint: '' });
	});
});

describe('thirdFailure', () => {
	const broken = (over: Partial<ThirdError> = {}) =>
		thirdFailure(catalog({ probeError: { kind: 'probe', code: 'bad_archive', message: 'манифест не прочитан', ...over } }), String, 'ru');

	it('is named by what the core says went wrong', () => {
		const named = { name: 'x-foo', title: both('Чужой') };
		expect(broken()?.title).toBe('Не удалось проверить архив');
		expect(broken({ name: 'x-foo' })?.title).toBe('Не удалось проверить архив «x-foo»');
		expect(broken(named)?.title).toBe('Не удалось проверить архив «Чужой»');
		expect(broken({ kind: 'install', ...named })?.title).toBe('Не удалось установить «Чужой»');
	});

	// Чужая архитектура, нужен модуль ядра, имя без x-: файл цел, слово «повреждён» было бы неправдой.
	it('explains the cause in words true for any bad archive and does not ask to repeat', () => {
		expect(broken()).toMatchObject({
			text: 'архив не подходит',
			hint: 'Проверьте, что по ссылке архив для этого роутера. Если так и есть — напишите автору компонента.',
			technical: 'манифест не прочитан',
		});
		expect(thirdFailure(catalog(), String, 'ru')).toBeNull();
	});
});

describe('refusal', () => {
	const title = (name: string) => (name === 'tg' ? 'Телеграм' : name);

	it('names dependents by title and keeps the core words as the cause', () => {
		const e = new ApiError('conflict', 'aa нужен: tg', 409, { dependents: ['tg', 'x-foo'] });
		const { error, note } = refusal(e, title);
		expect(failure(error)).toEqual({ reason: 'этот компонент нужен другим: Телеграм, x-foo', details: 'aa нужен: tg' });
		expect(note).toBeUndefined();
	});

	it('speaks of the whole set when the set is refused', () => {
		const e = new ApiError('conflict', 'x', 409, { dependents: ['tg'] });
		expect(failure(refusal(e, title, 'set').error).reason).toBe('удаляемое нужно компонентам: Телеграм');
	});

	it('names the engine that holds the place', () => {
		const e = new ApiError('conflict', 'x', 409, { occupied: 'tg' });
		expect(failure(refusal(e, title, 'set').error).reason).toBe('установить можно только один компонент маршрутизации, сейчас это «Телеграм»');
		expect([refusal(e, title, 'set').note, refusal(e, title).note]).toEqual([undefined, 'Чтобы заменить его, отметьте другой компонент маршрутизации в наборе компонентов.']);
	});

	it('explains no_space and gives its advice', () => {
		const { error, note } = refusal(new ApiError('no_space', 'нужно 9437184 байт', 409, { need: 9 * MIB, have: 6 * MIB }), title);
		expect(failure(error)).toEqual({ reason: 'мало места', details: 'нужно 9437184 байт' });
		expect(note).toMatch(/^Нужно 9 МБ, свободно 6 МБ\./);
	});

	it('explains file upload refusals separately from link refusals', () => {
		const bad = new ApiError('invalid_body', 'пустое тело', 400);
		expect(failure(refusal(bad, title, 'file').error)).toEqual({
			reason: 'файл не подходит, нужен архив .tar.zst',
			details: 'пустое тело',
		});
		expect(failure(refusal(bad, title).error).reason).toBe('ссылка не подходит, нужен адрес https://');

		const big = new ApiError('body_too_large', 'больше 64 МиБ', 413);
		expect(failure(refusal(big, title, 'file').error)).toEqual({
			reason: 'файл больше 64 МБ',
			details: 'больше 64 МиБ',
		});

		locale.set('en');
		expect(failure(refusal(bad, title, 'file').error).reason).toBe('the file is not suitable, a .tar.zst archive is needed');
		expect(failure(refusal(big, title, 'file').error).reason).toBe('the file exceeds 64 MB');
	});

	it('passes the rest as is', () => {
		expect(failure(refusal({ code: 'frobnicated', message: 'идёт другая' }, title).error)).toEqual({ reason: 'идёт другая' });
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
			installed: { firc: takes(900), 'x-foo': takes(70) },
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
		const cat = catalog({ modules: [entry('terminal', { group: 'system', title: both('Терминал') })], installed: { old: takes(500) } });
		const groups = (checked: Set<string>) => pickGroups(list, cat, checked, 'ru').map((g) => [g.id, g.items.map((i) => [i.name, i.mark])]);
		const start = initialChecked(list);
		expect(groups(start)).toEqual([['system', [['old', 'installed'], ['terminal', 'absent']]]]);
		const off = toggle(cat, start, 'old', false);
		expect(groups(off)).toEqual([['system', [['old', 'willRemove'], ['terminal', 'absent']]]]);
		expect(pickSummary(list, cat, off)).toEqual({ install: [], uninstall: ['old'], freeBefore: 10_000, freeAfter: 10_500, lacking: 0, tight: false });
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
		installed: { firc: takes(900), terminal: takes(600) },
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
		expect(pickSummary(list, cat, same)).toEqual({ install: [], uninstall: [], freeBefore: 10_000, freeAfter: 10_000, lacking: 0, tight: false });
		const checked = toggle(cat, toggle(cat, same, 'bot', true), 'terminal', false);
		expect(pickSummary(list, cat, checked)).toEqual({
			install: ['tg', 'bot'],
			uninstall: ['terminal'],
			freeBefore: 10_000,
			freeAfter: 10_000 - 3500 + 600,
			lacking: 0,
			tight: false,
		});
	});

	it('pickSummary without free space has nulls', () => {
		expect(pickSummary(list, { ...cat, freeBytes: null }, new Set(['firc', 'terminal', 'tg']))).toEqual({
			install: ['tg'],
			uninstall: [],
			freeBefore: null,
			freeAfter: null,
			lacking: 0,
			tight: false,
		});
	});

	describe('lacking repeats the sum of the core', () => {
		const lacking = (cat: CatalogView, list: ModuleRow[], ...checked: string[]) => pickSummary(list, cat, new Set(checked)).lacking;
		const tg = (over: Partial<CatalogEntry> = {}) => entry('tg', { diskBytes: 3000, size: 200, ...over });
		const free = (freeBytes: number | null, over: Partial<CatalogView> = {}) =>
			catalog({ modules: [tg(), entry('bot', { diskBytes: 500, size: 90, requires: ['tg'] })], installed: { old: takes(600, 590) }, reserveBytes: 4096, freeBytes, ...over });
		const need = 3000 + 500 + 200 + 4096;

		it('everything unpacked, the largest archive and the reserve', () => {
			expect(lacking(free(need), [], 'tg', 'bot')).toBe(0);
			expect(lacking(free(need - 1), [], 'tg', 'bot')).toBe(1);
		});

		it('against the free space with what the removals give', () => {
			expect(lacking(free(need - 600), [row('old')], 'tg', 'bot')).toBe(0);
			expect(lacking(free(need - 601), [row('old')], 'tg', 'bot')).toBe(1);
		});

		it('a removal needs no space', () => {
			expect(lacking(free(0), [row('old')])).toBe(0);
		});

		it('a stale requirement is installed anew in place of its old files but the manifest', () => {
			const at = (n: number) => free(n, { installed: { tg: takes(2600, 2500) } });
			const broken = row('tg', { state: 'failed', hookless: true });
			for (const old of [row('tg', { state: 'outdated' }), broken]) {
				expect(lacking(at(need - 2500), [old], 'tg', 'bot')).toBe(0);
				expect(lacking(at(need - 2501), [old], 'tg', 'bot')).toBe(1);
			}
			const tight = (n: number) => pickSummary([row('tg', { state: 'outdated' })], at(n), new Set(['tg', 'bot'])).tight;
			expect([tight(need - 2500), tight(need - 1), tight(need)]).toEqual([true, true, false]);
			// Годный не трогают: место — только под новый и его архив.
			expect(lacking(at(500 + 90 + 4096), [row('tg')], 'tg', 'bot')).toBe(0);
		});
	});

	it('a component run by the developer is never removed', () => {
		expect(pickSummary(list, cat, new Set()).uninstall).toEqual(['firc', 'terminal']);
	});
});
