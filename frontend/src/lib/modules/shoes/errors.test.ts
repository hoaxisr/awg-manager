import { beforeEach, describe, expect, it } from 'vitest';
import { ApiError } from '$lib/api/core';
import { locale } from '$lib/i18n';
import type { ShoesState } from './api';
import { cacheErrorText, errorText, lastErrorView, moduleDown, routesErrorText, unroutedText } from './errors';
import { shoesState, STATE_LIST_FAILED } from './fixtures.test-helper';

const SERVER = 'server words';
const GENERIC = 'Не удалось выполнить запрос';
const err = (code: string, details?: Record<string, unknown>, status = 400) => new ApiError(code, SERVER, status, details);

const titleOf = (tag: string) => `<${tag}>`;
const tunnelName = (id: string) => `[${id}]`;

beforeEach(() => {
	locale.set('ru');
});

describe('shoes errors: a refused request', () => {
	// Перечень — раздел 2 плана и два кода после него. Мутация: вернуть message для shoes.firc_outdated → красный.
	it('errorText has own words for every code of section 2 and never the server message', () => {
		const texts: Record<string, string> = {
			'shoes.rule_list': 'Не скачался один из списков.',
			'shoes.config': 'Движок не принял настройки',
			'shoes.refused': 'Движок не принял настройки',
			'shoes.exited': 'Движок остановился и не запустился снова',
			'shoes.controller': 'Состояние движка неизвестно',
			'shoes.ndms': 'Роутер не принял часть настроек',
			'shoes.core': 'Нет связи с ядром',
			'shoes.not_ready': 'Движок не установлен или не подходит',
			'shoes.lock_held': 'Маршруты заняты другой службой',
			conflict: 'Маршруты заняты другой службой',
			'shoes.right_unavailable': 'Не удалось проверить, свободен ли FIRC. Повторите',
			'shoes.firc_not_released': 'FIRC ещё не освободил маршруты. Включите ещё раз',
			'shoes.firc_outdated': 'Обновите FIRC: эта версия не умеет уступать маршруты',
			'shoes.firc_release_failed': 'Не удалось остановить правила FIRC',
			'shoes.teardown_failed': 'Не всё убрано с роутера, маршрутизация осталась включённой. Выключите ещё раз',
			'shoes.right_not_freed': 'Не всё убрано с роутера, маршрутизация осталась включённой. Выключите ещё раз',
			'shoes.invalid_model': 'Настройки не сохранены',
			invalid_body: 'Настройки не сохранены',
			body_too_large: 'Настройки не сохранены',
			'shoes.not_running': 'Маршрутизация не работает, выбрать нельзя',
			'shoes.engine_error': 'Маршрутизация не работает, выбрать нельзя',
			version_mismatch: 'Обновите страницу: панель и компонент разных версий',
			'shoes.choice_not_kept':
				'Туннель сменился, но выбор не сохранился: когда маршрутизация запустится заново, вернётся прежний',
			unavailable: 'Компонент маршрутизации останавливается. Повторите, когда он запустится снова',
			module_unavailable: 'Компонент маршрутизации не запущен',
			not_found: 'Компонент маршрутизации не установлен',
			// Говорить не о чем; вход показывает оболочка.
			auth_required: '',
			session_expired: '',
			'shoes.enable_cancelled': '',
			'shoes.not_selectable': '',
		};
		for (const [code, text] of Object.entries(texts)) expect(errorText(err(code)), code).toBe(text);
		expect([errorText(err('later.code')), errorText(err('internal'))]).toEqual([GENERIC, GENERIC]);
	});

	// Мутация: не смотреть, что делали → красный.
	it('a refusal without its own code is named by what was asked', () => {
		const e = err('internal', undefined, 500);
		expect([errorText(e, 'enable'), errorText(e, 'disable'), errorText(e, 'save'), errorText(e, 'select')]).toEqual([
			'Не удалось включить маршрутизацию',
			'Не всё убрано с роутера, маршрутизация осталась включённой. Выключите ещё раз',
			'Настройки не сохранены',
			'Выбор не сохранён',
		]);
		// Свой код сильнее.
		expect(errorText(err('shoes.firc_outdated'), 'enable')).toBe('Обновите FIRC: эта версия не умеет уступать маршруты');
	});

	// Мутация: молчать о 404 всегда → красный.
	it('a 404 is silent only about a group or a tunnel', () => {
		const e = err('not_found', undefined, 404);
		const absent = 'Компонент маршрутизации не установлен';
		expect([errorText(e, 'enable'), errorText(e, 'disable'), errorText(e, 'save')]).toEqual([absent, absent, absent]);
		expect([errorText(e, 'select'), errorText(e, 'delay')]).toEqual(['', '']);
	});

	it('a conflict names who has the routes', () => {
		expect([
			errorText(err('conflict', { lock: 'FIRC' })),
			errorText(err('conflict', { holder: 'firc' })),
			errorText(err('conflict', { holder: 'ibbur' })),
		]).toEqual(['Сейчас маршрутами управляет FIRC', 'Сейчас маршрутами управляет FIRC', 'Сейчас маршрутами управляет ibbur']);
	});

	it('no answer is not a refusal, an unread one keeps its status', () => {
		expect(errorText(new TypeError('Failed to fetch'))).toBe('Ошибка сети: не удалось подключиться к серверу');
		expect(errorText(new ApiError('bad_response', SERVER, 502))).toBe('Ошибка сервера (502)');
	});

	// Перечень мест — таблица B42. Мутация: убрать одно место → красный.
	it('a refused model has words for every place', () => {
		const text = (details: Record<string, unknown>) => errorText(err('shoes.invalid_model', details));
		const fields = [
			...['', '.target', '.domains', '.domainSuffixes', '.ipCidrs', '.sources', '.ruleSets'].map((x) => `rules[1]${x}`),
			...['', '.members', '.title'].map((x) => `groups[0]${x}`),
			...['', '.title', '.via', '.updateInterval'].map((x) => `ruleSets[0]${x}`),
			...['fallback', 'dnsServers', 'fakeIp.ipv4Range', 'fakeIp.ipv6Range', 'rewrites[1]', 'rewrites[1].addresses', 'ruleCacheDir'],
		];
		for (const field of fields) {
			expect(text({ field }), field).not.toMatch(/^$|Настройки не сохранены|server words/);
		}
		expect([text({ field: 'rewrites[1].addresses' }), text({ field: 'rules[0].target' })]).toEqual([
			'Здесь есть неверный адрес',
			'Такого направления больше нет. Выберите другое',
		]);
		expect([text({ stage: 'check' }), text({ field: 'later' })]).toEqual(['Движок не принял настройки', 'Настройки не сохранены']);
	});

	// Мутация: 'stopped' на любой отказ → красный.
	it('moduleDown tells absent from stopped', () => {
		expect(
			[
				err('not_found', undefined, 404),
				err('module_unavailable', { state: 'failed' }, 503),
				err('unavailable', undefined, 503),
				err('internal', undefined, 500),
				new TypeError('x'),
			].map(moduleDown),
		).toEqual(['absent', 'stopped', null, null, null]);
	});
});

