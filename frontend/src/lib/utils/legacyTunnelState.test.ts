import { afterEach, describe, it, expect } from 'vitest';
import { locale } from '$lib/i18n';
import { noteServerDate } from './serverClock';
import type { SystemTunnel, TunnelListItem } from '$lib/types';
import { pingView, stateRank, systemTunnelState, toggleBlock, tunnelPing, tunnelState } from './legacyTunnelState';

const NOW = Date.parse('2026-12-22T12:00:00Z');
const ago = (sec: number) => new Date(NOW - sec * 1000).toISOString();

function t(over: Partial<TunnelListItem> = {}): TunnelListItem {
	return {
		id: 'awg0',
		name: 'NL',
		type: 'awg',
		status: 'running',
		enabled: true,
		endpoint: 'nl.example:51820',
		address: '10.0.0.2/32',
		lastHandshake: ago(30),
		backend: 'nativewg',
		pingCheck: { status: 'alive', restartCount: 0, failCount: 0, failThreshold: 3 },
		...over,
	};
}
const ok = { connected: true, latency: 45 };
const bad = { connected: false, latency: null };
const show = (over: Partial<TunnelListItem>, conn?: typeof ok | typeof bad) => {
	const s = tunnelState(t(over), conn, NOW);
	return [s.label, s.tone, s.reason];
};

