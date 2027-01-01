// Отказ замены движка: по любой из двух строк повторяется пара, и какая она, видно из ответа ядра.
import { expect, it } from 'vitest';
import type { CatalogView, KeepSettings, ModuleRow, ThirdError } from '$lib/api/coreModules';
import { both, catalog, engineEntry, engineRow, row } from './fixtures.test-helper';
import { failures, thirdFailure } from './view';

const FIRC = engineRow('firc', 'FIRC');
const HINT = '«Повторить» снова заменит его на «shoes».';
const AGAIN = 'Чтобы заменить его, скачайте архив нового компонента маршрутизации ещё раз.';

const gone = (details?: Record<string, unknown>, over: { code?: string; settings?: KeepSettings } = {}) =>
	({ kind: 'uninstall', code: 'hook_failed', message: 'x', force: true, settings: 'keep', details, ...over }) as const;
const put = (occupied: string, code = 'conflict') => ({ kind: 'install', code, message: 'x', details: { occupied } }) as const;

function shown(errors: CatalogView['errors'], list: ModuleRow[] = [FIRC], probeError: ThirdError | null = null) {
	const cat = catalog({ modules: [engineEntry('firc', 'FIRC'), engineEntry('shoes')], errors, probeError });
	return Object.fromEntries(failures(list, cat, 'ru').map(({ name, text, hint, actions, swap }) => [name, { text, hint, actions, swap }]));
}

it('both halves of a failed replacement repeat the pair with the settings asked for', () => {
	const swap = { old: 'firc', next: 'shoes', settings: 'delete' };
	expect(shown({ firc: gone({ replacedBy: 'shoes' }, { settings: 'delete' }), shoes: put('firc') })).toEqual({
		firc: { text: 'компонент не убрал свои правила', hint: HINT, actions: ['retry', 'force'], swap },
		shoes: { text: 'не удалился прежний компонент маршрутизации «FIRC»', hint: HINT, actions: ['retry'], swap },
	});
});

it('an engine that did not download is retried as a replacement', () => {
	expect(shown({ shoes: put('firc', 'download_failed') }).shoes).toEqual({
		text: 'архив не скачался',
		hint: 'Проверьте интернет на роутере и повторите. Если сервер обновлений недоступен, выберите туннель в «Скачивать через».',
		actions: ['retry'],
		swap: { old: 'firc', next: 'shoes', settings: 'keep' },
	});
});

it('a failed forced removal still belongs to the replacement', () => {
	const { firc } = shown({ firc: gone(undefined, { code: 'ndms_timeout' }), shoes: put('firc') });
	expect(firc).toMatchObject({
		hint: `Интерфейсы или скрипты компонента могли остаться в роутере. ${HINT}`,
		swap: { old: 'firc', next: 'shoes' },
	});
});

it('once the old engine is gone only the new one is left to install', () => {
	expect(shown({ shoes: put('firc') }, []).shoes).toEqual({ text: 'не удалился прежний компонент маршрутизации «FIRC»', hint: '', actions: ['retry'], swap: null });
});

it('an ordinary removal is retried as it was', () => {
	expect(shown({ firc: gone() }).firc).toMatchObject({ hint: '', actions: ['retry', 'force'], swap: null });
	expect(shown({ firc: gone(), shoes: put('x-foo') }).firc.swap).toBeNull();
});

it('a third-party engine has to be downloaded again', () => {
	const foo: ThirdError = { ...put('firc'), name: 'x-foo', title: both('Foo') };
	const old = { hint: AGAIN, actions: ['force'], swap: null };
	// Отказ нового скрыли; остался только он; новый уже стоял и обновлялся.
	expect(shown({ firc: gone({ replacedBy: 'x-foo' }) }).firc).toMatchObject(old);
	expect(shown({ firc: gone() }, [FIRC], foo).firc).toMatchObject(old);
	expect(shown({ firc: gone(), 'x-foo': put('firc') }, [FIRC, row('x-foo', { source: 'thirdParty' })])).toMatchObject({
		firc: old,
		'x-foo': { text: 'не удалился прежний компонент маршрутизации «FIRC»', hint: AGAIN, actions: [], swap: null },
	});
	expect(thirdFailure(catalog({ probeError: foo }), () => 'FIRC', 'ru')).toMatchObject({ text: 'не удалился прежний компонент маршрутизации «FIRC»', hint: AGAIN });
});