describe('shoes errors: the last error of the state', () => {
	const failed = JSON.parse(STATE_LIST_FAILED) as ShoesState;
	const view = (s: ShoesState) => lastErrorView(s, titleOf, tunnelName);
	const last = (code: string, changes: Partial<ShoesState> = {}) =>
		view(shoesState({ ...changes, lastError: { code, message: SERVER, ruleList: null } }));

	// Мутация: совет всегда → красный.
	it('lastErrorView advises a tunnel only for a direct download', () => {
		const details = 'the rule list ads could not be downloaded: HTTP 404. Check the tunnel';
		const common = { text: 'Не скачался список «<ads>».', openList: 'ads', details };
		expect(view(failed)).toEqual({ ...common, advice: 'Проверьте туннель «[t-aaaaaa]».' });
		const { ruleList, ...error } = failed.lastError!;
		const direct = { ...failed, lastError: { ...error, ruleList: { ...ruleList!, via: null } } };
		expect(view(direct)).toEqual({
			...common,
			advice: 'Попробуйте скачивать его через туннель — это поле есть в настройках списка.',
		});
	});

	// Мутация: не смотреть running → красный.
	it('lastErrorView says what is true of the engine now', () => {
		const text = (code: string, changes?: Partial<ShoesState>) => last(code, changes)?.text;
		const right = (changes: Partial<ShoesState['right']>) => ({ right: { held: true, holder: 'shoes', lock: null, error: null, ...changes } });
		const stopped = { running: false, ready: false };
		expect([text('shoes.refused'), text('shoes.refused', stopped)]).toEqual([
			'Новые настройки не применились: движок работает на прежних',
			'Движок не принял настройки',
		]);
		// Упал и запущен снова; упал и на второй раз; упал, перечитывая новые настройки, и уже отвечает на прежних (B12, B37).
		expect([text('shoes.exited', { ready: false }), text('shoes.exited', stopped), text('shoes.exited')]).toEqual([
			'Движок упал, запускается снова',
			'Движок остановился и не запустился снова',
			'Новые настройки не применились: движок работает на прежних',
		]);
		// Держит ли их ещё кто-то, говорит `right`, а не прошлая попытка.
		expect([last('shoes.lock_held', right({ lock: 'FIRC' })), last('shoes.lock_held')]).toEqual([null, null]);
		expect([text('shoes.teardown_failed'), text('shoes.teardown_failed', right({ held: false, holder: null }))]).toEqual([
			'Не всё убрано с роутера, маршрутизация осталась включённой. Выключите ещё раз',
			'Маршрутизация выключена, но не всё убрано с роутера',
		]);
	});

	// На что модуль повторяет уборку без права — BEHAVIOR.md, B45. Мутация: один совет на всё → красный.
	it('what was left on the router without the right comes with what to do', () => {
		const right = { held: false, holder: null, lock: null, error: null };
		const engine = { status: 'absent' as const, version: null, build: null, reason: null };
		const advice = (changes: Partial<ShoesState>) => last('shoes.teardown_failed', { right, running: false, ready: false, ...changes })?.advice;
		const wait = 'Уборка повторится сама, когда изменится состояние любого туннеля или вы сохраните настройки этой страницы.';
		expect([advice({}), advice({ right: { ...right, holder: 'firc' } }), advice({ engine })]).toEqual([
			'Включите маршрутизацию и выключите снова.',
			wait,
			wait,
		]);
		expect(last('shoes.teardown_failed')?.advice).toBeUndefined();
	});

	it('lastErrorView keeps the words of the module for the details only', () => {
		expect(view(shoesState())).toBeNull();
		expect(last('shoes.ndms')).toEqual({ text: 'Роутер не принял часть настроек', details: SERVER });
		expect(last('shoes.rule_list')).toEqual({ text: 'Не скачался один из списков.', details: SERVER });
		expect(last('shoes.later')).toEqual({ text: 'Маршрутизация сообщила об ошибке', details: SERVER });
	});
});

