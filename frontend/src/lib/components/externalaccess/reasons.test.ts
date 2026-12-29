import { afterEach, describe, expect, it } from 'vitest';
import { locale, m } from '$lib/i18n';
import { expectWorded } from '$lib/test-utils/reasonTexts.test-helper';
import { rustReasonCodes } from '$lib/test-utils/rustSource';
import { panelReason, portReason, publicationReason } from './reasons';

afterEach(() => locale.set('ru'));

const ports = rustReasonCodes('awgm-proto/src/ports.rs', 'PortReason');
const names = rustReasonCodes('awgm-proto/src/publications.rs', 'PublicationReason');
/** Слова ядра что-то добавляют к фразе; у остальных кодов они её повторяют. */
const detailed = ['listener_unknown', 'iface_unread', 'router', 'ingress_busy', 'save_failed', 'long_uploads'];

describe.each([
	['port', ports, portReason],
	['panel', names, panelReason.bind(null, 'home')],
	['publication', names, publicationReason.bind(null, 'home')],
])('%s reason', (_, codes, view) => {
	it.each(codes)('$code is worded in both languages', (c) => {
		for (const { raw } of expectWorded(view, c)) expect(raw).toBe(detailed.includes(c.code) ? 'слова ядра' : undefined);
	});

	it('an unknown code is told in the words of the core', () => {
		expect(view({ code: 'frobnicated', message: 'новая беда' })).toEqual({ text: 'Новая беда' });
	});
});

it('a rule gone on one connection names it', () => {
	const reason = { code: 'gone', message: 'x' };
	expect(portReason(reason).text).toBe(m.extaccess_reason_gone());
	expect(portReason({ ...reason, details: { wan: 'PPPoE0' } }).text).toBe('PPPoE0: правила больше нет в настройках роутера.');
	expect(portReason({ code: 'edited', message: 'x' }).text).toBe('Правило изменили в веб-интерфейсе роутера.');
});

it('a taken name is named', () => {
	const reason = { code: 'foreign', message: 'x' };
	expect(publicationReason('home', reason).text).toBe(m.extaccess_reason_foreign({ name: 'home' }));
	expect(panelReason('home', reason).text).toBe(m.extaccess_panel_reason_foreign({ name: 'home' }));
});