describe('tunnelState', () => {
	afterEach(() => locale.set('ru'));

	it('текст берётся на языке интерфейса в момент вызова', () => {
		const recovering = { pingCheck: { status: 'recovering', restartCount: 3, failCount: 3, failThreshold: 3 } } as const;
		expect(show(recovering)).toEqual(['Подключается', 'warning', 'перезапуск №3']);
		locale.set('en');
		expect(show(recovering)[0]).toBe('Connecting');
	});

	it('работает: проверка прошла либо ещё не было, а рукопожатие есть', () => {
		expect(show({}, ok)).toEqual(['Работает', 'success', undefined]);
		expect(show({ lastHandshake: '' }, ok)).toEqual(['Работает', 'success', undefined]);
		expect(show({})).toEqual(['Работает', 'success', undefined]);
	});

	it('проверка связи не прошла — «Нет связи», хотя интерфейс поднят', () => {
		expect(show({}, bad)).toEqual(['Нет связи', 'danger', 'проверка через туннель не прошла']);
	});

	it('проверка выключена — её итог не учитывается', () => {
		const connectivityCheck = { method: 'disabled' as const };
		expect(show({ connectivityCheck }, bad)[0]).toBe('Работает');
		expect(show({ connectivityCheck, lastHandshake: '' })).toEqual(['Нет связи', 'danger', 'сервер не отвечает']);
	});

	it('проверка по рукопожатию: свежесть штампа, а не прошлый итог', () => {
		const connectivityCheck = { method: 'handshake' as const };
		expect(show({ connectivityCheck, lastHandshake: ago(120) }, bad)[0]).toBe('Работает');
		expect(show({ connectivityCheck, lastHandshake: ago(600) }, ok)[0]).toBe('Нет связи');
	});

	it('проверка по рукопожатию без штампа: судит сервер, до его ответа — «Подключается», но не дольше минуты', () => {
		const over = { connectivityCheck: { method: 'handshake' as const }, lastHandshake: '', startedAt: ago(90) };
		expect(show({ ...over, startedAt: ago(20) })).toEqual(['Подключается', 'warning', 'проверяем связь']);
		expect(show(over)).toEqual(['Нет связи', 'danger', 'сервер не отвечает']);
		expect(show(over, ok)[0]).toBe('Работает');
		expect(show(over, bad)).toEqual(['Нет связи', 'danger', 'сервер не отвечает']);
	});

	it('старый штамп — не «Работает»: проверяем связь, а без проверки говорим, когда она была', () => {
		const lastHandshake = ago(2 * 3600);
		expect(show({ lastHandshake })).toEqual(['Подключается', 'warning', 'проверяем связь']);
		expect(show({ lastHandshake }, ok)[0]).toBe('Работает');
		const [label, tone, reason] = show({ lastHandshake, connectivityCheck: { method: 'disabled' } });
		expect([label, tone]).toEqual(['Простаивает', 'muted']);
		expect(reason).toMatch(/^последняя связь 2 ч.* назад$/);
	});

	it.each(['disabled', 'handshake'] as const)('включили заново (%s): штамп прошлого раза не в счёт, первую минуту — «Подключается»', (method) => {
		const conn = method === 'handshake' ? bad : undefined;
		const at = (startedSec: number, lastHandshake: string) =>
			show({ connectivityCheck: { method }, startedAt: ago(startedSec), lastHandshake }, conn);
		expect(at(20, ago(2 * 3600))).toEqual(['Подключается', 'warning', undefined]);
		expect(at(20, '')).toEqual(['Подключается', 'warning', undefined]);
		expect(at(90, ago(2 * 3600))).toEqual(['Нет связи', 'danger', 'сервер не отвечает']);
		expect(at(90, ago(30))[0]).toBe('Работает');
		// Время запуска бывает записано после подъёма: рукопожатие парой секунд раньше — этого запуска.
		expect(at(90, ago(95))[0]).toBe('Работает');
		// А за полминуты до запуска — уже прошлого.
		expect(at(20, ago(50))).toEqual(['Подключается', 'warning', undefined]);
	});

	it('рассыпавшийся NativeWG первую минуту подключается', () => {
		expect(show({ status: 'broken', startedAt: ago(20) })[0]).toBe('Подключается');
		expect(show({ status: 'broken', startedAt: ago(90) })[0]).toBe('Нет связи');
	});

	it('свежесть штампа — по часам роутера, а не браузера', () => {
		const real = Date.now();
		// Роутер отстаёт на час: по часам браузера свежий штамп выглядел бы часовым.
		noteServerDate(new Date(real - 3_600_000).toUTCString());
		const fresh = t({ lastHandshake: new Date(real - 3_600_000 - 30_000).toISOString() });
		expect(tunnelState(fresh).label).toBe('Работает');
		noteServerDate(new Date(real).toUTCString());
		expect(tunnelState(fresh).label).toBe('Подключается');
	});

	it('подключается: старт, первая проверка, восстановление', () => {
		expect(show({ status: 'starting' })).toEqual(['Подключается', 'warning', undefined]);
		expect(show({ lastHandshake: '' })).toEqual(['Подключается', 'warning', 'проверяем связь']);
		const rec = (restartCount: number) => ({ pingCheck: { status: 'recovering' as const, restartCount, failCount: 1, failThreshold: 3 } });
		expect(show(rec(2), ok)).toEqual(['Подключается', 'warning', 'перезапуск №2']);
		// Kernel-туннель мониторинг не перезапускает — «перезапуск» обещал бы лишнее (#1474).
		expect(show({ ...rec(2), backend: 'kernel' }, ok)).toEqual(['Подключается', 'warning', 'попытка №2']);
		expect(show(rec(0), bad)).toEqual(['Подключается', 'warning', 'связь пропала']);
	});

	it('выключен только тот, кого выключили; включённый, но стоящий — ошибка', () => {
		for (const status of ['stopped', 'not_created', 'что-то новое']) {
			expect(show({ status, enabled: false })).toEqual(['Выключен', 'muted', undefined]);
			expect(show({ status, enabled: true })).toEqual(['Ошибка', 'danger', 'включён, но не запущен']);
		}
		expect(show({ status: 'disabled', enabled: false })).toEqual(['Выключен', 'muted', undefined]);
		expect(show({ status: 'needs_start' })).toEqual(['Выключен', 'muted', 'ожидает запуска']);
		expect(show({ status: 'needs_stop' })).toEqual(['Выключен', 'muted', 'останавливается']);
	});

	it('ошибка: конфликт адреса, неудавшийся старт, рассыпавшийся туннель', () => {
		expect(show({ hasAddressConflict: true, status: 'stopped' })).toEqual(['Ошибка', 'danger', 'адрес занят другим туннелем']);
		expect(show({ status: 'disabled', enabled: true })).toEqual(['Ошибка', 'danger', 'включён, но не запущен']);
		expect(show({ status: 'broken', backend: 'kernel' })).toEqual(['Ошибка', 'danger', 'поднялся не полностью']);
		expect(show({ status: 'broken', statusDetails: 'обфускатор не запущен' })).toEqual(['Ошибка', 'danger', 'обфускатор не запущен']);
	});

	it('broken у NativeWG без причины — нет рукопожатия, то есть нет связи', () => {
		expect(show({ status: 'broken' })).toEqual(['Нет связи', 'danger', 'сервер не отвечает']);
	});
});