describe('shoes errors: warnings', () => {
	// Мутация: показать reason → красный.
	it('unrouted and cache codes each have own words; an unknown code falls back to the generic line, never to the server text', () => {
		const why = (code: string, by: number | null = null) => {
			const u = { code, by, reason: SERVER };
			return unroutedText(u);
		};
		expect(['defaultRoute', 'private', 'dnsServer', 'source', 'quic', 'later'].map((c) => why(c))).toEqual([
			'весь интернет адресом задать нельзя',
			'адреса домашней сети всегда идут напрямую',
			'здесь сервер DNS из настроек',
			'у правила условие по устройству',
			'правило только для QUIC',
			'эти адреса идут мимо туннеля',
		]);
		expect([why('directOverlap', 0), why('directOverlap'), why('afterDirect', 1), why('afterDirect')]).toEqual([
			'эти адреса уже отправлены напрямую правилом 1',
			'эти адреса уже отправлены напрямую другим правилом',
			'выше стоит правило 2 «Напрямую», которое может забрать любые адреса',
			'выше стоит правило «Напрямую», которое может забрать любые адреса',
		]);

		const cache = (code: string, list: string | null = null) => cacheErrorText({ code, message: SERVER, list }, titleOf);
		expect([cache('noSpace'), cache('notSaved', 'ads'), cache('later')]).toEqual([
			'На диске мало места: списки не сохраняются, без интернета маршрутизация не запустится',
			'Список «<ads>» не сохранился на диск',
			'Списки не сохраняются на диск',
		]);
	});

	// Коды — BEHAVIOR.md модуля, B61.
	it('every way the routes fail has its words', () => {
		const words = ['notAdded', 'notRemoved', 'notRecorded', 'later'].map((code) => routesErrorText({ code, message: SERVER }));
		expect(words).toEqual([
			'Роутер не принял часть маршрутов: эти адреса идут мимо туннеля',
			'Роутер не убрал часть ненужных маршрутов: эти адреса ещё идут через туннель',
			'Маршруты верны, но запись о них не сохранилась на диск',
			'Маршруты записаны не полностью: часть адресов может идти мимо туннеля',
		]);
	});
});