describe('toggleBlock', () => {
	it('занятый адрес мешает включить, но не выключить', () => {
		expect(toggleBlock(t({ hasAddressConflict: true, status: 'stopped' }))).toContain('Адрес');
		expect(toggleBlock(t({ hasAddressConflict: true, status: 'running' }))).toBeUndefined();
	});
	it('замок держит в любом состоянии и говорит почему', () => {
		for (const status of ['running', 'stopped']) expect(toggleBlock(t({ locked: true, status }))).toBeTruthy();
		expect(toggleBlock(t())).toBeUndefined();
	});
});

describe('stateRank', () => {
	it('живое — впереди, выключенное — в конце', () => {
		const rank = (over: Partial<TunnelListItem>, conn?: typeof ok | typeof bad) => stateRank(tunnelState(t(over), conn, NOW));
		expect(rank({}, ok)).toBeLessThan(rank({}, bad));
		expect(rank({}, bad)).toBeLessThan(rank({ status: 'disabled', enabled: false }));
	});
});

describe('systemTunnelState', () => {
	const sys = (over: Partial<SystemTunnel> = {}) =>
		({ id: 'Wireguard0', interfaceName: 'nwg0', description: '', status: 'up', connected: true, mtu: 1420, peer: { online: true }, ...over }) as SystemTunnel;
	it('те же слова', () => {
		expect(systemTunnelState(sys({ status: 'down' })).label).toBe('Выключен');
		expect(systemTunnelState(sys()).label).toBe('Работает');
		expect(systemTunnelState(sys(), bad).label).toBe('Нет связи');
		expect(systemTunnelState(sys({ peer: undefined })).label).toBe('Нет связи');
	});
});

describe('пинг', () => {
	it('число с единицей; шкала — как у sing-box', () => {
		expect(pingView(ok)).toMatchObject({ label: '45 мс', state: 'ok' });
		expect(pingView({ connected: true, latency: 320 })).toMatchObject({ label: '320 мс', state: 'slow' });
		expect(pingView({ connected: true, latency: 0 })).toMatchObject({ label: '0 мс', state: 'ok' });
	});
	it('нет замера или связи — прочерк', () => {
		expect(pingView(undefined)).toMatchObject({ label: '—', state: 'unknown' });
		expect(pingView(bad)).toMatchObject({ label: '—', state: 'fail' });
	});
	it('туннель не работает или проверка выключена — пинга нет вовсе', () => {
		expect(tunnelPing(t({ status: 'disabled' }), ok)).toBeUndefined();
		expect(tunnelPing(t({ connectivityCheck: { method: 'disabled' } }), ok)).toBeUndefined();
		expect(tunnelPing(t({ connectivityCheck: { method: 'handshake' } }), ok)?.title).toContain('по рукопожатию');
		expect(tunnelPing(t(), ok)?.label).toBe('45 мс');
	});
});
